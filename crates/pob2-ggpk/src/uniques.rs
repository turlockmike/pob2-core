//! Standalone versioned unique item roll catalog (`schema: "pob2-uniques/1"`, CAP-01 Phase 8).
//!
//! GGG's live client `.datc64` tables (`UniqueStashLayout` -> `Words`) provide canonical unique
//! item names, while unique explicit roll ranges are server-side. `UniqueCatalog` pairs live
//! `.datc64` unique names with explicit roll ranges, variants, implicit counts, and metadata in
//! a self-contained versioned JSON file (`crates/pob2-ggpk/schemas/uniques-1.0.1.json`) owned by
//! `pob2-core` with zero PoB2 runtime dependency.

use crate::build_pack::UniqueOverlayEntry;
use pob2_data::Pack;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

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
}
