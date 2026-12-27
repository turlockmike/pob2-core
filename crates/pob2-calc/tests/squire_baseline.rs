//! Every output of the Squire companion over gem, gear and enemy variants, to the last bit.
//!
//! **This detects change; it does not show that a number is right.** There is no reference
//! implementation of the 1.0 Squire, so the file is written by the engine it checks. If a change is
//! intended, rewrite the file and say in the commit what moved:
//!
//! ```text
//! POB2_WRITE_BASELINE=1 cargo test --release -p pob2-calc --test squire_baseline
//! ```

mod common;

use pob2_calc::config::ConfigOverrides;
use pob2_calc::phase2::evaluate_build_phase2;
use pob2_calc::{BuildOptions, Phase2Options};
use pob2_model::ConfigValue;
use serde_json::{json, Map, Value};

const FILE: &str = "tests/data/squire-1_0.json";

/// `(name, gems beside Summon Squire)`. Each has to change some output of the first one.
const GEMS: [(&str, &[&str]); 30] = [
    ("whirling_assault", &["Whirling Assault"]),
    ("no_attack", &[]),
    ("tempest_bell", &["Tempest Bell"]),
    ("whirling_assault_and_bell", &["Whirling Assault", "Tempest Bell"]),
    ("eviscerate", &["Eviscerate"]),
    ("sunder", &["Sunder"]),
    ("molten_forge", &["Molten Forge"]),
    ("sunder_and_molten_forge", &["Sunder", "Molten Forge"]),
    ("heft", &["Whirling Assault", "Heft"]),
    ("uul_netol", &["Whirling Assault", "Uul-Netol's Embrace"]),
    ("xoph", &["Whirling Assault", "Xoph's Pyre"]),
    ("tul", &["Whirling Assault", "Tul's Stillness"]),
    ("esh", &["Whirling Assault", "Esh's Radiance"]),
    ("fire_attunement", &["Whirling Assault", "Fire Attunement"]),
    ("rakiata", &["Whirling Assault", "Rakiata's Flow"]),
    ("elemental_armament", &["Whirling Assault", "Elemental Armament I"]),
    ("elemental_armament_2", &["Whirling Assault", "Elemental Armament II"]),
    ("feeding_frenzy", &["Whirling Assault", "Feeding Frenzy I"]),
    ("feeding_frenzy_2", &["Whirling Assault", "Feeding Frenzy II"]),
    ("rage", &["Whirling Assault", "Rage I"]),
    ("vorana", &["Whirling Assault", "Vorana's Siege"]),
    ("close_combat", &["Whirling Assault", "Close Combat I"]),
    ("close_combat_2", &["Whirling Assault", "Close Combat II"]),
    ("concentrated_area", &["Whirling Assault", "Concentrated Area"]),
    ("momentum", &["Whirling Assault", "Momentum"]),
    ("ancestral_call", &["Whirling Assault", "Ancestral Call I"]),
    ("rapid_attacks", &["Whirling Assault", "Rapid Attacks I"]),
    ("rapid_attacks_2", &["Whirling Assault", "Rapid Attacks II"]),
    ("supercritical", &["Whirling Assault", "Supercritical"]),
    ("uruks_smelting", &["Whirling Assault", "Uruk's Smelting"]),
];

/// Skills in another group whose debuff the Squire counts on.
const OTHER_SKILLS: [&str; 3] = ["Malice", "Vulnerability", "Armour Breaker"];

