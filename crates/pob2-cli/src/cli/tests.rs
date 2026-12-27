//! Unit tests for CLI argument parsing, diagnostics filtering, params builders, and encyclopedia rendering.

use std::path::PathBuf;
use super::*;

fn p(a: &[&str]) -> Result<Args, String> {
    parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

#[test]
fn parses_flags_anywhere_and_inline_values() {
    let a = p(&["info", "--pretty", "x.json", "--pack=foo.pack", "--diagnostics", "full"]).unwrap();
    assert_eq!(a.pos, vec!["info", "x.json"]);
    assert!(a.pretty);
    assert_eq!(a.pack, Some(PathBuf::from("foo.pack")));

    let r = p(&["realism", "build.xml", "--scenario", "pack-clear", "--slam-interval", "6", "--pack-size", "15"]).unwrap();
    assert_eq!(r.pos, vec!["realism", "build.xml"]);
    assert_eq!(r.scenario.as_deref(), Some("pack-clear"));
    assert_eq!(r.slam_interval, Some(6.0));
    assert_eq!(r.pack_size, Some(15));
    assert_eq!(a.diagnostics, DiagLevel::Full);
    let a = p(&["ui", "-", "--no-open", "--port", "0", "--allow-origin", "http://localhost:5173/"]).unwrap();
    assert_eq!(a.pos, vec!["ui", "-"]);
    assert_eq!(a.port, Some(0));
    assert_eq!(a.allow_origin, vec!["http://localhost:5173"]);
}

#[test]
fn summary_flags_become_summary_params() {
    let a = p(&["summary", "b.xml", "--config", "enemyIsBoss=Pinnacle", "--config=resistancePenalty=0", "--config", "x=true", "--preset", "boss", "--weapon-set", "2", "--fields", "Life, Mana"]).unwrap();
    let s = summary_params(&a);
    let c = s.config.unwrap();
    assert_eq!((c["enemyIsBoss"].clone(), c["resistancePenalty"].clone(), c["x"].clone()), (json!("Pinnacle"), json!(0.0), json!(true)));
    assert_eq!((s.preset.as_deref(), s.weapon_set), (Some("boss"), Some(2)));
    assert!(p(&["--rules", "0.5"]).unwrap_err().contains("1.0 only"));
    assert_eq!(s.fields, Some(vec!["Life".to_owned(), "Mana".to_owned()]));
    assert!(p(&["--config", "novalue"]).is_err());
    assert!(p(&["--weapon-set", "3"]).is_err());
    assert_eq!((s.main.clone(), s.fulldps.clone()), (None, None));
    let m = summary_params(&p(&["summary", "b.xml", "--main", "5", "--fulldps", "4, 8"]).unwrap());
    assert_eq!((m.main, m.fulldps), (Some(json!(5)), Some(json!([4, 8]))));
    let m = summary_params(&p(&["summary", "b.xml", "--main=Frost Bomb", "--fulldps", "all"]).unwrap());
    assert_eq!((m.main, m.fulldps), (Some(json!("Frost Bomb")), Some(json!("all"))));
    let b = p(&["breakdown", "b.xml", "Life", "--tree", "--actor", "minion"]).unwrap();
    assert!(b.tree && b.actor.as_deref() == Some("minion"));
    assert_eq!(p(&["export", "b.xml", "--format=code"]).unwrap().format.as_deref(), Some("code"));
    assert!(p(&["export", "b.xml", "--format", "json"]).is_err());
    assert_eq!(p(&["export", "b.xml", "--format", "build"]).unwrap().format.as_deref(), Some("build"));
    let c = p(&["config", "list", "--section", "Enemy Stats", "--keyword=boss"]).unwrap();
    assert_eq!((c.section.as_deref(), c.keyword.as_deref()), (Some("Enemy Stats"), Some("boss")));
}

#[test]
fn phase10_flags_build_params() {
    let a = p(&["combo", "b.xml", "--window", "20", "--main", "4"]).unwrap();
    let v = phase10_params("combo", &a).unwrap();
    assert_eq!((v["window"].as_f64(), v["main"].clone()), (Some(20.0), json!(4)));
    let o = p(&["optimize", "b.xml", "--kind", "respec", "--points", "3", "--stat", "Life", "--no-gate"]).unwrap();
    let v = phase10_params("optimize", &o).unwrap();
    assert_eq!(v, json!({ "kind": "respec", "points": 3, "stat": "Life", "gate": false }));
    let ol = p(&["optimize", "b.xml", "--kind", "links", "--group", "10", "--no-lineage", "--exclude", "Exploit Weakness,Heft"]).unwrap();
    let vl = phase10_params("optimize", &ol).unwrap();
    assert_eq!(vl, json!({ "kind": "links", "group": 10, "no_lineage": true, "exclude": ["Exploit Weakness", "Heft"] }));
    assert!(phase10_params("optimize", &p(&["optimize", "b.xml"]).unwrap()).is_err());
    assert!(p(&["combo", "b.xml", "--window", "0"]).is_err());
    assert!(p(&["optimize", "b.xml", "--points", "0"]).is_err());
}

#[test]
fn whatif_and_search_flags() {
    let a = p(&["whatif", "b.xml", "--add", "1, 2", "--add=Heart of the Warrior", "--remove", "3", "--anoint", "Overkill", "--stat", "Life,CombinedDPS", "--stat", "Mana", "--fulldps", "4,8", "--scorecard", "--config", "x=1"]).unwrap();
    let w = whatif_params(&a).unwrap();
    let e = w.edits.clone().unwrap();
    assert_eq!(e.iter().map(Edit::kind).collect::<Vec<_>>(), vec!["add_nodes", "remove_nodes", "grant_passive", "set_config"]);
    assert_eq!(e[0], Edit::AddNodes { ids: vec![NodeRef::Id(1), NodeRef::Id(2), NodeRef::Text("Heart of the Warrior".into())], mode: None });
    assert_eq!(w.stats, Some(vec!["Life".to_owned(), "CombinedDPS".to_owned(), "Mana".to_owned()]));
    assert_eq!((w.fulldps, w.other["fulldps_groups"].clone(), w.other["scorecard"].clone()), (Some(true), json!([4, 8]), json!(true)));
    let f = whatif_params(&p(&["whatif", "b.xml", "--add", "1", "--fast"]).unwrap()).unwrap();
    assert_eq!((f.fulldps, f.fast, f.other["scorecard"].clone()), (Some(false), Some(true), json!(false)));
    let n = whatif_params(&p(&["whatif", "b.xml", "--remove", "1", "--fulldps", "none"]).unwrap()).unwrap();
    assert_eq!((n.fulldps, n.other.contains_key("fulldps_groups")), (Some(false), false));
    let s = whatif_params(&p(&["whatif", "b.xml", "--remove", "1", "--fulldps", "saved"]).unwrap()).unwrap();
    assert_eq!((s.fulldps, s.other.contains_key("fulldps_groups")), (Some(true), false));
    assert!(whatif_params(&p(&["whatif", "b.xml"]).unwrap()).is_err());
    let q = p(&["search", "life", "--in", "gems", "--limit", "5"]).unwrap();
    assert_eq!((q.domain.as_deref(), q.limit), (Some("gems"), Some(5)));
    assert!(p(&["search", "x", "--limit", "-1"]).is_err());
}

#[test]
fn sweep_and_upgrade_flags() {
    let a = p(&["nodepower", "b.xml", "--stat", "Life", "--max-depth", "2", "--per-point", "--allocated", "--limit", "5", "--threads", "2", "--shard", "1/3", "--type", "notable", "--keyword", "minion", "--fulldps", "4,8", "--main", "4", "--workers", "3"]).unwrap();
    let n = nodepower_params("nodepower", &a).unwrap();
    assert_eq!((n.stat.as_deref(), n.max_depth, n.per_point, n.allocated, n.limit, n.shard, n.path), (Some("Life"), Some(2), Some(true), Some(true), Some(5), Some([1, 3]), None));
    assert_eq!((n.fulldps, n.other["fulldps_groups"].clone(), n.other["threads"].clone(), n.other["main"].clone(), a.workers), (Some(true), json!([4, 8]), json!(2), json!(4), Some(3)));
    let f = n.filters.unwrap();
    assert_eq!((f.node_type, f.keyword.as_deref()), (Some(vec!["notable".to_owned()]), Some("minion")));
    let r = nodepower_params("power-report", &p(&["power-report", "b.xml", "--ids", "1,2", "--fulldps", "none"]).unwrap()).unwrap();
    assert_eq!((r.path, r.ids, r.fulldps), (Some(true), Some(vec![1, 2]), Some(false)));
    assert!(nodepower_params("nodepower", &p(&["nodepower", "b", "--stat", "Life,Mana"]).unwrap()).is_err());
    assert!(nodepower_params("nodepower", &p(&["nodepower", "b", "--ids", "Overkill"]).unwrap()).is_err());
    for bad in [&["--shard", "3/3"][..], &["--shard", "x"], &["--threads", "0"], &["--workers", "-1"], &["--kind", "bogus"], &["--max-depth", "-1"]] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
    let u = p(&["upgrade", "b.xml", "--kind", "item", "--slot", "Helmet", "--item", "x.txt", "--stat", "Life", "--scorecard", "--limit", "3"]).unwrap();
    assert_eq!((u.kind.as_deref(), u.items.len()), (Some("item"), 1));
    let up = upgrade_params("item", &u, vec!["Rarity: Rare\nX\nY".into()]).unwrap();
    assert_eq!((up.kind, up.slot.as_deref(), up.stat.as_deref(), up.limit, up.other["scorecard"].clone()), (Some(UpgradeKind::Item), Some("Helmet"), Some("Life"), Some(3), json!(true)));
    assert_eq!(up.candidates.map(|c| c.len()), Some(1));
    assert!(upgrade_params("item", &p(&["upgrade", "b"]).unwrap(), Vec::new()).is_err(), "item needs --item");
    let an = upgrade_params("anoint", &p(&["upgrade", "anoint", "b", "--sample", "4", "--ids", "Overkill"]).unwrap(), Vec::new()).unwrap();
    assert_eq!((an.other["sample"].clone(), an.other["ids"].clone(), an.candidates), (json!(4), json!(["Overkill"]), None));
    let cf = upgrade_params("config", &p(&["upgrade", "b", "--var", "enemyIsBoss", "--values", "None,Uber"]).unwrap(), Vec::new()).unwrap();
    assert_eq!((cf.other["var"].clone(), cf.other["values"].clone()), (json!("enemyIsBoss"), json!(["None", "Uber"])));
}

#[test]
fn rejects_bad_flags() {
    assert!(p(&["--bogus"]).is_err());
    assert!(p(&["--pack"]).is_err());
    assert!(p(&["--diagnostics", "loud"]).is_err());
    assert!(p(&["--port", "70000"]).is_err());
    assert!(p(&["--allow-origin", "*"]).is_err());
}

#[test]
fn diagnostics_filter_levels() {
    let mk = |sev: &str| json!({ "code": "x", "severity": sev, "cap": "CAP-02", "subject": "s", "message": "m" });
    let base = json!({ "diagnostics": [mk("error"), mk("warning"), mk("info")] });
    let count = |lvl| {
        let mut v = base.clone();
        filter_diagnostics(&mut v, lvl);
        v["diagnostics"].as_array().unwrap().len()
    };
    assert_eq!(count(DiagLevel::None), 0);
    assert_eq!(count(DiagLevel::Errors), 1);
    assert_eq!(count(DiagLevel::Warnings), 2);
    assert_eq!(count(DiagLevel::Full), 3);

    let mut v = json!({ "diagnostics": [{ "code": "x_estimate", "severity": "info", "cap": "CAP-02", "subject": "s", "message": "m" }] });
    filter_diagnostics(&mut v, DiagLevel::Warnings);
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 1, "the default level labels estimates");
}

