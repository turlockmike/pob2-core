//! pob2-trace — enforce Code -> Test -> Spec -> Design traceability (docs/specs/README.md §5.8).

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "pob2-trace — traceability linter (docs/specs/README.md §5.8)

USAGE
  pob2-trace [--root DIR] [--report PATH] [--json]

  --root DIR     repository root (default: .)
  --report PATH  write the JSON traceability matrix to PATH
  --json         print the JSON matrix to stdout instead of diagnostics + summary
  -h, --help     show this help

Rules: R1 design<->spec, R2 valid @spec anchors, R3 code tagged, R4 tests tagged,
R5 every code anchor also cited by a test; E0 unreadable/unparsable source.
Exit status: 0 clean, 1 violations, 2 usage or I/O error.";

/// Parsed command line.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    root: PathBuf,
    report: Option<PathBuf>,
    json: bool,
    help: bool,
}

/// Parse `--root`, `--report`, `--json`, `--help`.
// @spec README#5.8
fn parse_args(argv: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut a = Args { root: PathBuf::from("."), ..Args::default() };
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--root" => a.root = it.next().ok_or("--root needs a directory")?.into(),
            "--report" => a.report = Some(it.next().ok_or("--report needs a path")?.into()),
            "--json" => a.json = true,
            "-h" | "--help" => a.help = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(a)
}

// @spec README#5.8, README#5.3
fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("pob2-trace: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if !args.root.join(pob2_trace::spec::DESIGN_PATH).is_file() && !args.root.join("crates").is_dir() {
        eprintln!("pob2-trace: {} does not look like the pob2-core repository root", args.root.display());
        return ExitCode::from(2);
    }
    let analysis = pob2_trace::analyze(&args.root);
    let matrix = pob2_trace::report::to_json(&analysis);
    let pretty = serde_json::to_string_pretty(&matrix).expect("JSON values always serialize") + "\n";
    if let Some(path) = &args.report {
        if let Err(e) = std::fs::write(path, &pretty) {
            eprintln!("pob2-trace: cannot write report {}: {e}", path.display());
            return ExitCode::from(2);
        }
    }
    if args.json {
        print!("{pretty}");
    } else {
        for v in &analysis.violations {
            println!("{v}");
        }
        if !analysis.violations.is_empty() {
            println!();
        }
        print!("{}", pob2_trace::report::summary(&analysis));
        if let Some(path) = &args.report {
            println!("report: {}", path.display());
        }
    }
    if analysis.is_clean() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec README#5.8
    #[test]
    fn parses_flags_and_rejects_unknown() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let a = parse_args(s(&["--root", "/r", "--report", "out.json", "--json"])).expect("ok");
        assert_eq!(a, Args { root: "/r".into(), report: Some("out.json".into()), json: true, help: false });
        assert_eq!(parse_args(s(&[])).expect("ok").root, PathBuf::from("."));
        assert!(parse_args(s(&["--help"])).expect("ok").help);
        assert!(parse_args(s(&["--root"])).is_err());
        assert!(parse_args(s(&["--bogus"])).is_err());
    }
}
