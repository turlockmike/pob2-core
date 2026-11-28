//! pob2-pack: compile PoB2 Raw IR into a pob2 Data Pack and coverage report (CAP-01).

use pob2_data::{severity_counts, Pack};
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "pob2-pack — compile PoB2 game data into a pob2 Data Pack (CAP-01)

usage:
  pob2-pack build --fork <PathOfBuilding-PoE2 dir> [--ir-out DIR] [--luajit BIN] [--exporter FILE]
                  [--out packs/poe2-0_5.pack] [--coverage packs/coverage.json]
  pob2-pack build --ir <Raw IR dir> [--out ...] [--coverage ...]
  pob2-pack verify <pack>     full verification (re-hash every section, decode everything)
  pob2-pack info <pack>       header + pack hash (cold open only)
  pob2-pack --selftest | --help | --version

build runs tools/pack-exporter/export.lua (LuaJIT, offline) when --fork is given, then
validates, normalises and compiles. Output: one JSON summary line on stdout.";

// @spec CAP-01#2.1
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(()) => 0,
        Err((code, msg)) => {
            eprintln!("pob2-pack: {msg}");
            code
        }
    };
    std::process::exit(code);
}

type Res = Result<(), (i32, String)>;

// @spec CAP-01#2.1
fn usage_err(msg: &str) -> (i32, String) {
    (2, format!("{msg}\n\n{USAGE}"))
}

// @spec CAP-01#2.1
fn run(args: &[String]) -> Res {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("--version") => {
            println!("{}", pob2_data::format::COMPILER_VERSION);
            Ok(())
        }
        Some("--selftest") => selftest(),
        Some("build") => build(&args[1..]),
        Some("verify") => open_cmd(&args[1..], true),
        Some("info") => open_cmd(&args[1..], false),
        Some(other) => Err(usage_err(&format!("unknown command {other}"))),
    }
}

// @spec CAP-01#2.1
fn workspace_root() -> PathBuf {
    // crates/pob2-pack → workspace root (for default exporter path).
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// @spec CAP-01#2.1
fn build(args: &[String]) -> Res {
    let mut fork = None;
    let mut ir = None;
    let mut ir_out = None;
    let mut luajit = "luajit".to_owned();
    let mut exporter = workspace_root().join("tools/pack-exporter/export.lua");
    let mut out = PathBuf::from("packs/poe2-0_5.pack");
    let mut coverage = PathBuf::from("packs/coverage.json");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| usage_err(&format!("{a} needs a value")));
        match a.as_str() {
            "--fork" => fork = Some(PathBuf::from(val()?)),
            "--ir" => ir = Some(PathBuf::from(val()?)),
            "--ir-out" => ir_out = Some(PathBuf::from(val()?)),
            "--luajit" => luajit = val()?,
            "--exporter" => exporter = PathBuf::from(val()?),
            "--out" => out = PathBuf::from(val()?),
            "--coverage" => coverage = PathBuf::from(val()?),
            other => return Err(usage_err(&format!("unknown option {other}"))),
        }
    }
    let t0 = Instant::now();
    let ir_dir = match (fork, ir) {
        (Some(_), Some(_)) => return Err(usage_err("give --fork or --ir, not both")),
        (None, None) => return Err(usage_err("build needs --fork or --ir")),
        (None, Some(dir)) => dir,
        (Some(fork), None) => {
            let dir = ir_out.unwrap_or_else(|| out.with_extension("ir"));
            std::fs::create_dir_all(&dir).map_err(|e| (1, format!("{}: {e}", dir.display())))?;
            pob2_pack::run_exporter(&luajit, &exporter, &fork, &dir).map_err(|e| (1, e))?;
            dir
        }
    };
    let export_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let built = pob2_pack::build_from_ir_dir(&ir_dir).map_err(|e| (1, e))?;
    let compile_ms = t1.elapsed().as_secs_f64() * 1000.0;
    for p in [&out, &coverage] {
        if let Some(parent) = p.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| (1, format!("{}: {e}", parent.display())))?;
        }
    }
    std::fs::write(&out, &built.bytes).map_err(|e| (1, format!("{}: {e}", out.display())))?;
    let mut cov = serde_json::to_string_pretty(&built.coverage).map_err(|e| (1, e.to_string()))?;
    cov.push('\n');
    std::fs::write(&coverage, cov).map_err(|e| (1, format!("{}: {e}", coverage.display())))?;
    let (e, w, i) = severity_counts(&built.diagnostics);
    let summary = serde_json::json!({
        "pack": out.display().to_string(),
        "coverage": coverage.display().to_string(),
        "ir": ir_dir.display().to_string(),
        "pack_hash": built.pack_hash,
        "pack_bytes": built.bytes.len(),
        "diagnostics": {"error": e, "warning": w, "info": i},
        "export_ms": (export_ms * 10.0).round() / 10.0,
        "compile_ms": (compile_ms * 10.0).round() / 10.0,
    });
    println!("{summary}");
    if e > 0 {
        return Err((1, format!("{e} error diagnostic(s); see {}", coverage.display())));
    }
    Ok(())
}

