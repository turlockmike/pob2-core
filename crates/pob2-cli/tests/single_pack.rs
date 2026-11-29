//! Phase 8 single-file Data Pack (CAP-01 §6 schema 2): `parser-rules.json` and
//! `config-rules.json` embedded in the `.pack` load with no rule files anywhere, give results
//! identical to the external-rules path, keep schema 1 packs working, and report the cold
//! `Pack::open` + rules-load time of both paths (median of 5, `--nocapture` to see it).

use pob2_cli::calc::{self, CalcData};
use pob2_cli::{Engine, EngineOptions};
use pob2_data::Pack;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

// @spec CAP-12#6.4
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Write the repo pack with both rule files embedded into a fresh directory that holds nothing
/// else; returns `(dir, pack path)`.
// @spec CAP-01#6
fn single_file_pack(tag: &str) -> (PathBuf, PathBuf) {
    let packs = repo().join("packs");
    let bytes = std::fs::read(packs.join("poe2-0_5.pack")).unwrap();
    let parser = std::fs::read(packs.join(calc::PARSER_RULES)).unwrap();
    let config = std::fs::read(packs.join(calc::CONFIG_RULES)).unwrap();
    let (single, _) = pob2_data::format::with_optional_sections(&bytes, &[("parser_rules", &parser), ("config_rules", &config)]).unwrap();
    let dir = std::env::temp_dir().join(format!("pob2-single-pack-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("poe2-0_5.pack");
    std::fs::write(&path, single).unwrap();
    (dir, path)
}

/// Drop volatile keys (`ms`, `*_ms`, `pack_hash`) so results from two packs compare.
// @spec CAP-11#7.1
fn strip_volatile(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|k, _| k != "ms" && !k.ends_with("_ms") && k != "pack_hash");
            m.values_mut().for_each(strip_volatile);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_volatile),
        _ => {}
    }
}

// @spec CAP-11#7.1
fn summary_of(e: &Engine) -> Value {
    let text = std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap();
    e.load(&text, None).unwrap();
    let mut s = e.call("summary", json!({})).unwrap();
    strip_volatile(&mut s);
    s
}

// @spec CAP-12#10.1
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
// @spec CAP-01#6, CAP-11#10.3, CAP-03#6.1, CAP-10#9
fn single_file_pack_loads_embedded_rules_with_identical_results() {
    let (dir, path) = single_file_pack("eq");
    assert!(!dir.join(calc::PARSER_RULES).exists() && !dir.join(calc::CONFIG_RULES).exists(), "no rule files beside the pack");
    let single = Pack::open(&path).unwrap();
    assert_eq!(single.schema(), 2);
    assert!(single.has_embedded_rules());
    single.verify().unwrap();
    assert_eq!(calc::resolve_rules(&single, Some(&path), None), Ok(None), "embedded rules win");

    let embedded = Engine::new(Arc::new(single), EngineOptions { pack_path: Some(path.display().to_string()), rules_dir: None, ..EngineOptions::default() });
    let c = embedded.calc().unwrap();
    assert_eq!(c.rules_dir, None);
    assert_eq!(c.rules_source(), "embedded");

    let old_path = repo().join("packs/poe2-0_5.pack");
    let old = Pack::open(&old_path).unwrap();
    assert_eq!(old.schema(), 1);
    assert!(!old.has_embedded_rules());
    assert_eq!(calc::resolve_rules(&old, Some(&old_path), None), Ok(Some(repo().join("packs"))), "schema 1 falls back to the files beside it");
    let external = Engine::new(Arc::new(old), EngineOptions { pack_path: Some(old_path.display().to_string()), rules_dir: Some(repo().join("packs")), ..EngineOptions::default() });
    assert!(external.calc().unwrap().rules_dir.is_some());

    let (a, b) = (summary_of(&embedded), summary_of(&external));
    assert_eq!(a, b, "embedded and external rules give the same summary");
    assert_eq!(a["player"]["Life"], 1747.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
// @spec CAP-01#6, CAP-11#9, CAP-11#10.3
fn schema1_pack_without_rule_files_is_a_rules_missing_error() {
    let dir = std::env::temp_dir().join(format!("pob2-schema1-norules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("poe2-0_5.pack");
    std::fs::copy(repo().join("packs/poe2-0_5.pack"), &path).unwrap();
    let pack = Pack::open(&path).unwrap();
    assert!(CalcData::load(&pack, None).is_err());
    let e = Engine::new(Arc::new(pack), EngineOptions { pack_path: Some(path.display().to_string()), rules_dir: Some(dir.clone()), ..EngineOptions::default() });
    let err = e.calc().err().expect("no rules anywhere");
    assert_eq!(err.data.as_ref().unwrap()["diagnostic"]["code"], "pack.rules_missing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
// @spec CAP-01#6, CAP-12#10.1
fn cold_open_and_rules_load_timing() {
    let (dir, path) = single_file_pack("time");
    let old_path = repo().join("packs/poe2-0_5.pack");
    let rules = repo().join("packs");
    let (mut emb, mut ext, mut open_s, mut inflate_s, mut open_o) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..5 {
        let t = Instant::now();
        let p = Pack::open(&path).unwrap();
        open_s.push(t.elapsed().as_secs_f64() * 1e3);
        let ti = Instant::now();
        p.embedded_parser_rules().unwrap();
        p.embedded_config_rules().unwrap();
        inflate_s.push(ti.elapsed().as_secs_f64() * 1e3);
        drop(p);
        let t = Instant::now();
        let p = Pack::open(&path).unwrap();
        CalcData::load(&p, None).unwrap();
        emb.push(t.elapsed().as_secs_f64() * 1e3);

        let t = Instant::now();
        let p = Pack::open(&old_path).unwrap();
        open_o.push(t.elapsed().as_secs_f64() * 1e3);
        CalcData::load(&p, Some(&rules)).unwrap();
        ext.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let single_bytes = std::fs::metadata(&path).unwrap().len();
    let old_total = [old_path.clone(), rules.join(calc::PARSER_RULES), rules.join(calc::CONFIG_RULES)].iter().map(|p| std::fs::metadata(p).unwrap().len()).sum::<u64>();
    println!(
        "{}",
        json!({
            "single_file_pack_bytes": single_bytes, "old_pack_plus_rules_bytes": old_total,
            "single_open_ms": median(open_s), "single_inflate_rules_ms": median(inflate_s), "single_open_plus_rules_load_ms": median(emb),
            "old_open_ms": median(open_o), "old_open_plus_rules_load_ms": median(ext), "runs": 5, "file_cache": "warm",
        })
    );
    assert!(single_bytes < old_total);
    let _ = std::fs::remove_dir_all(&dir);
}
