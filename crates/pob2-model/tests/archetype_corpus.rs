//! Phase 7 curated PoE2 0.5 archetype corpus & structural round-trip parity tests
//! (CAP-02 §5 / §6.2 / §7 / §11.2 / §11.4, CAP-12 §6.1 / §9).

mod common;

use common::*;
use pob2_model::*;
use serde_json::Value;
use std::collections::BTreeSet;

/// Parsed entry from `fixtures/archetypes/corpus.json`.
struct ArchetypeEntry {
    id: String,
    path: String,
    class: String,
    ascendancy: String,
    level: u32,
    allocated_nodes: usize,
    socket_groups: usize,
    tree_version: String,
}

/// Load `fixtures/archetypes/corpus.json` and assert its `pob2-corpus/1` structure.
// @spec CAP-12#6.1, CAP-02#11.2
fn load_archetype_manifest() -> Vec<ArchetypeEntry> {
    let manifest: Value = json("archetypes/corpus.json");
    assert_eq!(manifest["schema"].as_str(), Some("pob2-corpus/1"));
    let entries = manifest["entries"].as_array().expect("entries array");
    assert!(entries.len() >= 6 && entries.len() <= 10, "expected 6-10 archetypes, got {}", entries.len());
    let mut ids = BTreeSet::new();
    entries
        .iter()
        .map(|e| {
            let id = e["id"].as_str().expect("entry id").to_owned();
            assert!(ids.insert(id.clone()), "duplicate archetype id {id}");
            assert_eq!(e["format"].as_str(), Some("pob_xml"), "{id}: format");
            assert_eq!(e["tree_version"].as_str(), Some("0_5"), "{id}: tree_version");
            assert_eq!(e["gating_phase"].as_u64(), Some(7), "{id}: gating_phase");
            let tags = e["archetype_tags"].as_array().expect("archetype_tags");
            assert!(!tags.is_empty(), "{id}: empty archetype_tags");
            let ex = &e["expected"];
            ArchetypeEntry {
                id,
                path: e["input"]["path"].as_str().expect("input.path").to_owned(),
                class: ex["class"].as_str().expect("expected.class").to_owned(),
                ascendancy: ex["ascendancy"].as_str().expect("expected.ascendancy").to_owned(),
                level: ex["level"].as_u64().expect("expected.level") as u32,
                allocated_nodes: ex["allocated_nodes"].as_u64().expect("expected.allocated_nodes") as usize,
                socket_groups: ex["socket_groups"].as_u64().expect("expected.socket_groups") as usize,
                tree_version: ex["tree_version"].as_str().expect("expected.tree_version").to_owned(),
            }
        })
        .collect()
}

