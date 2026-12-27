//! CAP-02 §11.1 acceptance: moonlaif GGG character JSON imported against the real Data Pack
//! equals the oracle's loaded build (fixtures/snapshots/moonlaif.phase0.oracle.json).

mod common;

use common::*;
use pob2_data::{Pack, Severity};
use pob2_model::*;
use std::collections::BTreeSet;

/// A support the character carries that left the game in 1.0. PoB2 drops it silently, this engine
/// keeps and reports it (`beyond_pob.renamed_gem_is_reported`).
const REMOVED_GEM: &str = "Overcharge";

fn moonlaif() -> BuildDoc {
    import(&moonlaif_json(), Some(pack()), &ImportOptions::default()).expect("moonlaif imports")
}

fn raw_character() -> serde_json::Value {
    json("moonlaif.char.json")["character"].clone()
}

/// The oracle snapshot's outputs for query `id`.
fn oracle_outputs(id: &str) -> serde_json::Value {
    let snap = json("snapshots/moonlaif.phase0.oracle.json");
    snap["queries"].as_array().unwrap().iter().find(|q| q["id"] == id).unwrap_or_else(|| panic!("no oracle query {id}"))["outputs"]
        .clone()
}

#[test]
fn identity_matches_oracle_info() {
    let doc = moonlaif();
    let info = oracle_outputs("info");
    assert_eq!(doc.source, SourceFormat::GggJson);
    assert_eq!(doc.character.class, "Witch");
    assert_eq!(doc.character.class, info["class"]);
    assert_eq!(doc.character.ascendancy.as_deref(), Some("Lich"));
    assert_eq!(doc.character.ascendancy.as_deref(), info["ascendancy"].as_str());
    assert_eq!(doc.character.level, 97);
    assert_eq!(u64::from(doc.character.level), info["level"].as_u64().unwrap());
    assert_eq!(doc.tree_version, "1_0");
    assert_eq!(doc.tree_version, info["treeVersion"]);
    assert_eq!(doc.passives.allocated_count(), 148);
    assert_eq!(doc.passives.allocated_count() as u64, info["allocatedNodes"].as_u64().unwrap());
    assert_eq!(u64::from(doc.selection.main_socket_group), info["mainSocketGroup"].as_u64().unwrap());
    assert!(doc.selection.main_group_guessed);
    assert_eq!(doc.character.ggg_class.as_deref(), Some("Witch3"));
    assert_eq!(doc.game_version.as_deref(), Some("1.0.1"));
    assert_eq!(doc.passives.ascendancy_internal_id.as_deref(), Some("Witch3"));
    // 36 attribute nodes carry a Str/Dex/Int choice (skill_overrides).
    assert_eq!(doc.passives.attribute_choices.len(), 36);
}

#[test]
fn fifteen_equipment_entries_mapped() {
    let doc = moonlaif();
    let set = doc.active_item_set().unwrap();
    let got: BTreeSet<&str> = set.slots.iter().map(|s| s.name.as_str()).collect();
    let gear = ["Weapon 1", "Weapon 2", "Helmet", "Body Armour", "Gloves", "Boots", "Amulet", "Ring 1", "Ring 2", "Belt"];
    let utility = ["Flask 1", "Flask 2", "Charm 1", "Charm 2", "Charm 3"];
    let want: BTreeSet<&str> = gear.iter().chain(utility.iter()).copied().collect();
    assert_eq!(set.slots.len(), 15, "one slot per equipment entry");
    assert_eq!(got, want);
    assert_eq!(raw_character()["equipment"].as_array().unwrap().len(), 15);
    // Flask x = 0..4 → Flask 1-2, Charm 1-3.
    for e in raw_character()["equipment"].as_array().unwrap().iter().filter(|e| e["inventoryId"] == "Flask") {
        let x = e["x"].as_i64().unwrap();
        let slot = if x > 1 { format!("Charm {}", x - 1) } else { format!("Flask {}", x + 1) };
        let item = &doc.items[&set.slot(&slot).unwrap()];
        assert_eq!(item.unique_id.as_deref(), e["id"].as_str(), "{slot}");
    }
    assert!(set.rune_slots.is_empty());
}