const DUALITY: &str = "Rarity: UNIQUE\nDuality\nRunemastered Warding Quarterstaff\nQuality: 20\nRunic Ward: 49\nPhysical Damage: 387-639\nElemental Damage: 12-24\nCritical Hit Chance: 10%\nAttacks per Second: 1.58\nImplicits: 0\n+49 to maximum Runic Ward\n+20% to Critical Damage Bonus\n10% increased Weapon Damage per 5 Strength\nGain Finality for 0.5 seconds per Combo expended when using Skills\nGain 752 Guard for 0.5 seconds per Combo expended when using Skills";
const RARE_STAFF: &str = "Rarity: RARE\nViper Pole\nDreaming Quarterstaff\nPhysical Damage: 319-446\nFire Damage: 84-122\nCold Damage: 10-20\nLightning Damage: 5-150\nChaos Damage: 11-31\nCritical Hit Chance: 7.5%\nAttacks per Second: 1.40\nImplicits: 0\n+3 to Level of all Attack Skills\n55% increased Elemental Damage with Attacks\nGain 20% of Damage as Extra Damage of a random Element";
const SPRINKLER: &str = "Rarity: UNIQUE\nBrutus' Lead Sprinkler\nRuneforged Morning Star\nPhysical Damage: 98-147\nCritical Hit Chance: 5%\nAttacks per Second: 1.32\nImplicits: 0\n+25 to Strength\n6 to 12 Added Attack Fire Damage per 25 Strength\nGain 5% of Damage as Extra Damage of all Elements";
const IRONGRASP: &str = "Rarity: UNIQUE\nIrongrasp\nKnight Armour\nArmour: 402\nEvasion Rating: 363\nImplicits: 0\n+124 to Strength\nIron Will";
const CROWN: &str = "Rarity: UNIQUE\nCrown of Eyes\nVermeil Circlet\nEnergy Shield: 192\nImplicits: 0\n+10 to all Attributes\n-10% to Fire Resistance\nIncreases and Reductions to Spell Damage also apply to Attacks";
const GLOVES: &str = "Rarity: RARE\nIron Grips\nSectioned Bracers\nImplicits: 0\n+12 to Strength\nAdds 6 to 11 Physical Damage to Attacks\nAdds 10 to 17 Fire Damage to Attacks\n12% increased Attack Speed\n22% increased Critical Hit Chance\n25% increased Critical Damage Bonus\n+13% to Cold Resistance\n+2 to Level of all Melee Skills\nCritical Hit Chance is Lucky against Parried enemies";
const BOOTS: &str = "Rarity: RARE\nStride Spurs\nRuneforged Studded Boots\nImplicits: 0\n+62 to maximum Life\n+15% to Fire Resistance\n+18% to Lightning Resistance\n+11% to Chaos Resistance\nCulling Strike";

/// `(name, Squire slots)`; no slots: the default kit.
const GEAR: [(&str, &[(&str, &str)]); 4] = [
    ("default", &[]),
    ("rares", &[("Weapon 1", RARE_STAFF), ("Gloves", GLOVES), ("Boots", BOOTS)]),
    ("uniques", &[("Weapon 1", DUALITY), ("Body Armour", IRONGRASP), ("Helmet", CROWN), ("Gloves", GLOVES), ("Boots", BOOTS)]),
    ("dual_wield", &[("Weapon 1", SPRINKLER), ("Weapon 2", SPRINKLER), ("Helmet", CROWN)]),
];

/// `(name, enemy)`: `boss, parried, armour broken`.
const ENEMIES: [(&str, bool, bool, bool); 4] = [("normal", false, false, false), ("boss", true, false, false), ("parried", false, true, false), ("broken_boss", true, false, true)];

fn xml(gems: &[&str], other: Option<&str>, gear: &[(&str, &str)]) -> String {
    let gem = |n: &&str| format!("<Gem nameSpec=\"{n}\" level=\"20\" quality=\"10\" enabled=\"true\"/>");
    let items: String = gear.iter().enumerate().map(|(i, (_, text))| format!("<Item id=\"{}\">{text}</Item>", i + 2)).collect();
    let slots: String = gear.iter().enumerate().map(|(i, (slot, _))| format!("<Slot name=\"{slot}\" itemId=\"{}\"/>", i + 2)).collect();
    let squire_set = if gear.is_empty() { String::new() } else { format!("<ItemSet id=\"2\" title=\"Squire\">{slots}</ItemSet>") };
    let other = other.map(|n| format!("<Skill enabled=\"true\">{}</Skill>", gem(&n))).unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="90" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="50986"/></Tree>
  <Items activeItemSet="1">
    <Item id="1">Rarity: RARE
Companion Band
Gold Ring
Implicits: 0
+103 to Strength
Companions gain your Strength
Minions have 40% increased maximum Life
Minions deal 104% increased Damage
Minions have 10% reduced Life Recovery rate</Item>{items}
    <ItemSet id="1"><Slot name="Ring 1" itemId="1"/></ItemSet>{squire_set}
  </Items>
  <Skills activeSkillSet="1"><SkillSet id="1">
    <Skill enabled="true" mainActiveSkill="1">{}{}</Skill>{other}
  </SkillSet></Skills>
</PathOfBuilding2>"#,
        gem(&"Summon Squire"),
        gems.iter().map(gem).collect::<String>(),
    )
}

