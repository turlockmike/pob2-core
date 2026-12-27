//! Full-precision baseline of the shipped engine on the 1.0 pack.
//!
//! **This detects change; it does not show that a number is right.** The file is written by the
//! engine it checks. Correctness comes from the parity gate (snapshots of an independent
//! implementation, `fixtures/snapshots` and `fixtures/adversarial/*.oracle.json`), from the
//! hand-derived cases in `crates/pob2-calc/tests`, and from the game.
//!
//! It covers what the gate leaves out: the whole output tables of the shipped rules, including
//! those Path of Building does not have, on every fixture build. A changed value means: find out
//! why. If the change is intended, rewrite the file and say in the commit what moved:
//!
//! ```text
//! POB2_WRITE_BASELINE=1 cargo test --release -p pob2-parity --test baseline
//! ```

use pob2_calc::breakdown::BreakdownNode;
use pob2_calc::sweep::{node_power_multi, SweepSpec};
use pob2_calc::{BaseSnapshot, BuildOptions, Engine, FullDpsOptions, FullDpsSelection, Phase2Options};
use pob2_cli::calc::CalcData;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const FILE: &str = "fixtures/baselines/engine-1_0.json";
/// Breakdown keys recorded per build, as the whole formula tree.
const BREAKDOWNS: [&str; 6] = ["Life", "EnergyShield", "Armour", "Evasion", "TotalDPS", "TotalEHP"];
/// Builds with a Node Power sweep to this depth.
const SWEEPS: [(&str, u32); 4] = [
    ("fixtures/moonlaif.char.json", 3),
    ("fixtures/adversarial/p2_04_spell_crit_pen_exposure.xml", 3),
    ("fixtures/adversarial/p6_02_dual_weapon_set_sweep.xml", 3),
    ("fixtures/archetypes/01_warrior_melee_2h.xml", 3),
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Shortest decimal that reads back as the same binary64 value.
fn exact(v: f64) -> Value {
    json!(format!("{v:?}"))
}

fn table<'a>(rows: impl Iterator<Item = (&'a str, f64)>) -> Value {
    Value::Object(rows.map(|(k, v)| (k.to_owned(), exact(v))).collect())
}

/// Every node of a breakdown: label, value and named inputs by node id.
fn breakdown(root: &BreakdownNode) -> Value {
    let mut out = Map::new();
    root.walk(&mut |n| {
        let inputs: Vec<Value> = n.inputs.iter().flatten().map(|i| json!([i.name, i.value.map(exact)])).collect();
        out.insert(n.node_id.clone(), json!([n.label, n.value.map(exact), inputs]));
    });
    Value::Object(out)
}

fn builds() -> Vec<String> {
    let mut out = vec!["fixtures/moonlaif.char.json".to_owned(), "fixtures/phase2_attack.xml".to_owned(), "fixtures/phase2_dot.xml".to_owned()];
    for dir in ["fixtures/adversarial", "fixtures/archetypes"] {
        for e in std::fs::read_dir(repo().join(dir)).unwrap() {
            let name = e.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".xml") {
                out.push(format!("{dir}/{name}"));
            }
        }
    }
    out.sort();
    out
}