#[test]
fn five_jewels_on_sockets() {
    let doc = moonlaif();
    let tree = pack().tree("1_0").unwrap();
    assert_eq!(doc.passives.jewel_sockets.len(), 5);
    for j in raw_character()["jewels"].as_array().unwrap() {
        let x = j["x"].as_u64().unwrap() as usize;
        let node = tree.jewel_slots[x];
        let id = doc.passives.jewel_sockets[&node];
        let item = &doc.items[&id];
        assert_eq!(item.title.as_deref(), j["name"].as_str());
        assert_eq!(item.base_name, j["typeLine"].as_str().unwrap());
        assert_eq!(item.base_res, Res::Resolved);
        assert!(tree.nodes.iter().any(|n| n.hash == node), "jewel socket {node}");
    }
    let unallocated: Vec<u32> = doc.passives.jewel_sockets.keys().copied().filter(|n| !doc.passives.nodes.contains_key(n)).collect();
    assert_eq!(unallocated, [7960, 21984, 26196, 61419], "the character was saved on an older tree");
    // 15 equipped + 5 jewels; jewels are not item-set slots.
    assert_eq!(doc.items.len(), 20);
}

#[test]
fn ten_socket_groups_match_the_oracle() {
    let doc = moonlaif();
    let groups = group_gem_names(&doc);
    assert_eq!(groups.len(), 10);

    // Oracle `groups`: all ten groups, slot, main flag.
    let oracle = oracle_outputs("groups");
    let og = oracle.as_array().unwrap();
    assert_eq!(og.len(), 10);
    for (n, o) in og.iter().enumerate() {
        assert_eq!(o["index"].as_u64().unwrap() as usize, n + 1);
        let mut want: Vec<&str> = o["gems"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        if n == 6 {
            want.insert(2, REMOVED_GEM);
        }
        assert_eq!(groups[n], want, "oracle group {}", n + 1);
        let g = &doc.groups()[n];
        assert_eq!(g.slot.as_deref().unwrap_or(""), o["slot"].as_str().unwrap(), "group {} slot", n + 1);
        assert_eq!(g.enabled, o["enabled"].as_bool().unwrap());
        assert_eq!(o["main"].as_bool().unwrap(), doc.selection.main_socket_group as usize == n + 1);
    }
    assert_eq!(doc.groups()[0].origin, GroupOrigin::Item { slot: "Weapon 1".into() });

    // Spectres chosen by name + reservation (HANDOFF importer facts).
    let minion = |g: usize| doc.groups()[g].gems[0].skill_minion.clone();
    assert_eq!(minion(3).as_deref(), Some("Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer"));
    assert_eq!(minion(7).as_deref(), Some("Metadata/Monsters/BogBodies/BogCorpseOneHandAxe"));
    assert_eq!(doc.spectres, ["Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer", "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe"]);
}

#[test]
fn amulet_anoint_allocates_warlord_leader() {
    let doc = moonlaif();
    let amulet = &doc.items[&doc.active_item_set().unwrap().slot("Amulet").unwrap()];
    assert_eq!(amulet.anoints.len(), 1);
    let a = &amulet.anoints[0];
    assert_eq!(a.name, "Warlord Leader");
    assert_eq!(a.res, Res::Resolved);
    let node = pack().node("1_0", a.hash.unwrap()).unwrap();
    assert_eq!(pack().str(node.name), "Warlord Leader");
    assert!(amulet.lines(ModSection::Enchant).any(|m| m.text == "Allocates Warlord Leader"));
}

#[test]
fn quest_stats_imported_without_markup() {
    let doc = moonlaif();
    let q = &doc.config.quest_stats;
    assert!(q.iter().any(|s| s == "+100 to Spirit"), "{q:?}");
    assert!(q.iter().any(|s| s == "+1 Charm Slot"), "{q:?}");
    assert_eq!(q.len(), raw_character()["passives"]["quest_stats"].as_array().unwrap().len());
    assert!(q.iter().all(|s| !s.contains('[') && !s.contains(']')), "{q:?}");
}

#[test]
fn the_removed_gem_is_the_only_error() {
    let doc = moonlaif();
    let errors: Vec<_> = doc.diagnostics.iter().filter(|d| d.severity == Severity::Error).collect();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].code == "import.unknown_gem" && errors[0].message.contains(REMOVED_GEM), "{errors:#?}");
    // Nothing is modelled with a gap either: the others are the spectre whose Spirit cost
    // changed since the character was saved (picked by name) and the main-group guess.
    let codes: Vec<&str> = doc.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["import.unknown_gem", "import.unknown_spectre", "import.main_group_guessed"], "{:#?}", doc.diagnostics);
}

