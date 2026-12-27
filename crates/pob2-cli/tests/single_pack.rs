//! A Data Pack (CAP-01 §6) is one self-contained file: the parser and config rules are embedded, and
//! a pack that lacks them or is for an unsupported game version is refused with a clear error.

use pob2_cli::calc::CalcData;
use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Budget of opening the pack and loading its rules (`POB2_PERF=1`).
const LOAD_BUDGET_MS: f64 = 1000.0;

fn pack_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack")
}

fn calc_error(pack: Pack) -> (String, String) {
    let e = Engine::new(Arc::new(pack), EngineOptions::default()).calc().err().expect("pack must be refused");
    (e.data.as_ref().unwrap()["diagnostic"]["code"].as_str().unwrap().to_owned(), e.message)
}

#[test]
fn the_pack_embeds_its_rules_in_the_binary_form() {
    let pack = Pack::open(pack_path()).unwrap();
    pack.verify().unwrap();
    assert_eq!(pack.schema(), 2);
    assert!(pack.embedded_parser_rules().unwrap().unwrap().starts_with(pob2_mods::rules::POSTCARD_MAGIC));
    assert!(pack.embedded_config_rules().unwrap().unwrap().starts_with(pob2_calc::config::CONFIG_RULES_POSTCARD_MAGIC));
}

#[test]
fn a_pack_without_rules_is_a_rules_missing_error() {
    let bytes = std::fs::read(pack_path()).unwrap();
    let (stripped, _) = pob2_data::format::with_optional_sections(&bytes, &[]).unwrap();
    let (code, message) = calc_error(Pack::from_bytes(stripped).unwrap());
    assert_eq!(code, "pack.rules_missing");
    assert!(message.contains("build-pack"), "{message}");
}

/// `bytes` with another game version in the header (the rules are left out; the version is checked first).
fn relabelled(bytes: &[u8], version: &str) -> Vec<u8> {
    use pob2_data::format::{encode, read_header, section_bytes, HeaderMeta, SECTION_NAMES};
    let (h, start) = read_header(bytes).unwrap();
    let meta = HeaderMeta {
        game_version: version.to_owned(),
        fork_commit: h.fork_commit.clone(),
        exporter_version: h.exporter_version.clone(),
        ir_schema: h.ir_schema,
        tree_versions: h.tree_versions.clone(),
        latest_tree_version: h.latest_tree_version.clone(),
    };
    let sections: Vec<_> = SECTION_NAMES.iter().map(|n| (*n, section_bytes(bytes, &h, start, n).unwrap().to_vec())).collect();
    encode(&meta, &sections).unwrap().0
}

#[test]
fn a_pack_for_an_older_game_version_is_refused() {
    let bytes = std::fs::read(pack_path()).unwrap();
    for version in ["0.5.5h", "1.0.0"] {
        let old = relabelled(&bytes, version);
        let (code, message) = calc_error(Pack::from_bytes(old).unwrap());
        assert_eq!(code, "pack.unsupported_game");
        assert!(message.contains(version) && message.contains("1.0.1"), "{message}");
    }
}

/// Latency budgets are enforced with `POB2_PERF=1`. Wall-clock limits depend on what else the
/// machine is doing, so by default the test only measures and prints.
#[test]
fn cold_open_and_rules_load_timing() {
    let mut ms: Vec<f64> = (0..5)
        .map(|_| {
            let t = Instant::now();
            let p = Pack::open(pack_path()).unwrap();
            CalcData::load(&p).unwrap();
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    println!("cold open + rules load: median {:.1} ms of {ms:?}", ms[2]);
    if std::env::var_os("POB2_PERF").is_some_and(|v| v == "1") {
        assert!(ms[2] < LOAD_BUDGET_MS, "{:.1} ms", ms[2]);
    }
}