#[test]
fn ui_redux_flag_and_binary_discovery() {
    let a = p(&["ui", "--redux", "build.xml", "--no-open", "--pack", "foo.pack"]).unwrap();
    assert!(a.redux && a.no_open);
    assert_eq!(a.pos, vec!["ui", "build.xml"]);
    assert_eq!(a.pack, Some(PathBuf::from("foo.pack")));

    let root = std::env::temp_dir().join(format!("pob2-cli-redux-disc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let bin_name = if cfg!(windows) { "pob-redux.exe" } else { "pob-redux" };

    // Missing binary returns None + searched candidates.
    let (found, searched) = super::io_cmd::find_redux_binary(None, None, &root);
    assert!(found.is_none());
    assert!(searched.len() >= 2);

    // Finds repo-relative debug, then prefers release once present.
    let debug_bin = root.join("apps/pob-redux/target/debug").join(bin_name);
    std::fs::create_dir_all(debug_bin.parent().unwrap()).unwrap();
    std::fs::write(&debug_bin, b"stub").unwrap();
    let (found, _) = super::io_cmd::find_redux_binary(None, None, &root);
    assert_eq!(found, Some(debug_bin.clone()));

    let release_bin = root.join("apps/pob-redux/target/release").join(bin_name);
    std::fs::create_dir_all(release_bin.parent().unwrap()).unwrap();
    std::fs::write(&release_bin, b"stub").unwrap();
    let (found, _) = super::io_cmd::find_redux_binary(None, None, &root);
    assert_eq!(found, Some(release_bin.clone()));

    // POB2_REDUX_BIN override takes precedence over repo-relative binaries.
    let custom_bin = root.join("custom").join(bin_name);
    std::fs::create_dir_all(custom_bin.parent().unwrap()).unwrap();
    std::fs::write(&custom_bin, b"stub").unwrap();
    let (found, _) = super::io_cmd::find_redux_binary(Some(&custom_bin), None, &root);
    assert_eq!(found, Some(custom_bin));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn support_upgrade_auto_targets_group_as_main_when_omitted() {
    let a = p(&["upgrade", "b.xml", "--kind", "support", "--group", "6", "--stat", "AllDPS"]).unwrap();
    let up = upgrade_params("support", &a, Vec::new()).unwrap();
    assert_eq!(up.other.get("main"), Some(&json!(6)));

    // Explicit --main is respected.
    let b = p(&["upgrade", "b.xml", "--kind", "support", "--group", "6", "--main", "7", "--stat", "AllDPS"]).unwrap();
    let up_b = upgrade_params("support", &b, Vec::new()).unwrap();
    assert_eq!(up_b.other.get("main"), Some(&json!(7)));

    // FullDPS sweep does not override main.
    let c = p(&["upgrade", "b.xml", "--kind", "support", "--group", "6", "--stat", "FullDPS"]).unwrap();
    let up_c = upgrade_params("support", &c, Vec::new()).unwrap();
    assert!(!up_c.other.contains_key("main"));
}

#[test]
fn sockets_flags_parse_cleanly() {
    let a = p(&["sockets", "b.xml", "--radius", "Small", "--max-hops", "8", "--limit", "10"]).unwrap();
    assert_eq!(a.pos, vec!["sockets", "b.xml"]);
    assert_eq!(a.radius.as_deref(), Some("Small"));
    assert_eq!(a.max_hops, Some(8));
    assert_eq!(a.limit, Some(10));
}

#[test]
fn squire_gear_flag_parses_across_commands() {
    for cmd in ["summary", "inspect", "whatif", "batch", "nodepower", "upgrade", "optimize", "weights"] {
        let a = p(&[cmd, "build.xml", "--squire-gear", "squire.json"]).unwrap();
        assert_eq!(a.pos, vec![cmd, "build.xml"]);
        assert_eq!(a.squire_gear, Some(PathBuf::from("squire.json")));
    }
    let inline = p(&["weights", "build.xml", "--slot", "squire-weapon", "--squire-gear=my_squire.json"]).unwrap();
    assert_eq!(inline.slot.as_deref(), Some("squire-weapon"));
    assert_eq!(inline.squire_gear, Some(PathBuf::from("my_squire.json")));
    assert!(p(&["summary", "build.xml", "--squire-gear"]).is_err());

    // Inline JSON source works without disk I/O.
    let raw = r#"{"schema":"squire-gear/1","slots":{}}"#;
    assert_eq!(read_squire_gear_source(raw).unwrap(), raw);
}

#[test]
fn rank_listings_and_audit_gear_flags_parse_cleanly() {
    let r = p(&[
        "rank-listings",
        "build.xml",
        "--file",
        "page.txt",
        "--slot",
        "helmet",
        "--stat",
        "AllDPS",
        "--no-keep-runes",
        "--preset",
        "boss",
        "--config",
        "bannerPlanted=true",
    ])
    .unwrap();
    assert_eq!(r.pos, vec!["rank-listings", "build.xml"]);
    assert_eq!(r.file.as_deref(), Some("page.txt"));
    assert_eq!(r.slot.as_deref(), Some("helmet"));
    assert_eq!(r.stats, vec!["AllDPS"]);
    assert!(r.no_keep_runes);
    assert_eq!(r.preset.as_deref(), Some("boss"));
    assert_eq!(r.config, vec![("bannerPlanted".into(), "true".into())]);

    let a = p(&["audit-gear", "build.xml", "--stat", "FullDPS", "--include-jewels"]).unwrap();
    assert_eq!(a.pos, vec!["audit-gear", "build.xml"]);
    assert_eq!(a.stats, vec!["FullDPS"]);
    assert!(a.include_jewels);
}

#[test]
fn skill_flag_parses_default_positional_and_inline_topics() {
    let d = p(&["--skill"]).unwrap();
    assert!(d.skill);
    assert!(d.skill_topic.is_none());
    assert!(d.pos.is_empty());

    let pos = p(&["--skill", "traps"]).unwrap();
    assert!(pos.skill);
    assert!(pos.skill_topic.is_none());
    assert_eq!(pos.pos, vec!["traps"]);

    let inl = p(&["--skill=calc"]).unwrap();
    assert!(inl.skill);
    assert_eq!(inl.skill_topic.as_deref(), Some("calc"));
    assert!(inl.pos.is_empty());
}
