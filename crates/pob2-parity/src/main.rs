//! `pob2-parity` — CAP-12 parity gate runner. Writes a `pob2-parity/1` report and exits 0 only on
//! a green, schema-valid verdict (1 red, 2 usage/setup error). `pob2-parity --help` for flags.

use pob2_parity::{run, Options};
use std::io::Write;
use std::path::PathBuf;

const USAGE: &str = "\
usage: pob2-parity --phase N --corpus fixtures/corpus.json --snapshots fixtures/snapshots
                   --pack packs/poe2-0_5.pack [--out packs/phaseN.parity.json] [--threads N]
                   [--adversarial fixtures/adversarial/phase1_adversarial.oracle.json]
                   [--adversarial2 fixtures/adversarial/phase2_adversarial.oracle.json]
                   [--adversarial3 fixtures/adversarial/phase3_adversarial.oracle.json]
                   [--adversarial4 fixtures/adversarial/phase4_adversarial.oracle.json]
                   [--templates4 fixtures/adversarial/phase4_templates.oracle.json]
                   [--adversarial5 fixtures/adversarial/phase5_adversarial.oracle.json]
                   [--adversarial6 fixtures/adversarial/phase6_adversarial.oracle.json] [--compact]

Runs the Rust engine against the frozen oracle snapshots for every corpus entry gating at phase N
(CAP-12 §6.3, §7, §9), checks determinism (2 serial runs, N concurrent runs) and the coverage gate,
writes the pob2-parity/1 report to --out (stdout when omitted) and prints a one-line summary on
stderr. Exit 0 = green and schema-valid; 1 = red; 2 = usage or setup error.

Phases: 0 = structural queries (info, groups). 1 = Phase 0 plus every gating entry's
<id>.phase1.oracle.json probe and every adversarial variant (default: adversarial/ beside the
corpus, when present) evaluated end to end: player pools / defence, tree, equipment. Phase 1
loads parser-rules.json / config-rules.json from the pack (schema 2) or from beside it. 2 = Phase 1 plus the main-skill
offence / ailment outputs of every Phase 2 oracle build (corpus <id>.phase2.oracle.json snapshots and
the --adversarial2 file, default adversarial/ beside the corpus) for every variant and evaluated group,
at float rel 1e-9 (equal = exact), with a determinism check of their canonical facts. 3 = Phase 2
plus the buff / curse / mark / charge / flask / regeneration / Spirit-Mana-Life reservation outputs
and per-group reservation of every Phase 3 oracle build (corpus <id>.phase3.oracle.json snapshots and
the --adversarial3 file, default adversarial/ beside the corpus) for every variant and evaluated group,
at float rel 1e-9 (equal = exact), with a determinism check of their canonical facts. 4 = Phase 3
plus the minion / spectre / companion / totem actors and Infernal Legion derived actors of every
Phase 4 oracle build (corpus <id>.phase4.oracle.json snapshots and the --adversarial4 file, default
adversarial/phase4_adversarial.oracle.json beside the corpus) for every variant and evaluated group,
and the CAP-07 §10.4 template sweep (the --templates4 file, default
adversarial/phase4_templates.oracle.json beside the corpus: every minion / spectre / companion
template at every swept minion level), at float rel 1e-9 (equal = exact), with a determinism check
of the canonical facts of every case and swept template. 5 = Phase 4 plus Full DPS (every oracle
selection: totals, best-of ailments and sources, keyed SkillDPS rows; float rel 1e-9), every defence
estimation output (EHP, maximum hit; iterative rel 1e-6) and every breakdown anchor (value,
reconstruct, BASE / INC / MORE buckets; rows and source counts exact) of every Phase 5 oracle build
(corpus <id>.phase5.oracle.json snapshots and the --adversarial5 file, default
adversarial/phase5_adversarial.oracle.json beside the corpus) for every variant, with a determinism
check of their canonical facts and a 1- vs 4-thread Full DPS bit-identity check. 6 = Phase 5 plus
every op of every Phase 6 oracle unit (corpus <id>.phase6.oracle.json snapshots and the --adversarial6
file, default adversarial/phase6_adversarial.oracle.json beside the corpus) replayed on a base snapshot
of the unit's setup: what-if overlays (debug_verify) and request errors, candidate selection and the
Patch-0002 cache keys, Node Power, the Full Power Report and the anoint / support / item / rune /
config upgrade sweeps (float rel 1e-9, iterative rel 1e-6 for EHP selectors; counts, ids, keys,
ranked order and error codes exact), the same queries through the RPC dispatcher (whatif with the
Scorecard and Red Flags, hover_delta, nodepower, heatmap, upgrade, search), a determinism check of
the bounded ops and RPC facts (2 serial + N concurrent runs) and a 1- vs 4-thread sweep
byte-identity check.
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
    let mut adversarial = None;
    let mut adversarial2 = None;
    let mut adversarial3 = None;
    let mut adversarial4 = None;
    let mut templates4 = None;
    let mut adversarial5 = None;
    let mut adversarial6 = None;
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
                "--adversarial" => adversarial = Some(PathBuf::from(val("--adversarial")?)),
                "--adversarial2" => adversarial2 = Some(PathBuf::from(val("--adversarial2")?)),
                "--adversarial3" => adversarial3 = Some(PathBuf::from(val("--adversarial3")?)),
                "--adversarial4" => adversarial4 = Some(PathBuf::from(val("--adversarial4")?)),
                "--templates4" => templates4 = Some(PathBuf::from(val("--templates4")?)),
                "--adversarial5" => adversarial5 = Some(PathBuf::from(val("--adversarial5")?)),
                "--adversarial6" => adversarial6 = Some(PathBuf::from(val("--adversarial6")?)),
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
    if phase > pob2_parity::MAX_PHASE {
        eprintln!("pob2-parity: only the Phase 0..={} gates are implemented (got --phase {phase})", pob2_parity::MAX_PHASE);
        return 2;
    }
    let o = Options { phase, corpus, snapshots, pack, threads, adversarial, adversarial2, adversarial3, adversarial4, templates4, adversarial5, adversarial6 };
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