fn evaluate(calc: &CalcData, pack: &pob2_data::Pack, rel: &str) -> Value {
    let text = std::fs::read_to_string(repo().join(rel)).unwrap();
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).unwrap_or_else(|e| panic!("{rel}: {e}"));
    let mut out = Map::new();
    for ws in [1u8, 2] {
        let opts = Phase2Options { build: BuildOptions { weapon_set: Some(ws), ..Default::default() }, ..Default::default() };
        let ev = calc.evaluate_phase2(pack, &doc, &opts).unwrap_or_else(|e| panic!("{rel}: {}", e.message));
        out.insert(
            format!("weapon_set_{ws}"),
            json!({
                "player": table(ev.player.iter()),
                "offence": table(ev.offence.output.iter()),
                "minion": ev.minion.as_ref().map(|m| json!({ "skill": m.skill_id, "main": m.main_skill_id, "output": table(m.output.iter()) })),
            }),
        );
    }
    let full = calc.evaluate_full_dps(pack, &doc, &FullDpsOptions { selection: FullDpsSelection::All, ..Default::default() }).unwrap_or_else(|e| panic!("{rel}: {}", e.message));
    out.insert(
        "full_dps".into(),
        json!({
            "total": exact(full.full_dps),
            "dot": exact(full.total_dot_dps),
            "skills": full.skills.iter().map(|s| json!([s.group, s.name, s.skill_part, exact(s.dps), exact(s.count)])).collect::<Vec<_>>(),
        }),
    );
    let mut trees = Map::new();
    for stat in BREAKDOWNS {
        let b = calc.evaluate_breakdown(pack, &doc, &Phase2Options::default(), stat, None).unwrap_or_else(|e| panic!("{rel}: {}", e.message));
        trees.insert(stat.into(), json!({ "value": b.value.map(exact), "tree": b.root.as_ref().map(breakdown) }));
    }
    out.insert("breakdowns".into(), Value::Object(trees));
    if let Some((_, depth)) = SWEEPS.iter().find(|s| s.0 == rel) {
        let tree = calc.tree(pack, &doc.tree_version).unwrap();
        let cat = calc.catalog(pack).unwrap();
        let eng = Engine { pack, game: &calc.game, parser: calc.parser_for(&doc.tree_version, None), tree: &tree, cat: &cat };
        let snap = BaseSnapshot::build(pack, &calc.game, eng.parser, &tree, &cat, &doc, &Phase2Options::default(), FullDpsSelection::All);
        let stats: Vec<String> = ["AllDPS", "FullDPS", "TotalEHP"].map(String::from).to_vec();
        let spec = SweepSpec { max_depth: Some(*depth), allocated: true, threads: 2, ..Default::default() };
        let rows = node_power_multi(&eng, &snap, &spec, &stats).unwrap();
        let tables: Map<String, Value> = stats
            .iter()
            .zip(rows)
            .map(|(s, r)| (s.clone(), Value::Object(r.rows.iter().map(|x| (x.id.to_string(), x.value.map_or(Value::Null, exact))).collect())))
            .collect();
        out.insert("node_power".into(), Value::Object(tables));
    }
    Value::Object(out)
}

fn diff(path: &str, want: &Value, got: &Value, out: &mut Vec<String>) {
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            for k in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                diff(&format!("{path}/{k}"), a.get(k).unwrap_or(&Value::Null), b.get(k).unwrap_or(&Value::Null), out);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), x, y, out);
            }
        }
        _ if want == got => {}
        _ => {
            let short = |v: &Value| v.to_string().chars().take(80).collect::<String>();
            out.push(format!("{path}: {} -> {}", short(want), short(got)));
        }
    }
}

#[test]
fn shipped_engine_matches_its_1_0_baseline() {
    let pack = pob2_data::Pack::open(repo().join("packs/poe2-1_0.pack")).expect("packs/poe2-1_0.pack (see CONTRIBUTING.md)");
    let calc = CalcData::shared(&pack, None).unwrap_or_else(|e| panic!("{}", e.message));
    let got: Map<String, Value> = builds().into_iter().map(|b| (b.clone(), evaluate(&calc, &pack, &b))).collect();
    let path = repo().join(FILE);
    if std::env::var_os("POB2_WRITE_BASELINE").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let about = "Written by the engine it checks: it detects change and does not show that a value is right. See crates/pob2-parity/tests/baseline.rs.";
        // One build section per line keeps the file reviewable without tripling its size.
        let mut s = format!("{{\n\"about\": {},\n\"pack_hash\": {},\n\"builds\": {{\n", json!(about), json!(pack.pack_hash()));
        for (i, (b, v)) in got.iter().enumerate() {
            let sections: Vec<String> = v.as_object().unwrap().iter().map(|(k, x)| format!("  {}: {x}", json!(k))).collect();
            s += &format!("{}{}: {{\n{}\n}}", if i > 0 { ",\n" } else { "" }, json!(b), sections.join(",\n"));
        }
        std::fs::write(&path, s + "\n}\n}\n").unwrap();
        return;
    }
    let want: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap();
    let mut out = Vec::new();
    diff("", &want["builds"], &Value::Object(got), &mut out);
    let pack_note = if want["pack_hash"] == json!(pack.pack_hash()) { "" } else { " (the baseline was written with another pack)" };
    assert!(out.is_empty(), "{} values changed{pack_note}; the first 40:\n{}", out.len(), out[..out.len().min(40)].join("\n"));
}
