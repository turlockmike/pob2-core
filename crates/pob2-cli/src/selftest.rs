//! `pob2 --selftest` and RPC `selftest` (CAP-11 §11). The RPC form runs the in-process checks;
//! the CLI form adds round trips over every transport against child `pob2 serve` processes.
//! Never uses the network beyond loopback and never contacts the oracle.

use crate::client;
use pob2_data::Pack;
use pob2_sdk::SelftestCheck;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// A tiny PoB2 XML build used for the stdio/IPC/HTTP round trips.
pub const MICRO_XML: &str = r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/><Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" mainActiveSkill="1"><Gem nameSpec="Raise Zombie" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills><Tree activeSpec="1"><Spec treeVersion="0_5" classId="3" ascendClassId="0" nodes=""/></Tree></PathOfBuilding2>"#;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Locate `fixtures/moonlaif.char.json`: `$POB2_FIXTURES`, `./fixtures`, next to the executable's
/// repository (`target/<profile>/pob2` ⇒ `<repo>/fixtures`), then the source tree.
pub fn find_moonlaif() -> Option<PathBuf> {
    let name = "moonlaif.char.json";
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("POB2_FIXTURES") {
        c.push(PathBuf::from(d).join(name));
    }
    c.push(PathBuf::from("fixtures").join(name));
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            c.push(anc.join("fixtures").join(name));
        }
    }
    c.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name));
    c.into_iter().find(|p| p.is_file())
}

fn check(name: &str, r: Result<Value, Value>) -> SelftestCheck {
    match r {
        Ok(d) => SelftestCheck::new(name, true, Some(d)),
        Err(d) => SelftestCheck::new(name, false, Some(d)),
    }
}

