//! Full `weights` responses, compared byte for byte with `tests/data/weights_<tree>.jsonl`.
//!
//! The goldens were written by the code as it was before `weights.rs` was split into stages. They
//! are compared as text, so `-0.0` against `0.0` or a change in the last digit of a float fails.
//! After an intended change in behaviour, rewrite them and review the diff:
//!   POB2_WRITE_GOLDENS=1 cargo test --release -p pob2-runtime --test weights_golden

use pob2_runtime::server::CancelToken;
use pob2_runtime::weights::WeightsParams;
use pob2_runtime::{Engine, EngineOptions};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Squire build with gear on both characters, plus the banner and Blasphemy gems that switch on
/// the jewel reach floors. No other fixture has a Squire.
const SQUIRE_XML: &str = include_str!("data/squire_build.xml");

/// `(build, params)`. A build is a path under `fixtures/`, or `squire` for [`SQUIRE_XML`].
fn cases() -> Vec<(&'static str, Value)> {
    let warrior = "archetypes/01_warrior_melee_2h.xml";
    let caster = "archetypes/02_sorceress_spell_crit.xml";
    let shield = "archetypes/04_titan_tri_defence_block_deflect.xml";
    let lich = "archetypes/06_lich_minion_spectre.xml";
    let archer = "archetypes/08_deadeye_bow_crit_conversion.xml";
    let ci = "adversarial/adv03_sorceress_ci_es.xml";
    let unarmed = "adversarial/adv04_eb_mom_keystones.xml";
    let spirit = "adversarial/p3_01_spirit_reservation_stacking.xml";
    let capped = "adversarial/p5_05_ehp_edge_cases.xml";
    let companion = "adversarial/p4_05_companion_and_totem.xml";
    vec![
        // Batch scopes: every slot of a non-minion, a minion and a Squire build.
        (warrior, json!({ "slot": "gear" })),
        (lich, json!({ "slot": "gear", "mode": "damage" })),
        ("squire", json!({ "slot": "squire" })),
        ("squire", json!({ "slot": "helmet,squire-shield,emerald", "mode": "survival" })),
        // Weapons and off-hands.
        (caster, json!({ "slot": "weapon 1" })),
        (caster, json!({ "slot": "weapon 2" })),
        (caster, json!({ "slot": "staff" })),
        (archer, json!({ "slot": "weapon 1" })),
        (archer, json!({ "slot": "weapon 2" })),
        (shield, json!({ "slot": "weapon 1" })),
        (shield, json!({ "slot": "weapon 2" })),
        (companion, json!({ "slot": "weapon 1" })),
        (spirit, json!({ "slot": "sceptre", "min_minion": 0 })),
        (unarmed, json!({ "slot": "weapon 1" })),
        (unarmed, json!({ "slot": "quarterstaff" })),
        (unarmed, json!({ "slot": "sceptre" })),
        (unarmed, json!({ "slot": "buckler" })),
        // Jewels: any colour and each colour, with and without minions.
        (archer, json!({ "slot": "jewels" })),
        (archer, json!({ "slot": "jewel" })),
        (lich, json!({ "slot": "jewels" })),
        (lich, json!({ "slot": "jewel" })),
        ("squire", json!({ "slot": "jewel" })),
        ("squire", json!({ "slot": "sapphire", "mode": "damage" })),
        // Chaos Inoculation, spirit and empty armour or jewellery slots.
        (ci, json!({ "slot": "helmet" })),
        (ci, json!({ "slot": "ring", "flux": false })),
        (ci, json!({ "slot": "body", "min_es": 0 })),
        (spirit, json!({ "slot": "amulet" })),
        (spirit, json!({ "slot": "body", "mode": "survival" })),
        (companion, json!({ "slot": "ring 2" })),
        // Request options.
        (warrior, json!({ "slot": "ring", "flux": false, "mode": "survival", "league": "Test League" })),
        (warrior, json!({ "slot": "boots", "max_price": 5.0, "currency": "divine", "min_weight": 12.5 })),
        (warrior, json!({ "slot": "gloves", "max_price": 2.5, "currency": "relative", "min_es": 90 })),
        (warrior, json!({ "slot": "belt", "flux_prices": { "blazing": 7.25, "void": 11.0 } })),
        (lich, json!({ "slot": "amulet", "min_minion": 5, "flux": false })),
        ("squire", json!({ "slot": "squire-boots", "flux": false })),
        ("squire", json!({ "slot": "amulet", "min_minion": 2, "max_price": 0.0 })),
        // `--unique`: rolled gear, a variant jewel, a jewel with ranges, a built-in one, no match.
        (warrior, json!({ "unique": "Hrimnor's Hymn" })),
        (lich, json!({ "unique": "Heart of the Well", "max_price": 3.0 })),
        (lich, json!({ "unique": "Pale Sovereign's Demand", "max_price": 1.5, "currency": "any" })),
        (archer, json!({ "unique": "Against the Darkness" })),
        (warrior, json!({ "unique": "No Such Unique" })),
        // Rejected requests.
        (warrior, json!({ "slot": "helmet", "mode": "bogus" })),
        (warrior, json!({ "slot": "bogus" })),
        // Resistances at the cap, the default Energy Shield filter of a focus, a Unique with Spirit.
        (capped, json!({ "slot": "helmet" })),
        (capped, json!({ "slot": "ring", "flux": false })),
        (ci, json!({ "slot": "weapon 2" })),
        (lich, json!({ "unique": "Grip of Kulemak" })),
    ]
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// One line per case. The fixtures are 0.5 builds; on the 1.0 pack they use the 1.0 tree.
fn run_cases(pack: pob2_data::Pack, tree: &str) -> Vec<String> {
    let eng = Engine::new(
        std::sync::Arc::new(pack),
        EngineOptions { rules_dir: Some(root().join("packs")), ..Default::default() },
    );
    let token = CancelToken::new();
    let mut loaded = "";
    cases()
        .into_iter()
        .map(|(build, params)| {
            if build != loaded {
                let xml = if build == "squire" {
                    SQUIRE_XML.to_owned()
                } else {
                    std::fs::read_to_string(root().join("fixtures").join(build)).unwrap()
                };
                eng.load(&xml.replace("treeVersion=\"0_5\"", &format!("treeVersion=\"{tree}\"")), None).unwrap();
                loaded = build;
            }
            let parsed: WeightsParams = serde_json::from_value(params.clone()).unwrap();
            let mut line = json!({ "build": build, "params": params });
            match eng.weights(&parsed, &token) {
                Ok(v) => line["ok"] = v,
                Err(e) => line["error"] = json!(e),
            }
            line.to_string()
        })
        .collect()
}

fn check(pack: pob2_data::Pack, tree: &str) {
    let hash = pack.pack_hash().to_owned();
    let got = run_cases(pack, tree);
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/weights_{tree}.jsonl"));
    if std::env::var_os("POB2_WRITE_GOLDENS").is_some() {
        std::fs::write(&path, got.join("\n") + "\n").unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let want: Vec<&str> = text.lines().collect();
    assert!(want[0].contains(&hash), "the goldens were written with another {tree} pack than {hash}");
    assert_eq!(got.len(), want.len(), "number of cases");
    for (g, w) in got.iter().zip(want) {
        if g != w {
            let at = g.bytes().zip(w.bytes()).take_while(|(a, b)| a == b).count();
            let near = |s: &str| String::from_utf8_lossy(&s.as_bytes()[at.saturating_sub(120)..s.len().min(at + 80)]).into_owned();
            let case: Value = serde_json::from_str(g).unwrap();
            panic!("{} {} differs at byte {at}\n got: {}\nwant: {}", case["build"], case["params"], near(g), near(w));
        }
    }
}

#[test]
fn weights_match_the_goldens_on_the_0_5_pack() {
    check(pob2_data::Pack::open(root().join("packs/poe2-0_5.pack")).unwrap(), "0_5");
}

#[test]
fn weights_match_the_goldens_on_the_1_0_pack() {
    let path = root().join("packs/poe2-1_0.pack");
    if !path.is_file() {
        return;
    }
    check(pob2_data::Pack::open(&path).unwrap(), "1_0");
}