#[test]
fn every_reference_resolves_in_the_pack() {
    let doc = moonlaif();
    let pack = pack();
    assert_eq!(doc.character.class_res, Res::Resolved);
    assert_eq!(doc.character.ascendancy_res, Res::Resolved);
    for (hash, n) in &doc.passives.nodes {
        assert_eq!(n.res, Res::Resolved, "node {hash}");
    }
    for item in doc.items.values() {
        assert_eq!(item.base_res, Res::Resolved, "base {}", item.display_name());
        assert!(pack.base(&item.base_name).is_some(), "base {}", item.base_name);
        if item.rarity.is_unique() {
            assert_eq!(item.unique_res, Res::Resolved, "unique {}", item.display_name());
            assert!(!pack.uniques_by_name(item.title.as_deref().unwrap()).is_empty());
        }
        for r in &item.runes {
            assert_eq!(r.res, Res::Resolved, "rune {}", r.name);
        }
        for a in &item.anoints {
            assert_eq!(a.res, Res::Resolved, "anoint {}", a.name);
        }
    }
    let mut gems = 0;
    let mut supports = 0;
    for g in doc.groups() {
        for gem in &g.gems {
            gems += 1;
            supports += usize::from(gem.support);
            if gem.name_spec == REMOVED_GEM {
                assert_eq!(gem.res, Res::Unresolved);
                continue;
            }
            assert_eq!(gem.res, Res::Resolved, "gem {}", gem.name_spec);
            let found = pack.gem(gem.resolved_gem.as_deref().unwrap()).unwrap();
            assert_eq!(found.support, gem.support, "{}", gem.name_spec);
            if gem.skill_minion.is_some() {
                assert_eq!(gem.minion_res, Res::Resolved, "minion of {}", gem.name_spec);
            }
        }
    }
    assert_eq!(gems, 57); // 5+5+5+6+6+6+6+6+6+6
    assert_eq!(supports, 46); // 57 minus 11 actives (group 9 holds Blasphemy + Temporal Chains)
    for s in &doc.spectres {
        assert!(pack.spectre(s).is_some(), "spectre {s}");
    }

    // Independent of the importer: the raw JSON's references all exist in the pack.
    let ch = raw_character();
    for h in ch["passives"]["hashes"].as_array().unwrap() {
        let h = h.as_u64().unwrap() as u32;
        assert!(pack.node("1_0", h).is_some(), "raw node {h}");
    }
    let mut raw_supports = 0;
    for skill in ch["skills"].as_array().unwrap() {
        for gem in std::iter::once(skill).chain(skill["socketedItems"].as_array().into_iter().flatten()) {
            let tl = pob2_data::strip_markup(gem["typeLine"].as_str().unwrap()).into_owned();
            let support = gem["support"].as_bool().unwrap_or(false);
            raw_supports += usize::from(support);
            if tl == REMOVED_GEM {
                continue;
            }
            let found = if tl.starts_with("Spectre:") {
                pack.gem("Metadata/Items/Gems/SkillGemSummonSpectre")
            } else {
                pack.gem_for_base_name(&if support { format!("{tl} Support") } else { tl.clone() })
            };
            assert!(found.is_some(), "raw gem {tl:?} (support {support})");
        }
    }
    assert_eq!(raw_supports, supports);
    for e in ch["equipment"].as_array().unwrap() {
        for s in e["socketedItems"].as_array().into_iter().flatten() {
            if s["support"].is_boolean() {
                continue; // item-granted skill gem (sceptre), checked above via skills[0]
            }
            let name = s["typeLine"].as_str().unwrap();
            assert!(!pack.runes_by_name(name).is_empty(), "raw rune {name}");
        }
    }
}

#[test]
fn import_is_deterministic() {
    let a = serde_json::to_string(&moonlaif()).unwrap();
    let b = serde_json::to_string(&moonlaif()).unwrap();
    assert_eq!(a, b);
}