// @spec CAP-01#6
fn open_cmd(args: &[String], full: bool) -> Res {
    let [path] = args else { return Err(usage_err("expected exactly one pack path")) };
    let t0 = Instant::now();
    let pack = Pack::open(path).map_err(|e| (1, e.to_string()))?;
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut verify_ms = None;
    if full {
        let t1 = Instant::now();
        pack.verify().map_err(|e| (1, e.to_string()))?;
        verify_ms = Some(t1.elapsed().as_secs_f64() * 1000.0);
    }
    let h = pack.header();
    let out = serde_json::json!({
        "pack_hash": pack.pack_hash(),
        "pack_bytes": pack.byte_len(),
        "game_version": h.game_version,
        "fork_commit": h.fork_commit,
        "exporter_version": h.exporter_version,
        "compiler_version": h.compiler_version,
        "tree_versions": h.tree_versions,
        "sections": h.sections.iter().map(|s| serde_json::json!({"name": s.name, "bytes": s.len})).collect::<Vec<_>>(),
        "verified": full,
        "open_ms": open_ms,
        "verify_ms": verify_ms,
    });
    println!("{out}");
    Ok(())
}

// @spec CAP-01#12.1
fn selftest() -> Res {
    let mut failed = 0;
    let mut check = |name: &str, ok: bool| {
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            failed += 1;
        }
    };
    check("strip markup", pob2_data::strip_markup("+100 to [Spirit|Spirit]") == "+100 to Spirit");
    check("hex", pob2_data::format::hex(&[0, 255]) == "00ff");
    check("sha256 abc", pob2_data::format::hex(&pob2_data::format::sha256(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let dir = std::env::temp_dir().join(format!("pob2-pack-selftest-{}", std::process::id()));
    let ok = pob2_pack_selftest_ir(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    check("synthetic IR compiles, is deterministic and loads", ok);
    if failed == 0 {
        println!("selftest: all passed");
        Ok(())
    } else {
        Err((1, format!("selftest: {failed} failed")))
    }
}

// @spec CAP-01#12.1
fn pob2_pack_selftest_ir(dir: &Path) -> bool {
    if pob2_pack::testkit::write_synthetic_ir(dir).is_err() {
        return false;
    }
    let (Ok(a), Ok(b)) = (pob2_pack::build_from_ir_dir(dir), pob2_pack::build_from_ir_dir(dir)) else { return false };
    let Ok(pack) = Pack::from_bytes(a.bytes.clone()) else { return false };
    a.bytes == b.bytes && pack.pack_hash() == a.pack_hash && pack.gem("Metadata/Items/Gems/SkillGemTest").is_some() && pack.verify().is_ok()
}