fn outputs(xml: &str, (_, boss, parried, broken): (&str, bool, bool, bool)) -> Value {
    let doc = pob2_model::import(xml, Some(common::pack()), &Default::default()).unwrap();
    let mut overrides = ConfigOverrides::default().set("enemyIsBoss", ConfigValue::String(if boss { "Pinnacle" } else { "None" }.into()));
    if parried {
        overrides = overrides.set("parryActive", ConfigValue::Bool(true));
    }
    if broken {
        overrides = overrides.set("conditionEnemyArmourBroken", ConfigValue::Bool(true));
    }
    let opts = Phase2Options { build: BuildOptions { overrides, ..Default::default() }, ..Default::default() };
    let cat = pob2_calc::SkillCatalog::from_pack(common::pack()).unwrap();
    let ev = evaluate_build_phase2(common::pack(), common::game(), common::parser(), common::tree_data(), &cat, &doc, &opts);
    let minion = ev.minion.expect("the Squire is the main skill's minion");
    assert_eq!(minion.skill_id, pob2_calc::squire::SQUIRE_SKILL_ID);
    // Shortest decimal that reads back as the same binary64 value.
    Value::Object(minion.output.iter().map(|(k, v)| (k.to_owned(), json!(format!("{v:?}")))).collect())
}

fn all() -> Map<String, Value> {
    let mut out = Map::new();
    let [normal, boss, parried, broken] = ENEMIES;
    let [default, rares, uniques, dual] = GEAR;
    for (name, gems) in GEMS {
        out.insert(format!("rares/boss/{name}"), outputs(&xml(gems, None, rares.1), boss));
    }
    for other in OTHER_SKILLS {
        out.insert(format!("rares/boss/{other}"), outputs(&xml(GEMS[0].1, Some(other), rares.1), boss));
    }
    // A broken Armour on the enemy replaces the hand-set Armour Break of the supports.
    out.insert("rares/broken_boss/uruks_smelting".into(), outputs(&xml(GEMS[29].1, None, rares.1), broken));
    let bell = GEMS[3].1;
    for gear in [default, rares, uniques, dual] {
        for enemy in [normal, boss, parried, broken] {
            out.insert(format!("{}/{}/whirling_assault_and_bell", gear.0, enemy.0), outputs(&xml(bell, None, gear.1), enemy));
        }
    }
    out
}

#[test]
fn squire_outputs_match_their_baseline() {
    let got = all();
    let first = &got["rares/boss/whirling_assault"];
    let idle: Vec<&String> = got.iter().filter(|(k, v)| !k.ends_with("/whirling_assault") && *v == first).map(|(k, _)| k).collect();
    assert!(idle.is_empty(), "variants that change nothing: {idle:?}");

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE);
    if std::env::var_os("POB2_WRITE_BASELINE").is_some() {
        let rows: Vec<String> = got.iter().map(|(k, v)| format!("{}: {v}", json!(k))).collect();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{{\n{}\n}}\n", rows.join(",\n"))).unwrap();
        return;
    }
    let want: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(want.keys().eq(got.keys()), "other variants than the file has");
    let moved: Vec<String> = want
        .iter()
        .flat_map(|(k, w)| w.as_object().unwrap().iter().filter(|(s, v)| got[k].get(s) != Some(v)).map(move |(s, v)| (k, s, v)))
        .map(|(k, s, v)| format!("{k}: {s} {v} -> {}", got[k].get(s).unwrap_or(&Value::Null)))
        .collect();
    assert!(moved.is_empty(), "{} values changed:\n{}", moved.len(), moved[..moved.len().min(40)].join("\n"));
}
