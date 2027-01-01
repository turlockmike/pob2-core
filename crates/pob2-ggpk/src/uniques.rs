//! Standalone versioned unique item roll catalog (`schema: "pob2-uniques/1"`, CAP-01 Phase 8).
//!
//! GGG's live client `.datc64` tables (`UniqueStashLayout` -> `Words`) provide canonical unique
//! item names, while unique explicit roll ranges are server-side. `UniqueCatalog` pairs live
//! `.datc64` unique names with explicit roll ranges, variants, implicit counts, and metadata in
//! a self-contained versioned JSON file (`crates/pob2-ggpk/schemas/uniques-1.0.1.json`) owned by
//! `pob2-core` with zero PoB2 runtime dependency.

use crate::build_pack::UniqueOverlayEntry;
use crate::csd::CsdDatabase;
use crate::datc64::Dat64Table;
use pob2_data::Pack;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// One `Mods.datc64` row whose rollable stat interval `lo < hi` binds to an identity-selecting
/// stat in `stat_descriptions.csd` — meaning a Divine Orb rerolls WHICH modifier/effect the item
/// grants, not merely a scalar numeric roll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DivineIdentityRerollMod {
    pub mod_id: String,
    pub domain: i32,
    pub generation_type: i32,
    pub stat_id: String,
    pub stat_kind: String,
    pub min: i64,
    pub max: i64,
    pub rendered_lines: Vec<String>,
}

/// Scan `Mods.datc64` + `Stats.datc64` against `stat_descriptions.csd` to find EVERY modifier
/// whose rollable interval (`lo < hi`) varies an identity-selecting stat (enum/index/hash handler
/// or discrete multi-label `.csd` dispatch).
///
/// Purely data-driven from client `.datc64` + `.csd`: zero hardcoded unique names.
pub fn detect_divine_rerollable_identity_mods(
    mods_tbl: &Dat64Table,
    stats_tbl: &Dat64Table,
    csd: &CsdDatabase,
) -> Vec<DivineIdentityRerollMod> {
    let id_stats = csd.identity_selecting_stats();
    let mut out = Vec::new();
    for r in 0..mods_tbl.row_count {
        let mid = mods_tbl.get_str(r, "Id");
        let dom = mods_tbl.get_i32(r, "Domain");
        let gen = mods_tbl.get_i32(r, "GenerationType");
        let mut all_pairs: Vec<(String, i64, i64)> = Vec::new();
        let mut hits: Vec<(String, String, i64, i64)> = Vec::new();
        for n in 1..=6 {
            let scol = format!("Stat{n}");
            let vcol = format!("Stat{n}Value");
            if let Some(sr) = mods_tbl.get_key(r, &scol).filter(|&k| k < stats_tbl.row_count) {
                let sid = stats_tbl.get_str(sr, "Id");
                let (lo, hi) = mods_tbl.get_interval(r, &vcol);
                let (lo64, hi64) = (i64::from(lo), i64::from(hi));
                all_pairs.push((sid.clone(), lo64, hi64));
                if lo64 < hi64 {
                    if let Some(kind) = id_stats.get(&sid) {
                        hits.push((sid, kind.clone(), lo64, hi64));
                    }
                }
            }
        }
        if hits.is_empty() {
            continue;
        }
        let rendered = csd.describe_mod_stats(&all_pairs);
        for (sid, kind, lo, hi) in hits {
            out.push(DivineIdentityRerollMod {
                mod_id: mid.clone(),
                domain: dom,
                generation_type: gen,
                stat_id: sid,
                stat_kind: kind,
                min: lo,
                max: hi,
                rendered_lines: rendered.clone(),
            });
        }
    }
    out.sort_by(|a, b| (&a.mod_id, &a.stat_id).cmp(&(&b.mod_id, &b.stat_id)));
    out
}

/// Also check which identity-selecting stats appear in `Mods.datc64` with fixed (`lo == hi`) vs
/// rollable (`lo < hi`) ranges, keyed by stat ID.
pub fn summarize_identity_stat_rollability(
    mods_tbl: &Dat64Table,
    stats_tbl: &Dat64Table,
    csd: &CsdDatabase,
) -> BTreeMap<String, (String, usize, usize)> {
    let id_stats = csd.identity_selecting_stats();
    let mut summary: BTreeMap<String, (String, usize, usize)> = BTreeMap::new();
    for r in 0..mods_tbl.row_count {
        for n in 1..=6 {
            let scol = format!("Stat{n}");
            let vcol = format!("Stat{n}Value");
            if let Some(sr) = mods_tbl.get_key(r, &scol).filter(|&k| k < stats_tbl.row_count) {
                let sid = stats_tbl.get_str(sr, "Id");
                if let Some(kind) = id_stats.get(&sid) {
                    let (lo, hi) = mods_tbl.get_interval(r, &vcol);
                    let entry = summary
                        .entry(sid)
                        .or_insert_with(|| (kind.clone(), 0, 0));
                    if lo < hi {
                        entry.1 += 1;
                    } else {
                        entry.2 += 1;
                    }
                }
            }
        }
    }
    summary
}