/// Checks that need no child process: pack hash, sniffing, moonlaif.
pub fn in_process_checks(pack: &Pack, path: Option<&str>, step: Option<&str>) -> Vec<SelftestCheck> {
    let mut out = Vec::new();
    out.push(check(
        "pack: discovered and hash verified",
        match pack.verify() {
            Ok(()) => Ok(json!({ "path": path, "step": step, "pack_hash": pack.pack_hash(), "fork_commit": pack.header().fork_commit,
                "tree_versions": pack.header().tree_versions })),
            Err(e) => Err(json!({ "path": path, "error": format!("{}: {}", e.code, e.message) })),
        },
    ));

    let sniff = || -> Result<Value, Value> {
        use pob2_model::SourceFormat as F;
        let cases = [
            ("<?xml version=\"1.0\"?>\n<PathOfBuilding2><Build/></PathOfBuilding2>", F::Xml),
            ("{\"character\": {\"class\": \"Witch3\"}}", F::GggJson),
            ("eNqzCXBJLEnMSbSzCcgvzSvJLwIAHxsEtQ==", F::Code),
        ];
        for (input, want) in cases {
            match pob2_model::sniff(input) {
                Ok(f) if f == want => {}
                other => return Err(json!({ "input": input, "expected": format!("{want:?}"), "got": format!("{other:?}") })),
            }
        }
        match pob2_model::sniff("<PathOfBuilding><Build/></PathOfBuilding>") {
            Err(e) if e.code == "import.poe1_build" => {}
            other => return Err(json!({ "poe1": format!("{other:?}") })),
        }
        Ok(json!({ "xml": "xml", "json": "json", "code": "code", "poe1": "import.poe1_build" }))
    };
    out.push(check("format sniffing (xml/json/code) and PoE1 rejection", sniff()));

    let has_0_5_tree = pack.header().tree_versions.iter().any(|v| v == "0_5");
    if !has_0_5_tree {
        let smoke_1_0 = || -> Result<Value, Value> {
            use pob2_calc::gem::SkillCatalog;
            use pob2_calc::overlay::{whatif, OverlayEdit, WhatifOptions};
            use pob2_calc::snapshot::BaseSnapshot;
            use pob2_calc::{BuildOptions, Engine, FullDpsSelection, GameData, PerformOptions, Phase2Options, TreeData};
            use pob2_mods::ModParser;
            let cat = SkillCatalog::from_pack(pack).map_err(|e| json!({ "error": e }))?;
            let undead_id = cat.skill_types.id("CreatesUndeadMinion");
            let aura_id = cat.skill_types.id("Aura");
            let and_id = cat.skill_types.id("AND");
            if undead_id != Some(127) || aura_id != Some(39) || and_id != Some(74) {
                return Err(json!({
                    "error": "canonical SkillType IDs misaligned with parser-rules",
                    "CreatesUndeadMinion": undead_id,
                    "Aura": aura_id,
                    "AND": and_id,
                }));
            }
            let rules = pack
                .embedded_parser_rules()
                .map_err(|e| json!({ "error": format!("{e:?}") }))?
                .ok_or_else(|| json!({ "error": "missing embedded parser rules" }))?;
            let parser = ModParser::from_rules_bytes(rules)
                .map_err(|e| json!({ "error": format!("{e:?}") }))?
                .with_poe2_extensions(true);
            let game = GameData::from_pack(pack).map_err(|e| json!({ "error": e }))?;
            let tree = TreeData::new(pack, "1_0", &parser).map_err(|e| json!({ "error": e.message }))?;
            let xml = r#"<?xml version="1.0" encoding="UTF-8"?><PathOfBuilding2><Build level="80" targetVersion="0_1" className="Witch" ascendClassName="Infernalist" mainSocketGroup="1"><Spectre id="Metadata/Monsters/LeagueIncursionNew/CommanderNew/VaalGuardSpearIncursion"/></Build><Items activeItemSet="1"><Item id="1">Rarity: UNIQUE
Enfolding Dawn
Pilgrim Vestments
Implicits: 0
+200 to Spirit</Item><Item id="2">Rarity: RARE
Plain Boots
Bound Sandals
Implicits: 0
+30 to maximum Life</Item><ItemSet id="1"><Slot name="Body Armour" itemId="1"/><Slot name="Boots" itemId="2"/></ItemSet></Items><Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" includeInFullDPS="true" set1="true" set2="true" mainActiveSkill="1"><Gem nameSpec="Spectre: Vaal Guard" skillId="SummonSpectrePlayer" gemId="Metadata/Items/Gems/SkillGemSummonSpectre" variantId="SummonSpectre" level="16" quality="0" enabled="true" enableGlobal1="true" enableGlobal2="true" count="5" skillMinion="Metadata/Monsters/LeagueIncursionNew/CommanderNew/VaalGuardSpearIncursion"/></Skill></SkillSet></Skills><Tree activeSpec="1"><Spec treeVersion="1_0" classId="1" ascendClassId="1" nodes="54447"/></Tree></PathOfBuilding2>"#;
            let doc = pob2_model::import(xml, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
            let opts = Phase2Options {
                build: BuildOptions {
                    perform: PerformOptions { rules: Some(pob2_calc::constants::RulesVersion::V1_0), ..Default::default() },
                    ..Default::default()
                },
                main_socket_group: Some(1),
                main_active_skill: None,
            };
            let snap = BaseSnapshot::build(pack, &game, &parser, &tree, &cat, &doc, &opts, FullDpsSelection::None);
            let eng = Engine { pack, game: &game, parser: &parser, tree: &tree, cat: &cat };
            let bones = "Rarity: UNIQUE\nBones of Ullr\nLattice Sandals\nImplicits: 0\n28% increased Reservation Efficiency of Skills which create Undead Minions\n";
            let res = whatif(
                &eng,
                &snap,
                &[OverlayEdit::ReplaceItem { slot: "Boots".into(), raw: bones.into() }],
                &WhatifOptions { stats: vec!["SpiritReserved".into()], fulldps: false, ehp: None, scorecard: false, debug_verify: false },
            )
            .map_err(|e| json!({ "error": e.message }))?;
            let before = res.before.get("SpiritReserved").copied().flatten().unwrap_or(0.0);
            let after = res.after.get("SpiritReserved").copied().flatten().unwrap_or(0.0);
            if !(before >= 150.0 && after < before - 25.0) {
                return Err(json!({ "error": "Bones of Ullr did not reduce SpiritReserved", "before": before, "after": after }));
            }
            Ok(json!({
                "CreatesUndeadMinion": undead_id,
                "Aura": aura_id,
                "bones_before_reserved": before,
                "bones_after_reserved": after,
            }))
        };
        out.push(check("poe2 1.0 smoke: canonical SkillTypes, 1_0 tree, Bones of Ullr Spirit reservation", smoke_1_0()));
        return out;
    }

    let moon = || -> Result<Value, Value> {
        let Some(p) = find_moonlaif() else {
            return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
        };
        let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
        let t0 = Instant::now();
        let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let info = pob2_sdk::build::info_in(&doc, Default::default(), load_ms, pack);
        let groups = doc.groups().len();
        let errors = info.diagnostics.iter().filter(|d| d.is_error()).count();
        let d = json!({ "fixture": p.display().to_string(), "class": info.class, "ascendancy": info.ascendancy, "level": info.level,
            "socket_groups": groups, "allocatedNodes": info.allocated_nodes, "import_errors": errors, "load_ms": load_ms });
        let ok = info.class == "Witch" && info.ascendancy == "Lich" && info.level == 97 && groups == 10 && info.allocated_nodes == 128 && errors == 0;
        if ok {
            Ok(d)
        } else {
            Err(d)
        }
    };
    out.push(check("moonlaif: Witch/Lich 97, 10 socket groups, 128 allocated nodes", moon()));
    out.push(check("phase 1: rules load, moonlaif end-to-end Life 1747 / ES 10404 / Spirit 451", phase1(pack, path)));
    out.push(check("phase 2: moonlaif Frost Bomb (group 5) CombinedDPS 575.6031666666668 saved / 172.68095000000002 uber", phase2(pack, path)));
    out.push(check("phase 3: moonlaif Spirit 451 / reserved 219 / unreserved 232, per-group reservation, not over-reserved", phase3(pack, path)));
    out.push(check("phase 4: moonlaif PlagueBringer (group 4) / BogCorpse (group 8) minion Life, CombinedDPS and Infernal Legion IgniteDPS", phase4(pack, path)));
    out.push(check("phase 5: moonlaif Full DPS {4, 8} 289312.36818375153, TotalEHP 30655.75203249933, PhysicalMaximumHitTaken 13987, Life breakdown 1747, XML export round trip", phase5(pack, path)));
    out.push(check("phase 6: moonlaif whatif (5-dimension Scorecard + attribute_unmet red flag), search, bounded nodepower", phase6_whatif_search_sweep(pack, path)));
    out
}

/// Phase 6 end-to-end on a throwaway engine (the pack re-opened from `path`) with moonlaif:
/// `whatif` removing node 1433 drops Mana 912 → 903 with the 5-dimension Scorecard and the
/// `attribute_unmet` red flag, `search` finds "Fire Attunement", and a 2-node `nodepower` sweep
/// returns ranked rows. Bounded (`ids`, no Full DPS) so it stays fast.
fn phase6_whatif_search_sweep(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let Some(pp) = path else {
        return Ok(json!({ "skipped": "pack path unknown" }));
    };
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let rules = crate::calc::resolve_rules(pack, Some(Path::new(pp)), None).map_err(|e| json!({ "error": e }))?;
    let owned = Pack::open(Path::new(pp)).map_err(|e| json!({ "error": format!("{e:?}") }))?;
    if owned.pack_hash() != pack.pack_hash() {
        return Err(json!({ "error": "re-opened pack hash differs" }));
    }
    let opts = crate::EngineOptions { pack_path: Some(pp.to_owned()), rules_dir: rules, ..Default::default() };
    let e = crate::Engine::new(std::sync::Arc::new(owned), opts);
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let err = |e: pob2_sdk::ErrorObject| json!({ "error": e.message.to_string() });
    e.load(&text, None).map_err(err)?;
    let t0 = Instant::now();
    let w = e.call("whatif", json!({ "remove": [1433], "fulldps": false, "stats": ["Life", "Mana"] })).map_err(err)?;
    let dims = w["scorecard"]["dimensions"].as_array().map_or(0, Vec::len);
    let flag = w["red_flags"][0]["code"].clone();
    let s = e.call("search", json!({ "query": "fire", "in": "gems", "limit": 1 })).map_err(err)?;
    let np = e.call("nodepower", json!({ "stat": "Life", "ids": [752, 11672], "allocated": true, "fulldps": false })).map_err(err)?;
    let rows = np["rows"].as_array().map_or(0, Vec::len);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let d = json!({ "whatif_mana_delta": w["delta"]["Mana"], "scorecard_dimensions": dims, "red_flag": flag, "search_top": s["results"][0]["name"],
        "nodepower_rows": rows, "nodepower_evals": np["evals"], "ms": ms });
    if w["delta"]["Mana"].as_f64() == Some(-9.0) && dims == 5 && flag == "attribute_unmet" && s["results"][0]["name"] == "Fire Attunement" && rows >= 1 {
        Ok(d)
    } else {
        Err(d)
    }
}

/// moonlaif Phase 5 anchors recorded by the PoB2 oracle (saved config): Full DPS of groups
/// {4, 8}, `TotalEHP` and `PhysicalMaximumHitTaken`.
pub const MOONLAIF_PHASE5: (f64, f64, f64) = (289312.36818375153, 30655.75203249933, 13987.0);

fn v0_5_build_opts() -> pob2_calc::BuildOptions {
    pob2_calc::BuildOptions {
        perform: pob2_calc::PerformOptions {
            rules: Some(pob2_calc::RulesVersion::V0_5),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Phase 5 end-to-end: moonlaif's Full DPS over groups {4, 8} (rel 1e-9), `TotalEHP` (rel
/// 1e-9) and `PhysicalMaximumHitTaken` (exact) match the oracle, the `Life` breakdown explains
/// 1747, and the XML export re-imports to the same allocation, groups and Life.
fn phase5(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let dir = crate::calc::resolve_rules(pack, path.map(Path::new), None).map_err(|e| json!({ "error": e }))?;
    let c = crate::calc::CalcData::shared(pack, dir.as_deref()).map_err(|e| json!({ "error": e }))?;
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let (want_full, want_ehp, want_phys) = MOONLAIF_PHASE5;
    let t0 = Instant::now();
    let fopts = pob2_calc::FullDpsOptions { build: v0_5_build_opts(), selection: pob2_calc::FullDpsSelection::Groups(vec![4, 8]), threads: 2 };
    let full = c.evaluate_full_dps(pack, &doc, &fopts).map_err(|e| json!({ "error": e }))?.full_dps;
    let full_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let p2_opts = pob2_calc::Phase2Options { build: v0_5_build_opts(), ..Default::default() };
    let e = c.evaluate_phase2(pack, &doc, &p2_opts).map_err(|e| json!({ "error": e }))?;
    let o = |k: &str| e.output(k).unwrap_or(f64::NAN);
    let (ehp, phys) = (o("TotalEHP"), o("PhysicalMaximumHitTaken"));
    let b = c.evaluate_breakdown(pack, &doc, &p2_opts, "Life", None).map_err(|e| json!({ "error": e }))?;
    let life = b.value.unwrap_or(f64::NAN);
    let rebuilt = b.root.as_ref().and_then(|r| r.reconstruct());
    let xml = pob2_model::export_xml(&doc);
    let back = pob2_model::import(&xml, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let back_life = c.evaluate(pack, &back, &v0_5_build_opts()).map_err(|e| json!({ "error": e }))?.output("Life").unwrap_or(f64::NAN);
    let round_trip = back.passives.nodes.keys().eq(doc.passives.nodes.keys()) && back.groups().len() == doc.groups().len() && back_life == 1747.0;
    let d = json!({ "FullDPS_4_8": full, "TotalEHP": ehp, "PhysicalMaximumHitTaken": phys, "Life_breakdown": life, "Life_reconstructed": rebuilt,
        "xml_bytes": xml.len(), "xml_round_trip": round_trip, "full_dps_ms": full_ms,
        "expected": { "FullDPS_4_8": want_full, "TotalEHP": want_ehp, "PhysicalMaximumHitTaken": want_phys, "Life": 1747.0 } });
    if close(full, want_full) && close(ehp, want_ehp) && phys == want_phys && life == 1747.0 && round_trip {
        Ok(d)
    } else {
        Err(d)
    }
}

/// moonlaif's main-skill minions recorded by the PoB2 oracle (saved config): `(group, minion
/// type, Life, CombinedDPS, Infernal Legion IgniteDPS)`; Life exact, DPS at rel 1e-9.
pub const MOONLAIF_MINIONS: [(u32, &str, f64, f64, f64); 2] = [
    (4, "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer", 81173.0, 58965.52393253295, 207688.32),
    (8, "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe", 38144.0, 22826.430764461387, 152753.664),
];

/// rel 1e-9 (abs 1e-9 near zero), the CAP-12 float tolerance.
fn close(got: f64, want: f64) -> bool {
    got == want || (got - want).abs() <= 1e-9 * want.abs().max(1.0)
}

/// Phase 4 end-to-end: moonlaif's spectre groups 4 (PlagueBringer) and 8 (BogCorpse) evaluate
/// through the minion actor, its skills, offence and the Infernal Legion derived actor to the
/// oracle's minion Life (exact), CombinedDPS and IL IgniteDPS ([`MOONLAIF_MINIONS`]), with the
/// IL ignite never part of the minion's CombinedDPS.
fn phase4(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let dir = crate::calc::resolve_rules(pack, path.map(Path::new), None).map_err(|e| json!({ "error": e }))?;
    let c = crate::calc::CalcData::shared(pack, dir.as_deref()).map_err(|e| json!({ "error": e }))?;
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let mut d = serde_json::Map::new();
    let mut ok = true;
    for (group, ty, life, dps, il) in MOONLAIF_MINIONS {
        let opts = pob2_calc::Phase2Options { build: v0_5_build_opts(), main_socket_group: Some(group), main_active_skill: None };
        let t0 = Instant::now();
        let e = c.evaluate_phase2(pack, &doc, &opts).map_err(|e| json!({ "error": e }))?;
        let eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let m = e.minion.as_ref();
        let get = |k: &str| m.and_then(|m| m.get(k)).unwrap_or(f64::NAN);
        let got_ty = m.map(|m| m.actor.template.id.clone());
        let got_il = m.and_then(|m| m.derived.iter().find(|a| a.skill_id == "InfernalLegion")).and_then(|a| a.outputs.get("IgniteDPS")).unwrap_or(f64::NAN);
        let (got_life, got_dps) = (get("Life"), get("CombinedDPS"));
        ok &= got_ty.as_deref() == Some(ty) && got_life == life && close(got_dps, dps) && close(got_il, il);
        d.insert(group.to_string(), json!({ "MinionType": got_ty, "Life": got_life, "CombinedDPS": got_dps, "IL_IgniteDPS": got_il,
            "expected": { "MinionType": ty, "Life": life, "CombinedDPS": dps, "IL_IgniteDPS": il }, "eval_ms": eval_ms }));
    }
    if ok {
        Ok(Value::Object(d))
    } else {
        Err(Value::Object(d))
    }
}

/// moonlaif's Spirit reservation recorded by the PoB2 oracle (saved config): `(group, reserved
/// Spirit)` of every reserving socket group, in skill-list order.
pub const MOONLAIF_SPIRIT_GROUPS: [(usize, f64); 6] = [(3, 12.0), (4, 54.0), (7, 26.0), (8, 35.0), (9, 74.0), (10, 18.0)];

/// Phase 3 end-to-end: moonlaif (saved config, Frost Bomb main group 5) reserves the oracle's
/// Spirit — 219 of 451, 232 unreserved — split over its minion, spectre and Blasphemy groups
/// exactly as [`MOONLAIF_SPIRIT_GROUPS`], with no `skill.over_reserved` diagnostic.
fn phase3(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let dir = crate::calc::resolve_rules(pack, path.map(Path::new), None).map_err(|e| json!({ "error": e }))?;
    let c = crate::calc::CalcData::shared(pack, dir.as_deref()).map_err(|e| json!({ "error": e }))?;
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let opts = pob2_calc::Phase2Options { build: v0_5_build_opts(), main_socket_group: Some(5), main_active_skill: None };
    let t0 = Instant::now();
    let e = c.evaluate_phase2(pack, &doc, &opts).map_err(|e| json!({ "error": e }))?;
    let eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let o = |k: &str| e.output(k).unwrap_or(f64::NAN);
    let groups: Vec<(usize, f64)> = pob2_calc::reservation::group_breakdown(&e.reservations, "Spirit").iter().map(|g| (g.group, g.flat)).collect();
    let over_reserved = e.diagnostics.iter().filter(|d| d.code == "skill.over_reserved").count();
    let pools = (o("Spirit"), o("SpiritReserved"), o("SpiritUnreserved"));
    let by_group: serde_json::Map<String, Value> = groups.iter().map(|(g, v)| (g.to_string(), json!(v))).collect();
    let d = json!({ "Spirit": pools.0, "SpiritReserved": pools.1, "SpiritUnreserved": pools.2, "groups": by_group,
        "expected_groups": MOONLAIF_SPIRIT_GROUPS.iter().map(|(g, v)| (g.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
        "over_reserved_diagnostics": over_reserved, "eval_ms": eval_ms });
    if pools == (451.0, 219.0, 232.0) && groups == MOONLAIF_SPIRIT_GROUPS && over_reserved == 0 {
        Ok(d)
    } else {
        Err(d)
    }
}

/// Frost Bomb CombinedDPS of moonlaif group 5 recorded by the PoB2 oracle (saved config, `uber`
/// preset): the bit-exact determinism probe of the Phase 2 offence pipeline.
pub const FROST_BOMB_DPS: [(&str, f64); 2] = [("saved", 575.6031666666668), ("uber", 172.68095000000002)];

/// Phase 2 end-to-end: the skill catalog decodes and moonlaif's Frost Bomb (group 5) evaluates
/// through skills, offence and ailments to the oracle's CombinedDPS, bit for bit, under the saved
/// config and the `uber` preset.
fn phase2(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let dir = crate::calc::resolve_rules(pack, path.map(Path::new), None).map_err(|e| json!({ "error": e }))?;
    let c = crate::calc::CalcData::shared(pack, dir.as_deref()).map_err(|e| json!({ "error": e }))?;
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let mut d = serde_json::Map::new();
    let mut ok = true;
    for (preset, want) in FROST_BOMB_DPS {
        let overrides = if preset == "saved" { Default::default() } else { pob2_calc::ConfigOverrides::preset(preset).map_err(|e| json!({ "error": e }))? };
        let opts = pob2_calc::Phase2Options { build: pob2_calc::BuildOptions { overrides, ..v0_5_build_opts() }, main_socket_group: Some(5), main_active_skill: None };
        let t0 = Instant::now();
        let e = c.evaluate_phase2(pack, &doc, &opts).map_err(|e| json!({ "error": e }))?;
        let got = e.output("CombinedDPS").unwrap_or(f64::NAN);
        let skill = e.main_skill.as_ref().map(|m| m.effect_id.clone());
        ok &= got == want && skill.as_deref() == Some("FrostBombPlayer");
        d.insert(preset.to_owned(), json!({ "CombinedDPS": got, "expected": want, "main_skill": skill, "eval_ms": t0.elapsed().as_secs_f64() * 1000.0 }));
    }
    if ok {
        Ok(Value::Object(d))
    } else {
        Err(Value::Object(d))
    }
}

/// Phase 1 end-to-end: the rule files beside the pack load, and moonlaif evaluates through the
/// real tree, equipment and pipeline to the oracle's pools. Timings are reported in the detail.
fn phase1(pack: &Pack, path: Option<&str>) -> Result<Value, Value> {
    let dir = crate::calc::resolve_rules(pack, path.map(Path::new), None).map_err(|e| json!({ "error": e }))?;
    let t0 = Instant::now();
    let c = crate::calc::CalcData::shared(pack, dir.as_deref()).map_err(|e| json!({ "error": e }))?;
    let rules_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let Some(p) = find_moonlaif() else {
        return Ok(json!({ "rules_dir": c.rules_source(), "rules_ms": rules_ms, "skipped": "fixtures/moonlaif.char.json not found (set POB2_FIXTURES)" }));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| json!({ "error": e.to_string() }))?;
    let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?;
    let t1 = Instant::now();
    c.tree(pack, &doc.tree_version).map_err(|e| json!({ "error": e }))?;
    let tree_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let t2 = Instant::now();
    let e = c.evaluate(pack, &doc, &v0_5_build_opts()).map_err(|e| json!({ "error": e }))?;
    let eval_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let o = |k: &str| e.output(k).unwrap_or(f64::NAN);
    let d = json!({ "rules_dir": c.rules_source(), "rules_ms": rules_ms, "tree_ms": tree_ms, "eval_ms": eval_ms,
        "Life": o("Life"), "EnergyShield": o("EnergyShield"), "Spirit": o("Spirit"), "Mana": o("Mana"), "Str": o("Str"), "Dex": o("Dex"), "Int": o("Int") });
    if (o("Life"), o("EnergyShield"), o("Spirit"), o("Mana")) == (1747.0, 10404.0, 451.0, 912.0) {
        Ok(d)
    } else {
        Err(d)
    }
}

/// A child `pob2 serve` with line readers on stdout and stderr.
struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    out: Receiver<String>,
    err: Receiver<String>,
}

impl Proc {
    fn spawn(args: &[String]) -> Result<Proc, Value> {
        let exe = std::env::current_exe().map_err(|e| json!({ "error": format!("current_exe: {e}") }))?;
        let mut child = Command::new(exe)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| json!({ "error": format!("spawn: {e}") }))?;
        let lines = |r: Box<dyn std::io::Read + Send>| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for l in BufReader::new(r).lines() {
                    let Ok(l) = l else { return };
                    if tx.send(l).is_err() {
                        return;
                    }
                }
            });
            rx
        };
        let out = lines(Box::new(child.stdout.take().expect("piped stdout")));
        let err = lines(Box::new(child.stderr.take().expect("piped stderr")));
        let stdin = child.stdin.take();
        Ok(Proc { child, stdin, out, err })
    }

    fn json_line(rx: &Receiver<String>, what: &str) -> Result<Value, Value> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let l = rx.recv_timeout(left).map_err(|_| json!({ "error": format!("timed out waiting for {what}") }))?;
            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                return Ok(v);
            }
        }
    }

    fn send(&mut self, v: &Value) -> Result<(), Value> {
        let w = self.stdin.as_mut().ok_or_else(|| json!({ "error": "stdin closed" }))?;
        writeln!(w, "{v}").and_then(|_| w.flush()).map_err(|e| json!({ "error": format!("write: {e}") }))
    }

    fn wait(&mut self, timeout: Duration) -> Result<ExitStatus, Value> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(s) = self.child.try_wait().map_err(|e| json!({ "error": e.to_string() }))? {
                return Ok(s);
            }
            if Instant::now() > deadline {
                return Err(json!({ "error": "child did not exit" }));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn expect(cond: bool, what: &str, got: &Value) -> Result<(), Value> {
    if cond {
        Ok(())
    } else {
        Err(json!({ "failed": what, "got": got }))
    }
}

fn pack_args(pack_path: &Path) -> Vec<String> {
    vec!["--pack".into(), pack_path.display().to_string()]
}

fn stdio_round_trip(pack_path: &Path) -> Result<Value, Value> {
    let mut args = vec!["serve".to_owned(), "--stdio".into()];
    args.extend(pack_args(pack_path));
    let mut p = Proc::spawn(&args)?;
    let ready = Proc::json_line(&p.out, "ready record")?;
    expect(ready["id"] == 0 && ready["result"]["ready"] == true, "ready record", &ready)?;
    let code = pob2_model::export_code(&pob2_model::import(MICRO_XML, None, &Default::default()).map_err(|e| json!({ "error": e.to_string() }))?);
    let calls = [
        json!({ "id": 1, "method": "load", "params": { "xml": MICRO_XML, "name": "micro-xml" } }),
        json!({ "id": 2, "method": "load", "params": { "code": code, "name": "micro-code" } }),
        json!({ "id": 3, "method": "ping" }),
        json!({ "id": 4, "method": "builds" }),
        json!({ "id": 5, "method": "info" }),
        json!({ "id": 6, "method": "shutdown" }),
    ];
    let mut replies = Vec::new();
    for c in &calls {
        p.send(c)?;
        let r = Proc::json_line(&p.out, c["method"].as_str().unwrap_or("reply"))?;
        expect(r["id"] == c["id"] && r.get("result").is_some(), c["method"].as_str().unwrap_or(""), &r)?;
        replies.push(r);
    }
    expect(replies[0]["result"]["source"] == "xml", "load xml source", &replies[0])?;
    expect(replies[1]["result"]["source"] == "code", "load code source", &replies[1])?;
    expect(replies[2]["result"]["pong"] == true, "ping", &replies[2])?;
    expect(replies[3]["result"]["builds"].as_array().map(Vec::len) == Some(2), "two builds", &replies[3])?;
    expect(replies[4]["result"]["build_id"] == "b2", "info answers the newest build", &replies[4])?;
    expect(replies[5]["result"]["bye"] == true, "shutdown", &replies[5])?;
    let status = p.wait(TIMEOUT)?;
    expect(status.success(), "exit 0 after shutdown", &json!(status.code()))?;
    Ok(json!({ "ready": ready["result"], "xml": "ok", "code": "ok", "exit": status.code() }))
}

#[cfg(unix)]
fn socket_round_trip(pack_path: &Path) -> Result<Value, Value> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    let mut rnd = [0u8; 6];
    let _ = getrandom::fill(&mut rnd);
    let tag: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    let path = std::env::temp_dir().join(format!("pob2-selftest-{}-{tag}.sock", std::process::id()));
    let mut args = vec!["serve".to_owned(), "--socket".into(), path.display().to_string()];
    args.extend(pack_args(pack_path));
    let mut p = Proc::spawn(&args)?;
    let ready = Proc::json_line(&p.err, "socket ready record")?;
    expect(ready["ready"] == true && ready["transport"] == "unix-socket", "ready record on stderr", &ready)?;
    let mode = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o777).map_err(|e| json!({ "error": e.to_string() }))?;
    expect(mode == 0o600, "socket mode 0600", &json!(format!("{mode:o}")))?;
    let s = UnixStream::connect(&path).map_err(|e| json!({ "error": format!("connect: {e}") }))?;
    s.set_read_timeout(Some(TIMEOUT)).ok();
    let mut w = s.try_clone().map_err(|e| json!({ "error": e.to_string() }))?;
    let mut r = BufReader::new(s);
    let mut call = |v: Value| -> Result<Value, Value> {
        writeln!(w, "{v}").and_then(|_| w.flush()).map_err(|e| json!({ "error": e.to_string() }))?;
        let mut l = String::new();
        r.read_line(&mut l).map_err(|e| json!({ "error": e.to_string() }))?;
        serde_json::from_str(&l).map_err(|e| json!({ "error": e.to_string(), "line": l }))
    };
    let ping = call(json!({ "id": 1, "method": "ping" }))?;
    expect(ping["result"]["pong"] == true, "ping", &ping)?;
    let load = call(json!({ "id": 2, "method": "load", "params": { "xml": MICRO_XML } }))?;
    expect(load["result"]["class"] == "Witch", "load", &load)?;
    let bye = call(json!({ "id": 3, "method": "shutdown" }))?;
    expect(bye["result"]["bye"] == true, "shutdown", &bye)?;
    let status = p.wait(TIMEOUT)?;
    expect(status.success(), "exit 0", &json!(status.code()))?;
    expect(!path.exists(), "endpoint removed on shutdown", &json!(path.display().to_string()))?;
    Ok(json!({ "endpoint": path.display().to_string(), "mode": "0600", "removed": true }))
}

