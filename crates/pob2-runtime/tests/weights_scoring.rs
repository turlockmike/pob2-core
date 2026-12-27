//! `weights` scores one thing one way: the probe weights, `sum_to_beat`, `other_bases` and
//! `--unique` have to agree, because their numbers are compared with each other. Each test works
//! out the expected value from another part of the response.

use pob2_runtime::server::CancelToken;
use pob2_runtime::weights::WeightsParams;
use pob2_runtime::{Engine, EngineOptions};
use serde_json::{json, Value};
use std::path::Path;

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn weights(xml: &str, params: Value) -> Value {
    let pack = pob2_data::Pack::open(root().join("packs/poe2-1_0.pack")).unwrap();
    let eng = Engine::new(std::sync::Arc::new(pack), EngineOptions::default());
    eng.load(xml, None).unwrap();
    let params: WeightsParams = serde_json::from_value(params).unwrap();
    eng.weights(&params, &CancelToken::new()).unwrap()
}

fn row<'a>(list: &'a Value, key: &str, value: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|r| r[key] == value).unwrap_or_else(|| panic!("no {key} {value} in {list}"))
}

/// A trade search adds up the listing's mods times their weights. An equipped item whose only mod
/// is Life therefore sets the bar at `Life x Life weight`. On the Squire's gear that Life protects
/// the Squire and not the player, so the bar was 0 while listings scored for the same Life.
#[test]
fn sum_to_beat_counts_the_squires_life_like_the_listing_weights_do() {
    let xml = include_str!("data/squire_build.xml").replace("+90 to maximum Life\n+35% to Fire Resistance\n+25 to Strength", "+90 to maximum Life");
    let out = weights(&xml, json!({ "slot": "squire-body" }));
    let life = row(&out["weights"], "id", "pseudo.pseudo_total_life");
    let per_life = life["weight"].as_f64().unwrap();
    let bar = out["sum_to_beat"].as_f64().unwrap();
    assert!(per_life > 0.0, "{life}");
    assert!(out["estimates"].as_array().unwrap().contains(&json!("squire_combat")), "{}", out["estimates"]);
    assert!((bar - 90.0 * per_life).abs() <= 0.05 * 90.0 * per_life, "sum_to_beat {bar}, 90 Life x {per_life}");
}

/// One point of Spirit is worth the same on a rare and on a Unique, whatever is equipped.
#[test]
fn a_uniques_spirit_is_worth_what_a_rares_is() {
    let xml = std::fs::read_to_string(root().join("fixtures/archetypes/06_lich_minion_spectre.xml")).unwrap();
    let probe = weights(&xml, json!({ "slot": "amulet" }));
    let spirit = row(&probe["probes"], "stat_key", "spirit");
    let per_point = spirit["per_unit_score"].as_f64().unwrap();
    assert!(per_point > 0.0 && spirit["dps_pct"] == 0.0 && spirit["ehp_pct"] == 0.0, "{spirit}");

    let line = |xml: &str| {
        let out = weights(xml, json!({ "unique": "Grip of Kulemak" }));
        let r = row(&out["variable_lines"], "line", "(6-10)% increased Spirit");
        assert!(r["dps_spread_pct"] == 0.0 && r["ehp_spread_pct"] == 0.0, "{r}");
        r["score_spread"].as_f64().unwrap()
    };
    let spread = line(&xml);
    let points = spread / per_point;
    assert!((points - points.round()).abs() < 0.05 && points > 1.0, "{spread} is not a whole number of points worth {per_point}");

    // Worn in place of a ring with 500 Spirit, the build loses Spirit either way. The line adds the
    // same, so it is worth the same.
    let ring = "<Item id=\"9001\">Rarity: RARE\nTest Loop\nGold Ring\nImplicits: 0\n+500 to Spirit</Item>";
    let worn = with_ring(&xml.replacen("<ItemSet ", &format!("{ring}<ItemSet "), 1), 9001);
    assert_eq!(line(&worn), spread);
}

/// Puts an item in Ring 1 of the first item set.
fn with_ring(xml: &str, id: u32) -> String {
    let start = xml.find("<ItemSet ").unwrap();
    let open_end = start + xml[start..].find('>').unwrap() + 1;
    let end = open_end + xml[open_end..].find("</ItemSet>").unwrap();
    let kept: String = xml[open_end..end].lines().filter(|l| !l.contains("name=\"Ring 1\"")).collect::<Vec<_>>().join("\n");
    format!("{}<Slot name=\"Ring 1\" itemId=\"{id}\"/>{kept}{}", &xml[..open_end], &xml[end..])
}
