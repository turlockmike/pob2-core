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

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Directory holding external rule files: `packs/` when its JSON files are there (they are generated
/// and gitignored), else `dir/rules` filled with the rule bytes embedded in the downloaded pack.
fn external_rules(dir: &Path) -> PathBuf {
    let packs = repo().join("packs");
    if packs.join(calc::PARSER_RULES).is_file() && packs.join(calc::CONFIG_RULES).is_file() {
        return packs;
    }
    let rules = dir.join("rules");
    if !rules.is_dir() {
        let pack = Pack::open(packs.join("poe2-0_5.pack")).unwrap();
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join(calc::PARSER_RULES), pack.embedded_parser_rules().unwrap().expect("parser rules")).unwrap();
        std::fs::write(rules.join(calc::CONFIG_RULES), pack.embedded_config_rules().unwrap().expect("config rules")).unwrap();
    }
    rules
}

/// Write a schema 2 single-file pack (with binary `postcard` + deflate rules) and a schema 1
/// rules-free pack into fresh temporary directories; returns `(dir, single_pack, schema1_pack)`.
fn test_packs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("pob2-single-pack-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rules = external_rules(&dir);
    let bytes = std::fs::read(repo().join("packs/poe2-0_5.pack")).unwrap();
    let parser_rules = std::fs::read(rules.join(calc::PARSER_RULES)).unwrap();
    let config_rules = std::fs::read(rules.join(calc::CONFIG_RULES)).unwrap();
    let p_bin = pob2_mods::rules::RuleSet::from_bytes(&parser_rules).unwrap().to_postcard().unwrap();
    let c_bin = pob2_calc::config::ConfigRules::from_bytes(&config_rules).unwrap().to_postcard().unwrap();
    let (single, _) = pob2_data::format::with_optional_sections(&bytes, &[("parser_rules", &p_bin), ("config_rules", &c_bin)]).unwrap();
    let (schema1, _) = pob2_data::format::with_optional_sections(&bytes, &[]).unwrap();
    let single_dir = dir.join("single");
    let s1_dir = dir.join("schema1");
    std::fs::create_dir_all(&single_dir).unwrap();
    std::fs::create_dir_all(&s1_dir).unwrap();
    let single_path = single_dir.join("poe2-0_5.pack");
    let s1_path = s1_dir.join("poe2-0_5.pack");
    std::fs::write(&single_path, single).unwrap();
    std::fs::write(&s1_path, schema1).unwrap();
    (dir, single_path, s1_path)
}

/// Drop volatile keys (`ms`, `*_ms`, `pack_hash`) so results from two packs compare.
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

fn summary_of(e: &Engine) -> Value {
    let text = std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap();
    e.load(&text, None).unwrap();
    let mut s = e.call("summary", json!({})).unwrap();
    strip_volatile(&mut s);
    s
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
fn single_file_pack_loads_embedded_rules_with_identical_results() {
    let (dir, path, old_path) = test_packs("eq");
    let single_dir = path.parent().unwrap();
    assert!(!single_dir.join(calc::PARSER_RULES).exists() && !single_dir.join(calc::CONFIG_RULES).exists(), "no rule files beside the pack");
    let single = Pack::open(&path).unwrap();
    assert_eq!(single.schema(), 2);
    assert!(single.has_embedded_rules());
    assert!(single.embedded_parser_rules().unwrap().unwrap().starts_with(pob2_mods::rules::POSTCARD_MAGIC));
    assert!(single.embedded_config_rules().unwrap().unwrap().starts_with(pob2_calc::config::CONFIG_RULES_POSTCARD_MAGIC));
    single.verify().unwrap();
    assert_eq!(calc::resolve_rules(&single, Some(&path), None), Ok(None), "embedded rules win");

    let embedded = Engine::new(Arc::new(single), EngineOptions { pack_path: Some(path.display().to_string()), rules_dir: None, ..EngineOptions::default() });
    let c = embedded.calc().unwrap();
    assert_eq!(c.rules_dir, None);
    assert_eq!(c.rules_source(), "embedded");

    let rules = external_rules(&dir);
    let old = Pack::open(&old_path).unwrap();
    assert_eq!(old.schema(), 1);
    assert!(!old.has_embedded_rules());
    assert_eq!(calc::resolve_rules(&old, Some(&old_path), Some(&rules)), Ok(Some(rules.clone())), "schema 1 falls back to external rule files");
    let external = Engine::new(Arc::new(old), EngineOptions { pack_path: Some(old_path.display().to_string()), rules_dir: Some(rules), ..EngineOptions::default() });
    assert!(external.calc().unwrap().rules_dir.is_some());

    let (a, b) = (summary_of(&embedded), summary_of(&external));
    assert_eq!(a, b, "embedded and external rules give the same summary");
    assert_eq!(a["player"]["Life"], 1747.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schema1_pack_without_rule_files_is_a_rules_missing_error() {
    let (dir, _, path) = test_packs("norules");
    let s1_dir = path.parent().unwrap().to_path_buf();
    let pack = Pack::open(&path).unwrap();
    assert_eq!(pack.schema(), 1);
    assert!(CalcData::load(&pack, None).is_err());
    let e = Engine::new(Arc::new(pack), EngineOptions { pack_path: Some(path.display().to_string()), rules_dir: Some(s1_dir), ..EngineOptions::default() });
    let err = e.calc().err().expect("no rules anywhere");
    assert_eq!(err.data.as_ref().unwrap()["diagnostic"]["code"], "pack.rules_missing");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `true` when latency budgets are enforced: `POB2_PERF=1`. Wall-clock limits depend on what else the
/// machine is doing, so by default the timing tests only measure and print.
fn enforce_budgets() -> bool {
    std::env::var_os("POB2_PERF").is_some_and(|v| v == "1")
}

#[test]
fn cold_open_and_rules_load_timing() {
    let (dir, path, old_path) = test_packs("time");
    let rules = external_rules(&dir);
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
    let emb_ms = median(emb);
    let ext_ms = median(ext);
    println!(
        "{}",
        json!({
            "single_file_pack_bytes": single_bytes, "old_pack_plus_rules_bytes": old_total,
            "single_open_ms": median(open_s), "single_inflate_rules_ms": median(inflate_s), "single_open_plus_rules_load_ms": emb_ms,
            "old_open_ms": median(open_o), "old_open_plus_rules_load_ms": ext_ms, "runs": 5, "file_cache": "warm",
        })
    );
    assert!(single_bytes < old_total);
    assert!(!enforce_budgets() || emb_ms < ext_ms, "binary postcard rules ({emb_ms:.1} ms) should load faster than JSON ({ext_ms:.1} ms)");
    let _ = std::fs::remove_dir_all(&dir);
}