#[cfg(not(unix))]
fn socket_round_trip(_pack_path: &Path) -> Result<Value, Value> {
    Ok(json!({ "skipped": "named pipes are not implemented in this build (platform.feature_unavailable)" }))
}

fn http_round_trip(pack_path: &Path) -> Result<Value, Value> {
    let mut args = vec!["serve".to_owned(), "--http".into(), "127.0.0.1:0".into()];
    args.extend(pack_args(pack_path));
    let mut p = Proc::spawn(&args)?;
    let ready = Proc::json_line(&p.err, "http ready record")?;
    expect(ready["ready"] == true && ready["transport"] == "loopback-http", "ready record on stderr", &ready)?;
    let addr: std::net::SocketAddr =
        ready["endpoint"].as_str().and_then(|s| s.parse().ok()).ok_or_else(|| json!({ "failed": "endpoint", "got": ready }))?;
    let token = ready["token"].as_str().ok_or_else(|| json!({ "failed": "token", "got": ready }))?.to_owned();
    let io = |e: std::io::Error| json!({ "error": e.to_string() });
    let ping = json!({ "id": 1, "method": "ping" });
    let no_tok = client::post_rpc(addr, None, &ping).map_err(io)?;
    expect(no_tok.status == 401, "no token ⇒ 401", &json!(no_tok.status))?;
    let bad_tok = client::post_rpc(addr, Some("0000"), &ping).map_err(io)?;
    expect(bad_tok.status == 401, "wrong token ⇒ 401", &json!(bad_tok.status))?;
    let auth = format!("Bearer {token}");
    let body = ping.to_string();
    let origin = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Origin", "http://evil.example")], body.as_bytes()).map_err(io)?;
    expect(origin.status == 403, "foreign Origin ⇒ 403", &json!(origin.status))?;
    let host = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Host", "attacker.example")], body.as_bytes()).map_err(io)?;
    expect(host.status == 403, "foreign Host ⇒ 403", &json!(host.status))?;
    let caps = client::post_rpc(addr, Some(&token), &json!({ "id": 2, "method": "capabilities" })).map_err(io)?;
    let cv = caps.json().map_err(io)?;
    expect(caps.status == 200 && cv["result"]["protocol"] == "pob2-rpc/1" && cv["result"]["transport"] == "loopback-http", "capabilities", &cv)?;
    let ws_bad = client::ws_connect(addr, "/ws?token=nope", &[]).map_err(io)?;
    expect(matches!(ws_bad, Err(401)), "ws wrong token ⇒ 401", &json!(ws_bad.as_ref().err()))?;
    let mut ws = client::ws_connect(addr, &format!("/ws?token={token}"), &[]).map_err(io)?.map_err(|s| json!({ "failed": "ws upgrade", "status": s }))?;
    let pong = ws.call(&json!({ "id": 3, "method": "ping" })).map_err(io)?;
    expect(pong["result"]["pong"] == true, "ws ping", &pong)?;
    let load = ws.call(&json!({ "id": 4, "method": "load", "params": { "xml": MICRO_XML } })).map_err(io)?;
    expect(load["result"]["class"] == "Witch", "ws load", &load)?;
    let _ = ws.close();
    let bye = client::post_rpc(addr, Some(&token), &json!({ "id": 5, "method": "shutdown" })).map_err(io)?;
    expect(bye.json().map_err(io)?["result"]["bye"] == true, "shutdown", &json!(bye.text()))?;
    let status = p.wait(TIMEOUT)?;
    expect(status.success(), "exit 0", &json!(status.code()))?;
    Ok(json!({ "endpoint": addr.to_string(), "rejections": { "no_token": 401, "wrong_token": 401, "origin": 403, "host": 403, "ws_token": 401 },
        "http": "ok", "ws": "ok" }))
}