/// Canonical schema identifier for standalone unique item roll catalogs.
pub const UNIQUE_CATALOG_SCHEMA: &str = "pob2-uniques/1";

/// Provenance recorded inside a versioned `UniqueCatalog` JSON file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UniqueCatalogProvenance {
    pub source: String,
    #[serde(default)]
    pub client_datc64_names: usize,
    #[serde(default)]
    pub catalog_entries: usize,
    #[serde(default)]
    pub matched_client_names: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub client_only_names: Vec<String>,
}

/// Standalone versioned unique item roll catalog (`schema: "pob2-uniques/1"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueCatalog {
    pub schema: String,
    pub game_version: String,
    #[serde(default)]
    pub provenance: UniqueCatalogProvenance,
    pub uniques: Vec<UniqueOverlayEntry>,
}

/// Loaded unique catalog together with its file SHA-256 digest for Pack provenance.
#[derive(Debug, Clone)]
pub struct LoadedUniqueCatalog {
    pub path: String,
    pub sha256: String,
    pub catalog: UniqueCatalog,
}

/// Compute lowercase hex SHA-256 digest of raw bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Load a standalone `pob2-uniques/1` unique catalog from disk.
pub fn load_unique_catalog(path: &Path) -> Result<LoadedUniqueCatalog, String> {
    let raw = fs::read(path).map_err(|e| format!("read unique catalog {}: {e}", path.display()))?;
    let sha256 = sha256_hex(&raw);
    let text = std::str::from_utf8(&raw)
        .map_err(|e| format!("utf8 unique catalog {}: {e}", path.display()))?;
    let catalog: UniqueCatalog = serde_json::from_str(text).map_err(|e| format!("parse unique catalog {}: {e}", path.display()))?;
    if catalog.schema != UNIQUE_CATALOG_SCHEMA {
        return Err(format!("unsupported unique catalog schema '{}' in {} (expected '{UNIQUE_CATALOG_SCHEMA}')", catalog.schema, path.display()));
    }

    Ok(LoadedUniqueCatalog {
        path: path.display().to_string(),
        sha256,
        catalog,
    })
}

