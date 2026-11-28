//! `pob2-parity` — CAP-12 parity gate runner. Writes a `pob2-parity/1` report and exits 0 only on
//! a green, schema-valid verdict (1 red, 2 usage/setup error). `pob2-parity --help` for flags.

use pob2_parity::{run, Options};
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "\
usage: pob2-parity --phase N --corpus fixtures/corpus.json --snapshots fixtures/snapshots
                   --pack packs/poe2-0_5.pack [--out packs/phaseN.parity.json] [--threads N] [--compact]

Runs the Rust engine against the frozen oracle snapshots for every corpus entry gating at phase N
(CAP-12 §6.3, §7, §9), checks determinism (2 serial runs, N concurrent runs) and the coverage gate,
writes the pob2-parity/1 report to --out (stdout when omitted) and prints a one-line summary on
stderr. Exit 0 = green and schema-valid; 1 = red; 2 = usage or setup error.
";

// @spec CAP-12#11
fn main() {
    std::process::exit(real_main(std::env::args().skip(1).collect()));
}

// @spec CAP-12#11
fn real_main(argv: Vec<String>) -> i32 {
    let mut phase = None;
    let (mut corpus, mut snapshots, mut pack, mut out) = (None, None, None, None);
    let mut threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(2, 8);
    let mut compact = false;
    let mut it = argv.into_iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        let r: Result<(), String> = (|| {
            match a.as_str() {
                "--phase" => phase = Some(val("--phase")?.parse::<u32>().map_err(|_| "--phase needs a number")?),
                "--corpus" => corpus = Some(PathBuf::from(val("--corpus")?)),
                "--snapshots" => snapshots = Some(PathBuf::from(val("--snapshots")?)),
                "--pack" => pack = Some(PathBuf::from(val("--pack")?)),
                "--out" => out = Some(PathBuf::from(val("--out")?)),
                "--threads" => threads = val("--threads")?.parse::<usize>().map_err(|_| "--threads needs a number")?,
                "--compact" => compact = true,
                "--help" | "-h" => return Err(String::new()),
                other => return Err(format!("unknown argument {other}")),
            }
            Ok(())
        })();
        match r {
            Ok(()) => {}
            Err(e) if e.is_empty() => {
                print!("{USAGE}");
                return 0;
            }
            Err(e) => {
                eprintln!("pob2-parity: {e}\n\n{USAGE}");
                return 2;
            }
        }
    }
    let (Some(phase), Some(corpus), Some(snapshots), Some(pack)) = (phase, corpus, snapshots, pack) else {
        eprintln!("pob2-parity: --phase, --corpus, --snapshots and --pack are required\n\n{USAGE}");
        return 2;
    };
    if phase != 0 {
        eprintln!("pob2-parity: only the Phase 0 gate is implemented (got --phase {phase})");
        return 2;
    }
    let o = Options { phase, corpus, snapshots, pack, threads };
    let res = match run(&o) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("pob2-parity: {e}");
            return 2;
        }
    };
    let mut text = if compact { serde_json::to_string(&res.json) } else { serde_json::to_string_pretty(&res.json) }.unwrap_or_default();
    text.push('\n');
    match &out {
        Some(p) => {
            if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = std::fs::write(p, &text) {
                eprintln!("pob2-parity: cannot write {}: {e}", p.display());
                return 2;
            }
        }
        None => {
            let _ = std::io::stdout().write_all(text.as_bytes());
        }
    }
    let summary = serde_json::json!({
        "verdict": res.json["verdict"],
        "valid": res.validation.is_ok(),
        "validation_errors": res.validation.as_ref().err(),
        "entries": res.report.entries.len(),
        "out": out.as_ref().map(|p| p.display().to_string()),
    });
    eprintln!("{summary}");
    if res.green() {
        0
    } else {
        1
    }
}