fn non_loopback_refused(pack_path: &Path) -> Result<Value, Value> {
    let mut args = vec!["serve".to_owned(), "--http".into(), "0.0.0.0:0".into()];
    args.extend(pack_args(pack_path));
    let mut p = Proc::spawn(&args)?;
    let status = p.wait(TIMEOUT)?;
    expect(status.code() == Some(2), "exit 2 (cli.non_loopback_bind)", &json!(status.code()))?;
    Ok(json!({ "addr": "0.0.0.0:0", "exit": 2 }))
}

/// Every check: in-process plus the transport round trips (CLI `--selftest`).
pub fn full_checks(pack: &Pack, pack_path: &Path, step: &str) -> Vec<SelftestCheck> {
    let mut out = in_process_checks(pack, Some(&pack_path.display().to_string()), Some(step));
    out.push(check("stdio round trip (ready record, xml + code loads, ping, shutdown)", stdio_round_trip(pack_path)));
    out.push(check("unix socket round trip (0600, ping, load, shutdown removes endpoint)", socket_round_trip(pack_path)));
    out.push(check("loopback HTTP/WebSocket round trip with token, Origin and Host rejection", http_round_trip(pack_path)));
    out.push(check("non-loopback --http bind refused", non_loopback_refused(pack_path)));
    out
}
