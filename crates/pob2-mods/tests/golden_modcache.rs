//! CAP-03 §11.1 cache-parity gate: every line of PoB2's `Data/ModCache.lua` (stored in the data
//! pack's `modcache` section) is parsed by the Rust parser and compared structurally — mod list
//! and remainder — against PoB2's cached result. Numbers compare at the cache's own serialisation
//! precision (`writeLuaTable` uses `tostring`, i.e. `%.14g`).

use std::path::PathBuf;
use std::time::Instant;

use pob2_data::Pack;
use pob2_mods::lit::Lit;
use pob2_mods::template::fmt_g14;
use pob2_mods::{ModParser, ParseStatus};

// @spec CAP-03#11.1
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Rules bytes from the schema-2 Data Pack (fallback: `packs/parser-rules.json`).
// @spec CAP-03#6.1, CAP-03#11.1, CAP-01#6
fn parser_for(pack: &Pack) -> ModParser {
    if pack.has_embedded_rules() {
        let pb = pack.embedded_parser_rules().expect("embedded parser rules").expect("some");
        ModParser::from_rules_bytes(pb).expect("embedded rules load")
    } else {
        let path = repo().join("packs/parser-rules.json");
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e} (run gen/extract_rules.lua)", path.display()));
        ModParser::from_rules_json(&bytes).expect("rules load")
    }
}

/// Structural equality with `%.14g` number comparison.
// @spec CAP-03#11.1
fn same14(a: &Lit, b: &Lit) -> bool {
    match (a, b) {
        (Lit::Num(x), Lit::Num(y)) => x == y || fmt_g14(*x) == fmt_g14(*y),
        (Lit::Table(x), Lit::Table(y)) => {
            let xs: Vec<&Lit> = x.seq.iter().filter(|v| !v.is_nil()).collect();
            let ys: Vec<&Lit> = y.seq.iter().filter(|v| !v.is_nil()).collect();
            let xm: Vec<_> = x.map.iter().filter(|(_, v)| !v.is_nil()).collect();
            let ym: Vec<_> = y.map.iter().filter(|(_, v)| !v.is_nil()).collect();
            xs.len() == ys.len()
                && xs.iter().zip(&ys).all(|(p, q)| same14(p, q))
                && xm.len() == ym.len()
                && xm.iter().zip(&ym).all(|((ka, va), (kb, vb))| ka == kb && same14(va, vb))
        }
        _ => a == b,
    }
}

#[test]
// @spec CAP-03#11.1, CAP-03#6.2, CAP-03#6.3, CAP-03#7
fn modcache_golden_parity() {
    let pack = Pack::open(repo().join("packs/poe2-0_5.pack")).expect("pack opens");
    let syms = pack.symbols();
    let lines = &pack.modcache().expect("modcache section").lines;
    let t0 = Instant::now();
    let p = parser_for(&pack);
    let load_ms = t0.elapsed().as_secs_f64() * 1e3;

    let (mut pob_parsed, mut pob_unparsed) = (0usize, 0usize);
    let (mut rs_parsed, mut rs_unparsed) = (0usize, 0usize);
    let (mut exact, mut mismatch, mut exact_parsed) = (0usize, 0usize, 0usize);
    let mut regressions = Vec::new();
    let mut improvements = Vec::new();
    let mut report = String::new();
    let t1 = Instant::now();
    for l in lines {
        let line = syms.get(l.line);
        let r = p.parse_uncached(line);
        let cached_mods = if l.parsed { Some(Lit::from_json(&l.mods.to_json(syms))) } else { None };
        let cached_extra = l.extra.as_sym().map(|s| syms.get(s).to_string());
        if l.parsed {
            pob_parsed += 1;
        } else {
            pob_unparsed += 1;
        }
        if r.raw.is_some() {
            rs_parsed += 1;
        } else {
            rs_unparsed += 1;
            if l.parsed {
                regressions.push(line.to_string());
            }
        }
        if r.raw.is_some() && !l.parsed {
            improvements.push(line.to_string());
        }
        let mods_eq = match (&r.raw, &cached_mods) {
            (Some(a), Some(b)) => same14(a, b),
            (None, None) => true,
            _ => false,
        };
        if mods_eq && r.extra == cached_extra {
            exact += 1;
            if l.parsed {
                exact_parsed += 1;
            }
        } else {
            mismatch += 1;
            report.push_str(&format!(
                "LINE {line:?}\n  status {:?}\n  rust  {} extra={:?}\n  pob   {} extra={:?}\n",
                r.status,
                r.raw.as_ref().map_or("nil".into(), |x| x.to_json().to_string()),
                r.extra,
                cached_mods.as_ref().map_or("nil".into(), |x| x.to_json().to_string()),
                cached_extra
            ));
        }
        // typed view is lossless for every parsed mod
        if let Some(Lit::Table(t)) = &r.raw {
            assert_eq!(r.mods.len(), t.seq.len(), "typed mods for {line:?}");
        }
        if matches!(r.status, ParseStatus::Unported { .. }) {
            report.push_str(&format!("UNPORTED {line:?} {:?}\n", r.status));
        }
    }
    let parse_ms = t1.elapsed().as_secs_f64() * 1e3;
    if let Ok(path) = std::env::var("POB2_MODCACHE_REPORT") {
        std::fs::write(path, &report).expect("write report");
    }
    eprintln!(
        "modcache: lines={} pob_parsed={pob_parsed} pob_unparsed={pob_unparsed} rust_parsed={rs_parsed} rust_unparsed={rs_unparsed} \
         exact={exact} exact_parsed={exact_parsed} mismatch={mismatch} regressions={} improvements={} rules_load_ms={load_ms:.1} parse_ms={parse_ms:.1}",
        lines.len(),
        regressions.len(),
        improvements.len()
    );
    assert_eq!(lines.len(), 10_022);
    assert_eq!(pob_unparsed, 1_438);
    assert!(regressions.is_empty(), "Rust leaves PoB2-parsed lines unparsed: {regressions:?}");
    assert!(rs_unparsed <= pob_unparsed);
    assert_eq!(mismatch, 0, "structural mismatches against ModCache (set POB2_MODCACHE_REPORT=path for details)");
}
