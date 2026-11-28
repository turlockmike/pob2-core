//! A tiny, self-consistent synthetic Raw IR used by `--selftest` and unit tests, so the whole
//! export-contract → pack → loader path is exercised without the PoB2 fork.

use pob2_data::format::{hex, sha256};
use serde_json::{json, Value as J};
use std::path::Path;

// 1.5707963267949 is PoB's 14-digit orbit angle literal (fixture data), not an approximation of pi/2.
#[allow(clippy::approx_constant)]
// @spec CAP-01#5.1
fn domains() -> Vec<(&'static str, J, J)> {
    vec![
        ("globals", json!({"SkillType": {"Spell": 1}, "ModFlag": {}, "KeywordFlag": {}, "treeVersionList": ["0_5"], "latestTreeVersion": "0_5"}), json!([])),
        (
            "trees",
            json!({"versions": ["0_5"], "latest": "0_5", "trees": {"0_5": {
                "classes": [{"name": "Witch", "integerId": 1, "base_str": 7, "base_dex": 7, "base_int": 15,
                    "ascendancies": [{"id": "Lich", "name": "Lich", "internalId": "Witch3"}]}],
                "constants": {"orbitRadii": [0, 82], "orbitAnglesByOrbit": [[0], [0, 1.5707963267949]], "skillsPerOrbit": [1, 12], "PSSCentreInnerRadius": 130},
                "groups": {"1": {"x": 100, "y": 200, "orbits": [0, 1], "nodes": [100, 101, 102]}},
                "jewelSlots": [102, 999],
                "nodes": {
                    "100": {"skill": 100, "name": "WITCH", "group": 1, "orbit": 0, "orbitIndex": 0, "connections": [{"id": 101, "orbit": 0}], "classesStart": ["Witch"], "stats": [], "icon": "x", "stringId": "witch"},
                    "101": {"skill": 101, "name": "Hale", "group": 1, "orbit": 1, "orbitIndex": 1, "connections": [{"id": 102, "orbit": 1}, {"id": 555, "orbit": 0}], "stats": ["+10 to maximum [Life|Life]"], "isNotable": true, "recipe": ["Ire"], "icon": "y", "stringId": "hale1"},
                    "102": {"skill": 102, "name": "Jewel Socket", "isJewelSocket": true, "group": 1, "orbit": 1, "orbitIndex": 0, "connections": [], "stats": [], "icon": "z", "stringId": "js1"}
                },
                "min_x": -1, "min_y": -1, "max_x": 1, "max_y": 1, "tree": "Default"}}}),
            json!([]),
        ),
        ("legion", json!({"tree_legion": {}}), json!([])),
        ("constants", json!({"data_lua": {"jewelRadii": {"0_1": [{"label": "Small", "inner": 0, "outer": 1000}]}}, "misc_data": {"x": 9.1599998474121}}), json!([])),
        (
            "bases",
            json!({"load_order": ["sceptre"], "files": {
                "sceptre": {"loaded_by_pob": true, "bases": {"Rattling Sceptre": {"type": "Sceptre", "tags": {"sceptre": true, "default": true}, "spirit": 100, "req": []}}},
                "traptool": {"loaded_by_pob": false, "bases": {"Trap Tool": {"type": "TrapTool"}}}}}),
            json!([]),
        ),
        (
            "mods",
            json!({"pools": {"Item": {"Life1": {"1": "+10 to maximum Life", "type": "Prefix", "affix": "Healthy", "group": "Life", "level": 1,
                "statOrder": [1], "modTags": ["life"], "weightKey": ["default"], "weightVal": [1], "tradeHashes": {}}}}, "essences": {}, "verisium_crafts": {}}),
            json!([]),
        ),
        ("runes", json!({"runes": {"Iron Rune": {"sceptre": {"1": "+5 to Spirit", "type": "Rune", "levelReq": 1, "localMod": false, "statOrder": [1],
            "bonded": {"1": "+1 to Level", "statOrder": [2]}}}}, "rune_influences": {}}), json!([])),
        ("emotions", json!({"emotions": {"Metadata/Items/Currency/DistilledEmotion1": {"name": "Diluted Liquid Ire", "tierLevel": 1, "radiusJewel": false, "mods": {}}}}), json!([])),
        (
            "gems",
            json!({"gems": {"Metadata/Items/Gems/SkillGemTest": {"name": "Test Bolt", "gameId": "Metadata/Items/Gems/SkillGemTest", "variantId": "TestBolt",
                "grantedEffectId": "TestBoltPlayer", "tags": {"spell": true}, "gemType": "Spell", "tagString": "Spell", "reqStr": 0, "reqDex": 0, "reqInt": 100,
                "Tier": 1, "naturalMaxLevel": 20}}}),
            json!([]),
        ),
        (
            "skills",
            json!({"skills": {"TestBoltPlayer": {"name": "Test Bolt", "skillTypes": {"1": true}, "levels": {"1": {"levelRequirement": 1}}, "statSets": [{}],
                "preDamageFunc": {"$hook": "skills:skills.TestBoltPlayer.preDamageFunc"}}}, "skill_file": {"TestBoltPlayer": "act_int"}, "stat_map": {}}),
            json!([{"hook_id": "skills:skills.TestBoltPlayer.preDamageFunc", "kind": "preDamageFunc", "line": 1, "owner": "skills.TestBoltPlayer", "source_file": "Data/Skills/act_int.lua"}]),
        ),
        (
            "monsters",
            json!({"minions": {"RaisedZombie": {"name": "Raised Zombie", "life": 1, "damage": 1, "skillList": ["Melee"], "monsterTags": []}},
                "spectres": {"Metadata/Monsters/Test": {"name": "Test Monster", "life": 1, "damage": 1, "skillList": ["TestBoltPlayer"], "spectreReservation": 50, "monsterTags": []}},
                "bosses": {}, "boss_skills": {}, "world_areas": {}}),
            json!([]),
        ),
        ("uniques", json!({"load_order": ["ring"], "files": {"ring": {"loaded_by_pob": true, "items": ["Test Ring\nGold Ring\nVariant: A\nImplicits: 0\n+10 to Life\nCorrupted"]}}}), json!([])),
        ("modcache", json!({"lines": [{"line": "+10 to maximum Life", "parsed": true, "mods": [{"name": "Life"}], "extra": null}, {"line": "weird", "parsed": false, "extra": " "}]}), json!([])),
        (
            "config",
            json!({"options": [{"section": "General", "col": 1}, {"var": "enemyIsBoss", "type": "check", "label": "Is boss?", "apply": {"$hook": "config:options.2.apply"}}], "quest_rewards": []}),
            json!([{"hook_id": "config:options.2.apply", "kind": "apply", "line": 3, "owner": "options", "source_file": "Modules/ConfigOptions.lua"}]),
        ),
        ("poe1_leftovers", json!({"cluster_jewels": {"a": 1}, "pantheons": {}}), json!([])),
    ]
}