/// Read an archetype XML by its repository-relative `fixtures/...` path.
// @spec CAP-12#6.1
fn read_archetype_xml(repo_rel: &str) -> String {
    let p = repo_root().join(repo_rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

/// Assert a BuildDoc has zero import errors, zero unresolved pack entities and zero PoE1 baggage.
// @spec CAP-02#6.2, CAP-12#9
fn assert_clean_resolution(id: &str, raw: &str, doc: &BuildDoc) {
    assert!(raw.contains("<PathOfBuilding2"), "{id}: must be PoE2 XML");
    assert!(!raw.contains("<PathOfBuilding>"), "{id}: PoE1 baggage forbidden");
    assert_eq!(doc.tree_version, "0_5", "{id}: must target tree 0_5");
    assert_eq!(doc.error_count(), 0, "{id}: import errors: {:#?}", doc.diagnostics);
    for (item_id, item) in &doc.items {
        assert_eq!(item.base_res, Res::Resolved, "{id}: item {item_id} ({}) base unresolved", item.base_name);
        for rune in &item.runes {
            assert_eq!(rune.res, Res::Resolved, "{id}: item {item_id} rune {:?} unresolved", rune.name);
        }
        for anoint in &item.anoints {
            assert_eq!(anoint.res, Res::Resolved, "{id}: item {item_id} anoint {:?} unresolved", anoint.name);
        }
    }
    for (gi, g) in doc.groups().iter().enumerate() {
        for gem in &g.gems {
            assert_eq!(gem.res, Res::Resolved, "{id}: group {} gem {:?} unresolved", gi + 1, gem.name_spec);
        }
    }
    for (&nid, node) in &doc.passives.nodes {
        assert_eq!(node.res, Res::Resolved, "{id}: allocated passive node {nid} unresolved");
    }
}

#[test]
// @spec CAP-02#6.2, CAP-12#6.1, CAP-12#9
fn archetype_corpus_imports_cleanly_with_zero_errors_and_matches_manifest() {
    let entries = load_archetype_manifest();
    assert_eq!(entries.len(), 8);
    let opts = ImportOptions::default();
    for e in &entries {
        let raw = read_archetype_xml(&e.path);
        assert_eq!(sniff(&raw).unwrap(), SourceFormat::Xml, "{}: sniff", e.id);
        let doc = import(&raw, Some(pack()), &opts).unwrap_or_else(|err| panic!("{}: import failed: {err}", e.id));
        assert_clean_resolution(&e.id, &raw, &doc);
        assert_eq!(doc.character.class, e.class, "{}: class", e.id);
        assert_eq!(doc.character.ascendancy.as_deref(), Some(e.ascendancy.as_str()), "{}: ascendancy", e.id);
        assert_eq!(doc.character.level, e.level, "{}: level", e.id);
        assert_eq!(doc.tree_version, e.tree_version, "{}: tree_version", e.id);
        assert_eq!(doc.groups().len(), e.socket_groups, "{}: socket_groups", e.id);
        // Manifest records allocatedNodes excluding class/ascendancy start nodes (same as `pob2 info`),
        // so doc.passives.nodes.len() is >= allocated_nodes (never fewer).
        assert!(
            doc.passives.nodes.len() >= e.allocated_nodes,
            "{}: passives {} < expected {}",
            e.id,
            doc.passives.nodes.len(),
            e.allocated_nodes
        );
    }
}

#[test]
// @spec CAP-02#5, CAP-02#6.2, CAP-02#7, CAP-02#11.2, CAP-02#11.4
fn archetype_corpus_xml_and_share_code_structural_round_trip() {
    let entries = load_archetype_manifest();
    let opts = ImportOptions::default();

    for e in &entries {
        let raw = read_archetype_xml(&e.path);
        let d0 = import(&raw, Some(pack()), &opts).unwrap();

        // XML export -> re-import -> fixed-point export.
        let xml1 = export_xml(&d0);
        let d_xml = import(&xml1, Some(pack()), &opts).unwrap();
        let xml2 = export_xml(&d_xml);
        let d_xml2 = import(&xml2, Some(pack()), &opts).unwrap();
        assert_eq!(d_xml, d_xml2, "{}: import(xml) fixed point", e.id);
        assert_eq!(xml1, xml2, "{}: export_xml fixed point", e.id);
        assert_eq!(d_xml.error_count(), 0, "{}: xml re-import diagnostics", e.id);
        assert_eq!(d_xml.passives, d0.passives, "{}: xml passives preserved", e.id);
        assert_eq!(d_xml.items, d0.items, "{}: xml items preserved", e.id);
        assert_eq!(group_gem_names(&d_xml), group_gem_names(&d0), "{}: xml gems preserved", e.id);
        assert_eq!(d_xml.spectres, d0.spectres, "{}: xml spectres preserved", e.id);

        // Share-code export -> decode byte-for-byte == xml -> re-import == xml import.
        let share = export_code(&d0);
        assert_eq!(sniff(&share).unwrap(), SourceFormat::Code, "{}: sniff share code", e.id);
        assert_eq!(code::decode(&share).unwrap(), xml1, "{}: decode(export_code) == export_xml", e.id);
        let mut d_code = import(&share, Some(pack()), &opts).unwrap();
        assert_eq!(d_code.source, SourceFormat::Code, "{}: share code source tag", e.id);
        d_code.source = SourceFormat::Xml;
        assert_eq!(d_code, d_xml, "{}: share code BuildDoc == xml BuildDoc", e.id);
    }

    // Moonlaif anchor build: XML and share-code exports match identically.
    let m0 = import(&moonlaif_json(), Some(pack()), &opts).unwrap();
    let m_xml = export_xml(&m0);
    let m_code = export_code(&m0);
    assert_eq!(sniff(&m_code).unwrap(), SourceFormat::Code);
    assert_eq!(code::decode(&m_code).unwrap(), m_xml);
    let d_m_xml = import(&m_xml, Some(pack()), &opts).unwrap();
    let mut d_m_code = import(&m_code, Some(pack()), &opts).unwrap();
    assert_eq!(d_m_code.source, SourceFormat::Code);
    d_m_code.source = SourceFormat::Xml;
    assert_eq!(d_m_code, d_m_xml);
}