#[test]
fn ggg_json_needs_a_pack_and_the_poe2_realm() {
    let text = moonlaif_json();
    assert_eq!(import(&text, None, &ImportOptions::default()).unwrap_err().code, "import.pack_required");
    let poe1 = text.replacen("\"realm\":\"poe2\"", "\"realm\":\"pc\"", 1);
    assert_ne!(poe1, text, "fixture realm field located");
    assert_eq!(import(&poe1, Some(pack()), &ImportOptions::default()).unwrap_err().code, "import.wrong_realm");
    // The bare character object (no `{"character": ...}` wrapper) imports identically.
    let bare = serde_json::to_string(&raw_character()).unwrap();
    assert_eq!(import(&bare, Some(pack()), &ImportOptions::default()).unwrap(), moonlaif());
}

#[test]
fn ignore_weapon_swap_flag_is_harmless_without_swap_items() {
    let opts = ImportOptions { ignore_weapon_swap: true, ..ImportOptions::default() };
    let doc = import(&moonlaif_json(), Some(pack()), &opts).unwrap();
    assert_eq!(doc, moonlaif());
}

/// Fastest of `n` runs of `f`, in milliseconds (filters scheduler noise from parallel tests).
fn best_ms<T>(n: usize, mut f: impl FnMut() -> T) -> f64 {
    (0..n)
        .map(|_| {
            let t = std::time::Instant::now();
            std::hint::black_box(f());
            t.elapsed().as_secs_f64() * 1e3
        })
        .fold(f64::INFINITY, f64::min)
}

/// `true` when latency budgets are enforced: `POB2_PERF=1`. Wall-clock limits depend on what else the
/// machine is doing, so by default the timing tests only measure and print.
fn enforce_budgets() -> bool {
    std::env::var_os("POB2_PERF").is_some_and(|v| v == "1")
}

#[test]
fn pack_open_and_moonlaif_import_meet_latency_budgets() {
    // Budgets: pack open < 100 ms, moonlaif import < 50 ms (gated on the N150 in release by the
    // `latency` example). Unoptimised test builds get a 20x allowance so the check still catches
    // order-of-magnitude regressions without flaking.
    let slack = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    let path = repo_root().join("packs/poe2-1_0.pack");
    let open_ms = best_ms(3, || Pack::open(&path).expect("pack opens"));
    let text = moonlaif_json();
    let opts = ImportOptions::default();
    assert_eq!(import(&text, Some(pack()), &opts).unwrap().passives.nodes.len(), 148);
    let import_ms = best_ms(5, || import(&text, Some(pack()), &opts).unwrap());
    eprintln!("pack_open_ms {open_ms:.2} moonlaif_import_ms {import_ms:.2} (slack {slack}x)");
    if !enforce_budgets() {
        return;
    }
    assert!(open_ms < 100.0 * slack, "pack open {open_ms:.2} ms exceeds {} ms", 100.0 * slack);
    assert!(import_ms < 50.0 * slack, "moonlaif import {import_ms:.2} ms exceeds {} ms", 50.0 * slack);
}

#[test]
fn builtin_thorns_player_skill_imports_without_unknown_gem() {
    let xml = r#"<PathOfBuilding2>
        <Build level="50" className="Warrior" ascendClassName="None" mainSocketGroup="1"/>
        <Tree activeSpec="1"><Spec treeVersion="1_0" nodes="1"/></Tree>
        <Items activeItemSet="1"><ItemSet id="1"/></Items>
        <Skills activeSkillSet="1">
            <SkillSet id="1">
                <Skill enabled="true" includeInFullDPS="nil" label="Thorns" mainActiveSkill="1" set1="true" set2="true" source="Thorns">
                    <Gem enabled="true" level="1" nameSpec="" quality="0" skillId="ThornsPlayer"/>
                </Skill>
            </SkillSet>
        </Skills>
    </PathOfBuilding2>"#;
    let doc = import(xml, Some(pack()), &ImportOptions::default()).expect("xml imports");
    let unknown: Vec<_> = doc.diagnostics.iter().filter(|d| d.code == "import.unknown_gem").collect();
    assert!(unknown.is_empty(), "ThornsPlayer should not emit import.unknown_gem: {unknown:?}");
    let gem = &doc.groups()[0].gems[0];
    assert_eq!(gem.res, Res::Resolved);
    assert!(gem.enabled, "ThornsPlayer should remain enabled");
    assert_eq!(gem.skill_id.as_deref(), Some("ThornsPlayer"));
}