/// Export a standalone versioned `UniqueCatalog` (`pob2-uniques/1`) by combining all unique roll
/// entries in a reference `Pack` with live `.datc64` `UniqueStashLayout -> Words` names.
pub fn export_unique_catalog_from_pack(
    pack: &Pack,
    client_unique_names: &BTreeSet<String>,
    game_version: &str,
) -> UniqueCatalog {
    let mut uniques: Vec<UniqueOverlayEntry> = pack
        .items()
        .uniques
        .iter()
        .map(|u| UniqueOverlayEntry {
            name: pack.str(u.name).to_string(),
            base: pack.str(u.base).to_string(),
            variants: u.variants.iter().map(|&v| pack.str(v).to_string()).collect(),
            meta: u
                .meta
                .iter()
                .map(|&(k, v)| (pack.str(k).to_string(), pack.str(v).to_string()))
                .collect(),
            implicits: u.implicits,
            lines: u.lines.iter().map(|&l| pack.str(l).to_string()).collect(),
        })
        .collect();

    uniques.sort_by(|a, b| {
        (&a.name, &a.base, &a.variants).cmp(&(&b.name, &b.base, &b.variants))
    });

    let catalog_names: BTreeSet<String> = uniques.iter().map(|u| u.name.clone()).collect();
    let matched_client_names = client_unique_names
        .iter()
        .filter(|n| catalog_names.contains(*n))
        .count();
    let client_only_names: Vec<String> = client_unique_names
        .iter()
        .filter(|n| !catalog_names.contains(*n))
        .cloned()
        .collect();

    UniqueCatalog {
        schema: UNIQUE_CATALOG_SCHEMA.into(),
        game_version: game_version.to_string(),
        provenance: UniqueCatalogProvenance {
            source: "pob2-ggpk export-uniques (live .datc64 UniqueStashLayout+Words + standalone roll catalog)".into(),
            client_datc64_names: client_unique_names.len(),
            catalog_entries: uniques.len(),
            matched_client_names,
            client_only_names,
        },
        uniques,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_data::model::{ItemsSection, Unique};
    use pob2_data::{HeaderMeta, Interner, PackContents};

    #[test]
    fn unique_catalog_round_trips_and_rejects_other_schemas() {
        let mut i = Interner::new();
        let u = Unique {
            name: i.intern("The Vertex"),
            base: i.intern("Tribal Mask"),
            base_resolved: true,
            file: i.intern("helmet"),
            ordinal: 0,
            variants: vec![i.intern("Pre 1.0")],
            meta: vec![(i.intern("Requires Level"), i.intern("52"))],
            implicits: 0,
            lines: vec![
                i.intern("+(20-30)% to Chaos Resistance"),
                i.intern("+4 to Level of all Skills"),
            ],
        };
        let contents = PackContents {
            symbols: i.finish(),
            items: ItemsSection {
                uniques: vec![u],
                ..ItemsSection::default()
            },
            coverage_json: "{}".into(),
            ..PackContents::default()
        };
        let meta = HeaderMeta {
            game_version: "1.0.1".into(),
            fork_commit: "test".into(),
            exporter_version: "test".into(),
            ir_schema: 1,
            tree_versions: Vec::new(),
            latest_tree_version: String::new(),
        };
        let (bytes, _) = contents.encode(&meta).expect("encode");
        let pack = Pack::from_bytes(bytes).expect("open");

        let mut client_names = BTreeSet::new();
        client_names.insert("The Vertex".to_string());
        client_names.insert("Unreleased Client Unique".to_string());

        let cat = export_unique_catalog_from_pack(&pack, &client_names, "1.0.1");
        assert_eq!(cat.schema, UNIQUE_CATALOG_SCHEMA);
        assert_eq!(cat.uniques.len(), 1);
        assert_eq!(cat.provenance.client_datc64_names, 2);
        assert_eq!(cat.provenance.matched_client_names, 1);
        assert_eq!(
            cat.provenance.client_only_names,
            vec!["Unreleased Client Unique".to_string()]
        );

        let dir = std::env::temp_dir().join("pob2_ggpk_uniques_test");
        let _ = fs::create_dir_all(&dir);
        let v1_path = dir.join("uniques-v1.json");
        fs::write(&v1_path, serde_json::to_string_pretty(&cat).unwrap()).unwrap();
        let loaded_v1 = load_unique_catalog(&v1_path).expect("load v1");
        assert_eq!(loaded_v1.catalog.uniques.len(), 1);
        assert_eq!(loaded_v1.catalog.uniques[0].name, "The Vertex");
        assert_eq!(loaded_v1.sha256.len(), 64);

        let bad_path = dir.join("uniques-bad.json");
        fs::write(
            &bad_path,
            r#"{"schema":"wrong/99","game_version":"1.0.1","uniques":[]}"#,
        )
        .unwrap();
        assert!(load_unique_catalog(&bad_path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn live_client_divine_identity_reroll_audit() {
        use crate::bundle::BundleIndex;
        use crate::datc64::SchemaFile;
        use crate::detect::{detect_poe2_dir, resolve_schema_asset};

        let poe2_dir = detect_poe2_dir().expect("detect poe2 dir");
        let schema_path = resolve_schema_asset("poe2-1.0.1.schema.json").expect("schema");
        let schema = SchemaFile::load(&schema_path).expect("load schema");
        let idx = BundleIndex::open(&poe2_dir).expect("open bundle");
        let mut codecs = BTreeMap::new();
        let mods_raw = idx.extract(&schema.tables["Mods"].path, &mut codecs).expect("mods");
        let stats_raw = idx.extract(&schema.tables["Stats"].path, &mut codecs).expect("stats");
        let mods_tbl = Dat64Table::parse("Mods", mods_raw, &schema.tables["Mods"]).expect("parse mods");
        let stats_tbl = Dat64Table::parse("Stats", stats_raw, &schema.tables["Stats"]).expect("parse stats");
        let csd = CsdDatabase::load_from_bundle(&idx, "stat_descriptions.csd", &mut codecs).expect("csd");

        let hits = detect_divine_rerollable_identity_mods(&mods_tbl, &stats_tbl, &csd);
        println!("=== DIVINE REROLLABLE IDENTITY MODS ({}) ===", hits.len());
        for h in &hits {
            println!(
                "  {:55} dom={:<2} gen={:<2} stat={} ({}) [{}..={}] -> {:?}",
                h.mod_id, h.domain, h.generation_type, h.stat_id, h.stat_kind, h.min, h.max, h.rendered_lines
            );
        }
        let summary = summarize_identity_stat_rollability(&mods_tbl, &stats_tbl, &csd);
        println!("\n=== ALL IDENTITY-SELECTING STATS IN MODS.DATC64 ({}) ===", summary.len());
        for (sid, (kind, rollable, fixed)) in &summary {
            println!("  {:60} {:38} rollable={:<4} fixed={}", sid, kind, rollable, fixed);
        }
    }
}
