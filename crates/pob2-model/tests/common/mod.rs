//! Shared fixtures for pob2-model integration tests: the real 0.5 Data Pack and moonlaif inputs.
#![allow(dead_code)]

use pob2_data::Pack;
use std::path::PathBuf;
use std::sync::OnceLock;

// @spec CAP-02#11.1
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The compiled pack (`packs/poe2-0_5.pack`, built by `pob2-pack build`). `packs/` is
/// gitignored, so a missing pack fails loudly with the command that builds it.
// @spec CAP-02#11.1
pub fn pack() -> &'static Pack {
    static PACK: OnceLock<Pack> = OnceLock::new();
    PACK.get_or_init(|| {
        let path = repo_root().join("packs/poe2-0_5.pack");
        Pack::open(&path).unwrap_or_else(|e| {
            panic!(
                "cannot open {}: {e}\nbuild it with: cargo run --release -p pob2-pack -- build \
                 --fork vendor/PathOfBuilding-PoE2 --ir-out packs/ir --out packs/poe2-0_5.pack --coverage packs/coverage.json",
                path.display()
            )
        })
    })
}

// @spec CAP-02#11.1
pub fn fixture(rel: &str) -> String {
    let path = repo_root().join("fixtures").join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

// @spec CAP-02#11.1
pub fn moonlaif_json() -> String {
    fixture("moonlaif.char.json")
}

// @spec CAP-02#11.1
pub fn json(rel: &str) -> serde_json::Value {
    serde_json::from_str(&fixture(rel)).unwrap()
}

/// Gem names per socket group of `doc`'s active skill set.
// @spec CAP-02#11.1
pub fn group_gem_names(doc: &pob2_model::BuildDoc) -> Vec<Vec<String>> {
    doc.groups().iter().map(|g| g.gems.iter().map(|x| x.name_spec.clone()).collect()).collect()
}