/// Write the synthetic Raw IR (15 domains + manifest) into `dir`.
// @spec CAP-01#5.1
pub fn write_synthetic_ir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut listed = Vec::new();
    for (name, data, hooks) in domains() {
        let doc = json!({"data": data, "domain": name, "hooks": hooks, "ir_schema": 1, "sources": []});
        let text = format!("{}\n", serde_json::to_string(&doc)?);
        std::fs::write(dir.join(format!("{name}.json")), &text)?;
        listed.push(json!({"name": name, "file": format!("{name}.json"), "bytes": text.len(), "sha256": hex(&sha256(text.as_bytes()))}));
    }
    let manifest = json!({
        "ir_schema": 1, "exporter_version": "synthetic/1", "fork_commit": "0000000", "latest_tree_version": "0_5", "tree_versions": ["0_5"],
        "domains": listed, "warnings": [], "encoder_stats": {},
        "key_scans": [{"file": "Data/Gems.lua", "domain": "gems", "definitions": 2, "unique": 1, "duplicates": ["Metadata/Items/Gems/SkillGemTest"]}],
    });
    std::fs::write(dir.join("manifest.json"), serde_json::to_string(&manifest)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_data::model::{node_flags, EdgeKind, NodeKind};
    use pob2_data::{Domain, Pack};

    #[test]
    // @spec CAP-01#2.1, CAP-01#5, CAP-01#5.1, CAP-01#5.2, CAP-01#5.3, CAP-01#5.4, CAP-01#6, CAP-01#7, CAP-01#10, CAP-01#12.1
    fn synthetic_ir_end_to_end() {
        let dir = std::env::temp_dir().join(format!("pob2-pack-test-{}", std::process::id()));
        write_synthetic_ir(&dir).unwrap();
        let a = crate::build_from_ir_dir(&dir).unwrap();
        let b = crate::build_from_ir_dir(&dir).unwrap();
        assert_eq!(a.bytes, b.bytes, "deterministic pack bytes");
        assert_eq!(a.pack_hash, b.pack_hash);

        let codes: Vec<&str> = a.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"data.duplicate_key"));
        assert!(codes.contains(&"data.unresolved_ref")); // node 555, jewel slot 999, Gold Ring, Melee
        assert!(codes.contains(&"data.excluded_poe1"));
        assert!(codes.contains(&"data.hook_unimplemented"));
        assert!(!a.diagnostics.iter().any(|d| d.is_error()), "{:?}", a.diagnostics);
        assert_eq!(a.coverage["counts"]["trees"]["0_5"]["nodes"], 3);
        assert_eq!(a.coverage["counts"]["gems"]["definitions"], 2);
        assert_eq!(a.coverage["counts"]["config"]["static_options"], 1);

        let pack = Pack::from_bytes(a.bytes.clone()).unwrap();
        pack.verify().unwrap();
        assert_eq!(pack.pack_hash(), a.pack_hash);
        let tree = pack.tree("0_5").unwrap();
        let hale = tree.node(101).unwrap();
        assert_eq!(pack.str(hale.stats[0]), "+10 to maximum Life", "markup stripped");
        assert_eq!(hale.kind, NodeKind::Notable);
        // orbit 1, index 1: angle π/2, r = 82 → (100 + 82, 200 - 0)
        assert!((hale.x - 182.0).abs() < 1e-9 && (hale.y - 200.0).abs() < 1e-9);
        assert!(tree.node(102).unwrap().has(node_flags::JEWEL_SOCKET));
        assert_eq!(tree.edges.len(), 2);
        assert_eq!(tree.edges[0].kind, EdgeKind::Hidden); // touches class start
        assert_eq!(tree.edges[1].kind, EdgeKind::Arc);
        assert_eq!(tree.classes[0].start_node, Some(100));
        assert_eq!(pack.nodes_by_name("0_5", "hale")[0].hash, 101);
        let (class, asc) = pack.ascendancy("0_5", "Witch3").unwrap();
        assert_eq!((pack.str(class.name), pack.str(asc.name), asc.index), ("Witch", "Lich", 1));
        assert!(pack.gem_for_base_name("test bolt").is_some());
        assert_eq!(pack.gems_by_skill("TestBoltPlayer").len(), 1);
        assert!(pack.gem_by_variant("TestBolt").is_some());
        assert!(pack.base("Rattling Sceptre").is_some());
        assert!(pack.base("Trap Tool").is_none(), "unloaded base file excluded");
        assert_eq!(pack.str(pack.rune("Iron Rune", "sceptre").unwrap().bonded_lines[0]), "+1 to Level");
        assert_eq!(pack.uniques_by_name("test ring").len(), 1);
        assert_eq!(pack.spectres_by_name("Test Monster").len(), 1);
        assert!(pack.config_option("enemyIsBoss").is_some());
        assert_eq!(pack.skill("TestBoltPlayer").unwrap().hooks.len(), 1);
        assert!(pack.skill_detail("TestBoltPlayer").unwrap().is_some());
        assert_eq!(pack.modcache().unwrap().lines.len(), 2);
        let hits = pack.search("hale", &[Domain::Nodes], None, 5);
        assert_eq!(hits[0].id, "0_5:101");
        let hits = pack.search("life", &[], None, 50);
        assert!(hits.iter().any(|h| h.domain == Domain::Mods));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
