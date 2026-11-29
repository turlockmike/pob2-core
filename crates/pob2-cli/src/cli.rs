//! `pob2` argument parsing and one-shot commands (CAP-11 §6). Output: one UTF-8 JSON object per
//! invocation on stdout (`--pretty` to indent) with `wall_ms`; exit 0 success, 1 structured error
//! (`{"error": {...}}` on stdout), 2 usage error (message on stderr).

use crate::discovery::{self, Chosen};
use crate::engine::{Engine, EngineOptions};
use crate::serve::{self, ServeOptions};
use pob2_data::{Diagnostic, Severity};
use pob2_sdk::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

pub const USAGE: &str = "\
pob2 — Path of Building 2 engine CLI (Phase 6)

usage:
  pob2 info BUILD | inspect BUILD | groups BUILD     one-shot queries (BUILD: file path or - for stdin)
  pob2 summary BUILD [--main G] [--config k=v]... [--preset mapping|boss|pinnacle|uber] [--weapon-set 1|2]
                     [--fulldps 4,8|all|none] [--fields a,b]
                                                     main skill offence / ailments, pools, attributes, defences
                                                     and resistances (CAP-11 §6.4); G = index or gem/label substring
  pob2 realism BUILD [--scenario single-boss|boss-adds|pack-clear] [--slam-interval S] [--slam-raw N]
                     [--pack-size N] [--main G] [--preset P] [--config k=v]... [--weapon-set 1|2]
                                                     Phase 10 PoE2 Realism Layer (CAP-08 §6.11): 4-Profile Survival
                                                     Matrix, Resource Economy / 0.5.5 Remnants, HitGeometry & Ailments
  pob2 breakdown BUILD STAT [--tree] [--actor player|minion] [--main G] [--preset P] [--config k=v]...
                                                     CAP-08 breakdown of one output (--tree: the full formula tree)
  pob2 export BUILD [--format xml|code|build]        re-export the build as PoB2 XML (default), a share code or
                                                     a GGG in-game Build Planner .build JSON (field `build`)
  pob2 whatif BUILD [--add IDS] [--remove IDS] [--anoint NODE] [--replace-item SLOT=FILE]...
                    [--config k=v]... [--stat S]... [--fulldps 4,8|all|saved|none] [--no-fulldps]
                    [--fast] [--scorecard] [--main G] [--preset P] [--weapon-set 1|2]
                                                     CAP-09 what-if: before / after / delta / pct of the stats
                                                     (IDS: comma-separated node ids or names; --replace-item
                                                     accepts PoB or PoE2 Ctrl+C clipboard item text;
                                                     --scorecard adds the 5-Dimension Scorecard; red flags
                                                     are always reported)
  pob2 search [BUILD] QUERY [--in nodes|gems|uniques|bases|runes|all] [--limit N]
                                                     search the pack (with BUILD: node hits carry alloc / dist)
  pob2 nodepower BUILD [--stat S] [--max-depth N] [--per-point] [--allocated] [--limit N] [--threads N]
                       [--shard I/N] [--ids A,B] [--type T,..] [--keyword K] [--fulldps 4,8|all|saved|none]
                       [--main G] [--preset P] [--config k=v]...
                                                     CAP-09 Node Power: one row per candidate node, ranked
                                                     (default stat: the offence/defence pair)
  pob2 power-report BUILD [--stat S] [--max-depth N] [--limit N] [--threads N] [--ids A,B]
                          [--fulldps ...] [--main G] [--preset P]
                                                     CAP-09 Power Report: Node Power plus pathValue, path and
                                                     cumulative path_steps per target
  pob2 upgrade BUILD --kind anoint|support|item|rune|config [--stat S] [--group G] [--slot S]
               [--item FILE]... [--rune NAME]... [--index N] [--ids A,B] [--sample N]
               [--var V] [--values a,b] [--limit N] [--threads N] [--scorecard]
                                                     CAP-09 upgrade sweep ranked by the delta of --stat
                                                     (default AllDPS); also `pob2 upgrade KIND BUILD`
  pob2 encyclopedia [QUERY...] [--topic ID] [--check-trap TEXT] [--status live|redesigned|1.0|poe1-only]
                    [--category C] [--limit N] [--json]
                                                     offline PoE2 0.5.5 mechanics encyclopedia (no pack needed):
                                                     ranked search, one topic, or a PoE1-trap check of a term or
                                                     statement (exit 3 when a trap is found); text output unless
                                                     --json (the `encyclopedia` RPC result)
  pob2 combo BUILD [--apl FILE] [--window 30] [--main G] [--preset P] [--fulldps 4,8|all|saved]
                                                     CAP-08 §6.10 Auto-Combo graph + APL timeline:
                                                     SustainedRotationDPS, BurstWindowDPS, per-skill uptime
                                                     and direct vs enabled DPS (--apl: DSL text file)
  pob2 optimize BUILD --kind links|respec [--group N] [--points K] [--stat S] [--no-gate]
                                                     CAP-09 §14 optimizers: best support links of group N
                                                     (Lineage / Spirit / Mana legal) or a K-point respec
                                                     (connected); default stat FullDPS
  pob2 config list [BUILD] [--section S] [--keyword K]
                                                     ConfigSchema options (with BUILD: relevant to that build)
  pob2 config get BUILD [--preset P] [--config k=v]...
                                                     current config values with input/default status and gate
  pob2 tree-layout [VERSION]                         passive tree geometry (default: the pack's latest tree)
  pob2 pack list | pack which                        discovered Data Packs / the pack that would be used
  pob2 schema [TYPE|METHOD]                          JSON Schema of the wire types
  pob2 serve [--stdio] [--socket PATH] [--http 127.0.0.1:PORT] [--allow-origin ORIGIN]...
             [--corpus DIR] [--report FILE] [--workers N]
                                                     persistent JSON-RPC server (stdio is the default)
  pob2 ui [BUILD...] [--corpus DIR] [--report FILE] [--no-open] [--port N] [--workers N]
                                                     Reference & Testing UI on a loopback port
  pob2 --selftest | --version | --help

global flags:
  --pack PATH                 Data Pack file or directory (else $POB2_PACK, ./packs, exe dir, data dirs)
  --pretty                    indent JSON output
  --diagnostics LEVEL         none | errors | warnings (default: errors+warnings) | full
  --workers N                 sweep worker threads (default: available cores; ping.workers)
";

/// `--diagnostics` level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagLevel {
    None,
    Errors,
    Warnings,
    Full,
}

impl DiagLevel {
    // @spec CAP-11#6.3
    fn keeps(self, s: Severity) -> bool {
        match self {
            DiagLevel::None => false,
            DiagLevel::Errors => s == Severity::Error,
            DiagLevel::Warnings => s != Severity::Info,
            DiagLevel::Full => true,
        }
    }
}

/// Parsed command line.
#[derive(Debug, Clone)]
pub struct Args {
    pub pos: Vec<String>,
    pub pack: Option<PathBuf>,
    pub pretty: bool,
    pub diagnostics: DiagLevel,
    pub stdio: bool,
    pub socket: Option<PathBuf>,
    pub http: Option<String>,
    pub allow_origin: Vec<String>,
    pub corpus: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub no_open: bool,
    pub port: Option<u16>,
    /// `--config k=v` (repeatable), in order.
    pub config: Vec<(String, String)>,
    pub preset: Option<String>,
    pub weapon_set: Option<u8>,
    pub fields: Option<Vec<String>>,
    /// `--main G`: 1-based socket group index or gem / label substring.
    pub main: Option<String>,
    /// `--fulldps 4,8|all|none`: Full DPS groups of `summary`.
    pub fulldps: Option<String>,
    /// `breakdown --tree`.
    pub tree: bool,
    /// `breakdown --actor player|minion`.
    pub actor: Option<String>,
    /// `export --format xml|code`.
    pub format: Option<String>,
    /// `config list` filters.
    pub section: Option<String>,
    pub keyword: Option<String>,
    /// `whatif --add IDS` (repeatable, comma-separated).
    pub add: Vec<String>,
    /// `whatif --remove IDS` (repeatable, comma-separated).
    pub remove: Vec<String>,
    /// `whatif --anoint NODE`.
    pub anoint: Option<String>,
    /// `whatif --replace-item SLOT=FILE` (repeatable; accepts PoB or PoE2 Ctrl+C clipboard text).
    pub replace_items: Vec<(String, String)>,
    /// `whatif --stat S` (repeatable, comma-separated).
    pub stats: Vec<String>,
    /// `whatif --fast`.
    pub fast: bool,
    /// `whatif --no-fulldps`.
    pub no_fulldps: bool,
    /// `whatif --scorecard`.
    pub scorecard: bool,
    /// `search --in DOMAIN`.
    pub domain: Option<String>,
    /// `search` / sweep `--limit N`.
    pub limit: Option<u32>,
    /// `--workers N`: engine sweep thread pool (`serve`, `ui`, one-shot sweeps).
    pub workers: Option<u32>,
    /// Sweep `--threads N` (per request).
    pub threads: Option<u32>,
    /// `nodepower --max-depth N`.
    pub max_depth: Option<u32>,
    /// `nodepower --per-point`.
    pub per_point: bool,
    /// `nodepower --allocated`.
    pub allocated: bool,
    /// `nodepower --shard I/N`.
    pub shard: Option<[u32; 2]>,
    /// `--ids A,B` (node ids or names).
    pub ids: Vec<String>,
    /// `nodepower --type T` (repeatable, comma-separated).
    pub node_types: Vec<String>,
    /// `upgrade --kind K`.
    pub kind: Option<String>,
    /// `upgrade --group G`.
    pub group: Option<u32>,
    /// `upgrade --slot S`.
    pub slot: Option<String>,
    /// `upgrade --item FILE` (repeatable).
    pub items: Vec<PathBuf>,
    /// `upgrade --rune NAME` (repeatable).
    pub runes: Vec<String>,
    /// `upgrade --index N` (1-based rune socket).
    pub index: Option<u32>,
    /// `upgrade --sample N` (anoint pool sample).
    pub sample: Option<u32>,
    /// `upgrade --var V` (config sweep).
    pub var: Option<String>,
    /// `upgrade --values a,b` (config sweep values).
    pub values: Vec<String>,
    /// `encyclopedia --topic ID`.
    pub topic: Option<String>,
    /// `encyclopedia --check-trap TEXT`.
    pub check_trap: Option<String>,
    /// `encyclopedia --status S`.
    pub status: Option<String>,
    /// `encyclopedia --category C`.
    pub category: Option<String>,
    /// `encyclopedia --json`: the RPC result instead of text.
    pub json: bool,
    /// `realism --scenario single-boss|boss-adds|pack-clear`.
    pub scenario: Option<String>,
    /// `realism --pack-size N`.
    pub pack_size: Option<u32>,
    /// `realism --slam-interval S`.
    pub slam_interval: Option<f64>,
    /// `realism --slam-raw N`.
    pub slam_raw: Option<f64>,
    /// `combo --apl FILE` (APL DSL text).
    pub apl: Option<PathBuf>,
    /// `combo --window S` (fight window, seconds).
    pub window: Option<f64>,
    /// `optimize --points K` (respec).
    pub points: Option<u32>,
    /// `optimize --no-gate` (allow results that raise a Red Flag).
    pub no_gate: bool,
    pub help: bool,
    pub version: bool,
    pub selftest: bool,
}

/// Parse arguments (without argv\[0\]).
// @spec CAP-11#6.2, CAP-11#6.3
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        pos: Vec::new(),
        pack: None,
        pretty: false,
        diagnostics: DiagLevel::Warnings,
        stdio: false,
        socket: None,
        http: None,
        allow_origin: Vec::new(),
        corpus: None,
        report: None,
        no_open: false,
        port: None,
        config: Vec::new(),
        preset: None,
        weapon_set: None,
        fields: None,
        main: None,
        fulldps: None,
        tree: false,
        actor: None,
        format: None,
        section: None,
        keyword: None,
        add: Vec::new(),
        remove: Vec::new(),
        anoint: None,
        replace_items: Vec::new(),
        stats: Vec::new(),
        fast: false,
        no_fulldps: false,
        scorecard: false,
        domain: None,
        limit: None,
        workers: None,
        threads: None,
        max_depth: None,
        per_point: false,
        allocated: false,
        shard: None,
        ids: Vec::new(),
        node_types: Vec::new(),
        kind: None,
        group: None,
        slot: None,
        items: Vec::new(),
        runes: Vec::new(),
        index: None,
        sample: None,
        var: None,
        values: Vec::new(),
        topic: None,
        check_trap: None,
        status: None,
        category: None,
        json: false,
        scenario: None,
        pack_size: None,
        slam_interval: None,
        slam_raw: None,
        apl: None,
        window: None,
        points: None,
        no_gate: false,
        help: false,
        version: false,
        selftest: false,
    };
    let mut it = argv.iter().cloned();
    while let Some(arg) = it.next() {
        if arg == "--" {
            a.pos.extend(it.by_ref());
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            a.pos.push(arg);
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline.clone().or_else(|| it.next()).ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--pack" => a.pack = Some(PathBuf::from(value("--pack")?)),
            "--pretty" => a.pretty = true,
            "--diagnostics" => {
                a.diagnostics = match value("--diagnostics")?.as_str() {
                    "none" => DiagLevel::None,
                    "errors" => DiagLevel::Errors,
                    "warnings" => DiagLevel::Warnings,
                    "full" => DiagLevel::Full,
                    other => return Err(format!("--diagnostics {other}: expected none, errors, warnings or full")),
                }
            }
            "--stdio" => a.stdio = true,
            "--socket" => a.socket = Some(PathBuf::from(value("--socket")?)),
            "--http" => a.http = Some(value("--http")?),
            "--allow-origin" => {
                let o = value("--allow-origin")?;
                if o == "*" || o.contains('*') {
                    return Err("--allow-origin takes an exact origin; wildcards are not allowed".into());
                }
                a.allow_origin.push(o.trim_end_matches('/').to_owned());
            }
            "--corpus" => a.corpus = Some(PathBuf::from(value("--corpus")?)),
            "--report" => a.report = Some(PathBuf::from(value("--report")?)),
            "--no-open" => a.no_open = true,
            "--port" => a.port = Some(value("--port")?.parse().map_err(|_| "--port needs a number 0-65535".to_owned())?),
            "--config" => {
                let kv = value("--config")?;
                match kv.split_once('=') {
                    Some((k, v)) if !k.is_empty() => a.config.push((k.to_owned(), v.to_owned())),
                    _ => return Err(format!("--config {kv}: expected k=v")),
                }
            }
            "--preset" => a.preset = Some(value("--preset")?),
            "--weapon-set" => {
                a.weapon_set = match value("--weapon-set")?.as_str() {
                    "1" => Some(1),
                    "2" => Some(2),
                    other => return Err(format!("--weapon-set {other}: expected 1 or 2")),
                }
            }
            "--main" => a.main = Some(value("--main")?),
            "--fulldps" => a.fulldps = Some(value("--fulldps")?),
            "--tree" => a.tree = true,
            "--actor" => a.actor = Some(value("--actor")?),
            "--format" => {
                a.format = match value("--format")?.as_str() {
                    f @ ("xml" | "code" | "build") => Some(f.to_owned()),
                    other => return Err(format!("--format {other}: expected xml, code or build")),
                }
            }
            "--section" => a.section = Some(value("--section")?),
            "--keyword" => a.keyword = Some(value("--keyword")?),
            "--add" => a.add.extend(list(&value("--add")?)),
            "--remove" => a.remove.extend(list(&value("--remove")?)),
            "--anoint" => a.anoint = Some(value("--anoint")?),
            "--replace-item" => {
                let sv = value("--replace-item")?;
                match sv.split_once('=') {
                    Some((slot, src)) if !slot.trim().is_empty() && !src.trim().is_empty() => {
                        a.replace_items.push((slot.trim().to_owned(), src.to_owned()));
                    }
                    _ => return Err(format!("--replace-item {sv}: expected SLOT=FILE")),
                }
            }
            "--stat" => a.stats.extend(list(&value("--stat")?)),
            "--fast" => a.fast = true,
            "--no-fulldps" => a.no_fulldps = true,
            "--scorecard" => a.scorecard = true,
            "--in" => a.domain = Some(value("--in")?),
            "--limit" => a.limit = Some(value("--limit")?.parse().map_err(|_| "--limit needs a non-negative number".to_owned())?),
            "--workers" => a.workers = Some(positive(&value("--workers")?, "--workers")?),
            "--threads" => a.threads = Some(positive(&value("--threads")?, "--threads")?),
            "--max-depth" => a.max_depth = Some(value("--max-depth")?.parse().map_err(|_| "--max-depth needs a non-negative number".to_owned())?),
            "--per-point" => a.per_point = true,
            "--allocated" => a.allocated = true,
            "--shard" => {
                let v = value("--shard")?;
                let parsed = v.split_once('/').and_then(|(i, n)| Some([i.trim().parse::<u32>().ok()?, n.trim().parse::<u32>().ok()?]));
                match parsed {
                    Some([i, n]) if n > 0 && i < n => a.shard = Some([i, n]),
                    _ => return Err(format!("--shard {v}: expected I/N with 0 <= I < N")),
                }
            }
            "--ids" => a.ids.extend(list(&value("--ids")?)),
            "--type" => a.node_types.extend(list(&value("--type")?)),
            "--kind" => {
                let k = value("--kind")?;
                if !UPGRADE_KINDS.contains(&k.as_str()) && !OPTIMIZE_KINDS.contains(&k.as_str()) {
                    return Err(format!("--kind {k}: expected one of {}, {}", UPGRADE_KINDS.join(", "), OPTIMIZE_KINDS.join(", ")));
                }
                a.kind = Some(k);
            }
            "--group" => a.group = Some(positive(&value("--group")?, "--group")?),
            "--slot" => a.slot = Some(value("--slot")?),
            "--apl" => a.apl = Some(PathBuf::from(value("--apl")?)),
            "--window" => {
                let v = value("--window")?;
                a.window = Some(v.trim().parse::<f64>().ok().filter(|w| *w > 0.0).ok_or_else(|| format!("--window needs a positive number of seconds, got {v:?}"))?);
            }
            "--points" => a.points = Some(positive(&value("--points")?, "--points")?),
            "--no-gate" => a.no_gate = true,
            "--item" => a.items.push(PathBuf::from(value("--item")?)),
            "--rune" => a.runes.push(value("--rune")?),
            "--index" => a.index = Some(positive(&value("--index")?, "--index")?),
            "--sample" => a.sample = Some(positive(&value("--sample")?, "--sample")?),
            "--var" => a.var = Some(value("--var")?),
            "--values" => a.values.extend(list(&value("--values")?)),
            "--topic" => a.topic = Some(value("--topic")?),
            "--check-trap" | "--check" => a.check_trap = Some(value("--check-trap")?),
            "--status" => a.status = Some(value("--status")?),
            "--category" => a.category = Some(value("--category")?),
            "--json" => a.json = true,
            "--scenario" => a.scenario = Some(value("--scenario")?),
            "--pack-size" => a.pack_size = Some(positive(&value("--pack-size")?, "--pack-size")?),
            "--slam-interval" => {
                let s = value("--slam-interval")?;
                let n: f64 = s.parse().map_err(|_| format!("--slam-interval {s}: expected positive number"))?;
                if !n.is_finite() || n <= 0.0 {
                    return Err(format!("--slam-interval {s}: expected positive number"));
                }
                a.slam_interval = Some(n);
            }
            "--slam-raw" => {
                let s = value("--slam-raw")?;
                let n: f64 = s.parse().map_err(|_| format!("--slam-raw {s}: expected positive number"))?;
                if !n.is_finite() || n <= 0.0 {
                    return Err(format!("--slam-raw {s}: expected positive number"));
                }
                a.slam_raw = Some(n);
            }
            "--fields" => a.fields = Some(value("--fields")?.split(',').map(str::trim).filter(|f| !f.is_empty()).map(str::to_owned).collect()),
            "--help" | "-h" => a.help = true,
            "--version" | "-V" => a.version = true,
            "--selftest" => a.selftest = true,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(a)
}

/// A flag value that must be an integer >= 1.
// @spec CAP-11#6.2, CAP-11#6.3
fn positive(v: &str, name: &str) -> Result<u32, String> {
    match v.trim().parse::<u32>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("{name} needs an integer >= 1, got {v:?}")),
    }
}

/// The trimmed, non-empty items of a comma-separated flag value.
// @spec CAP-11#6.2
fn list(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned)
}

/// Process outcome: exit code (stdout/stderr already written).
// @spec CAP-11#6.2, CAP-11#6.3
pub fn run(argv: &[String], started: Instant) -> i32 {
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => return usage(&e),
    };
    if args.help {
        print!("{USAGE}");
        return exit::SUCCESS;
    }
    if args.version {
        let d = discovery::discover(args.pack.as_deref());
        let v = VersionInfo::current(d.chosen.as_ref().map(|c| c.pack.pack_hash().to_owned()));
        return emit(&serde_json::to_value(v).unwrap_or_default(), &args, exit::SUCCESS);
    }
    if args.selftest {
        return selftest(&args, started);
    }
    let Some(cmd) = args.pos.first().cloned() else { return usage("missing command") };
    match cmd.as_str() {
        "info" | "inspect" | "groups" => build_query(&cmd, &args, started),
        "summary" => summary_cmd(&args, started),
        "realism" => realism_cmd(&args, started),
        "breakdown" => breakdown_cmd(&args, started),
        "export" => export_cmd(&args, started),
        "whatif" => whatif_cmd(&args, started),
        "search" => search_cmd(&args, started),
        "encyclopedia" | "encyc" => encyclopedia_cmd(&args, started),
        "nodepower" => sweep_cmd("nodepower", &args, started),
        "power-report" => sweep_cmd("power-report", &args, started),
        "upgrade" => upgrade_cmd(&args, started),
        "combo" => phase10_cmd("combo", &args, started),
        "optimize" => phase10_cmd("optimize", &args, started),
        "config" => config_cmd(&args, started),
        "tree-layout" => tree_layout_cmd(&args, started),
        "pack" => pack_cmd(&args, started),
        "schema" => schema_cmd(&args, started),
        "serve" => serve_cmd(&args, started),
        "ui" => ui_cmd(&args, started),
        "help" => {
            print!("{USAGE}");
            exit::SUCCESS
        }
        other => usage(&format!("unknown command {other}")),
    }
}

// @spec CAP-11#6.3
fn usage(msg: &str) -> i32 {
    eprintln!("pob2: {msg}\n\n{USAGE}");
    exit::USAGE
}

/// Usage error about an argument's value (no usage dump).
// @spec CAP-11#6.3
fn bad_input(msg: &str) -> i32 {
    eprintln!("pob2: {msg}");
    exit::USAGE
}

// @spec CAP-11#6.3
fn wall_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// Apply `--diagnostics` to the top-level `diagnostics` list of a result object.
// @spec CAP-11#6.3
pub fn filter_diagnostics(v: &mut Value, level: DiagLevel) {
    if let Some(Value::Array(list)) = v.get_mut("diagnostics") {
        list.retain(|d| serde_json::from_value::<Diagnostic>(d.clone()).map(|d| level.keeps(d.severity)).unwrap_or(true));
    }
}

// @spec CAP-11#6.3
fn emit(v: &Value, args: &Args, code: i32) -> i32 {
    let mut v = v.clone();
    filter_diagnostics(&mut v, args.diagnostics);
    let mut s = if args.pretty { serde_json::to_string_pretty(&v).unwrap_or_default() } else { serde_json::to_string(&v).unwrap_or_default() };
    s.push('\n');
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
    code
}

// @spec CAP-11#6.3
fn emit_result<T: serde::Serialize>(r: Result<T, ErrorObject>, args: &Args, started: Instant) -> i32 {
    let code = cli_exit_code(&r);
    emit(&cli_envelope(&r, wall_ms(started)), args, code)
}

// @spec CAP-11#10.3
fn discover(args: &Args) -> Result<Chosen, ErrorObject> {
    let mut d = discovery::discover(args.pack.as_deref());
    d.chosen.take().ok_or_else(|| d.not_found_error())
}

// @spec CAP-11#6.1
fn read_build(path: &str) -> Result<String, String> {
    if path == "." {
        return Err("BUILD '.' needs a running server (--socket forwarding is not implemented in this build)".into());
    }
    if path == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).map_err(|e| format!("cannot read stdin: {e}"))?;
        return Ok(s);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read BUILD file {path}: {e}"))?;
    String::from_utf8(bytes).map_err(|_| format!("BUILD file {path} is not UTF-8"))
}

// @spec CAP-11#6.2
fn build_query(cmd: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{cmd} needs exactly one BUILD")) };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        if cmd == "inspect" {
            // Through the engine: item lines, parse status and computed values need the rules.
            let engine = engine_for(args, started)?;
            engine.load(&text, None)?;
            let mut v = engine.call("inspect", json!({}))?;
            if let Value::Object(m) = &mut v {
                m.remove("build_id");
                m.remove("snapshot_id");
            }
            return Ok(v);
        }
        let chosen = discover(args)?;
        let pack = &chosen.pack;
        let t0 = Instant::now();
        let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let hash = Some(pack.pack_hash());
        let v = match cmd {
            "info" => serde_json::to_value(build::info_in(&doc, Identity::default(), load_ms, pack)),
            _ => serde_json::to_value(build::groups(&doc, Identity::default(), hash)),
        };
        v.map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))
    })();
    emit_result(r, args, started)
}

/// Summary params of the `summary` command flags.
// @spec CAP-11#6.2, CAP-11#6.4, CAP-10#6.7
pub fn summary_params(args: &Args) -> SummaryParams {
    let config: std::collections::BTreeMap<String, Value> = args
        .config
        .iter()
        .map(|(k, v)| {
            let jv = match crate::calc::coerce_config(v) {
                pob2_model::ConfigValue::Bool(b) => json!(b),
                pob2_model::ConfigValue::Number(n) => json!(n),
                pob2_model::ConfigValue::String(s) => json!(s),
            };
            (k.clone(), jv)
        })
        .collect();
    let main = args.main.as_ref().map(|m| m.trim().parse::<u64>().map(|n| json!(n)).unwrap_or_else(|_| json!(m)));
    let fulldps = args.fulldps.as_ref().map(|f| match f.as_str() {
        "all" | "none" => json!(f),
        list => json!(list.split(',').map(str::trim).filter(|x| !x.is_empty()).map(|x| x.parse::<u64>().map(|n| json!(n)).unwrap_or_else(|_| json!(x))).collect::<Vec<_>>()),
    });
    SummaryParams {
        config: (!config.is_empty()).then_some(config),
        preset: args.preset.clone(),
        weapon_set: args.weapon_set,
        fields: args.fields.clone(),
        main,
        fulldps,
        ..Default::default()
    }
}

/// `pob2 config list [BUILD]` / `pob2 config get BUILD` (CAP-11 §6.2): the ConfigSchema options
/// (filters `--section`, `--keyword`; with BUILD only options relevant to it) or the build's
/// current values under `--preset` / `--config`.
// @spec CAP-11#6.2, CAP-11#7.2, CAP-10#5
fn config_cmd(args: &Args, started: Instant) -> i32 {
    let (sub, build) = match args.pos.as_slice() {
        [_, sub] if sub == "list" => ("list", None),
        [_, sub, b] if sub == "list" || sub == "get" => (sub.as_str(), Some(b.clone())),
        _ => return usage("config needs list [BUILD] or get BUILD"),
    };
    let text = match build.as_deref().map(read_build) {
        Some(Err(e)) => return bad_input(&e),
        Some(Ok(t)) => Some(t),
        None => None,
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        if let Some(t) = &text {
            engine.load(t, None)?;
        }
        let mut v = if sub == "list" {
            let p = ConfigSchemaParams { section: args.section.clone(), keyword: args.keyword.clone() };
            let c = engine.calc()?;
            let doc = text.as_ref().map(|t| pob2_model::import(t, Some(engine.pack()), &Default::default())).transpose().map_err(|e| ErrorObject::from_import(&e))?;
            serde_json::to_value(crate::calc::config_schema(&c, &p, doc.as_ref(), engine.pack().pack_hash())).map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?
        } else {
            let sp = summary_params(args);
            engine.call("config_get", json!({ "preset": sp.preset, "config": sp.config }))?
        };
        if let Value::Object(m) = &mut v {
            m.remove("build_id");
            m.remove("snapshot_id");
        }
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 summary BUILD`: load into a one-shot engine and print the CAP-11 §6.4 summary.
// @spec CAP-11#6.2, CAP-11#6.4
fn summary_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("summary needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<SummaryResult, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let mut s = engine.summary_of(None, &summary_params(args))?;
        s.identity = Identity::default();
        Ok(s)
    })();
    emit_result(r, args, started)
}

/// `pob2 realism BUILD`: Phase 10 PoE2-Native Realism Layer (`CAP-08 §6.11`).
// @spec CAP-08#6.11, CAP-11#6.2
fn realism_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("realism needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let sp = summary_params(args);
        let params = json!({
            "main": sp.main,
            "preset": sp.preset,
            "config": sp.config,
            "weapon_set": sp.weapon_set,
            "scenario": args.scenario,
            "pack_size": args.pack_size,
            "slam_interval": args.slam_interval,
            "slam_raw": args.slam_raw,
        });
        let mut v = engine.call("realism", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// Drop the server-side build identity from a one-shot result.
// @spec CAP-11#6.3
fn strip_identity(v: &mut Value) {
    if let Value::Object(m) = v {
        m.remove("build_id");
        m.remove("snapshot_id");
    }
}

/// `pob2 breakdown BUILD STAT`: the CAP-08 breakdown (`--tree`: `breakdown_tree`) of one output
/// under `--actor`, `--main`, `--preset` and `--config`.
// @spec CAP-11#6.2, CAP-11#5.3, CAP-08#4
fn breakdown_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build, stat] = args.pos.as_slice() else { return usage("breakdown needs BUILD and STAT") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let sp = summary_params(args);
        let params = json!({ "stat": stat, "actor": args.actor, "main": sp.main, "preset": sp.preset, "config": sp.config, "weapon_set": sp.weapon_set });
        let mut v = engine.call(if args.tree { "breakdown_tree" } else { "breakdown" }, params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 export BUILD [--format xml|code|build]`: the build re-exported (CAP-02 §7). `build`
/// (GGG Build Planner `.build` JSON) needs only the pack, so it is served here, not by the engine.
// @spec CAP-11#6.2, CAP-02#7
fn export_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("export needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        if args.format.as_deref() == Some("build") {
            let chosen = discover(args)?;
            let pack = &chosen.pack;
            let doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
            let (out, diagnostics) = pob2_model::ggg_build::export_with_diagnostics(&doc, pack);
            return Ok(json!({ "schema": "pob2/1", "pack_hash": pack.pack_hash(), "format": "build", "build": out, "diagnostics": diagnostics }));
        }
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let mut v = engine.call("export", json!({ "format": args.format.as_deref().unwrap_or("xml") }))?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// A node reference of a CLI value: a node id, else a name.
// @spec CAP-11#6.2, CAP-11#5.3
fn node_ref(s: &str) -> NodeRef {
    s.trim().parse::<u32>().map(NodeRef::Id).unwrap_or_else(|_| NodeRef::Text(s.trim().to_owned()))
}

/// Read a replacement item source: inline multiline item text, `-` (stdin), or a file path.
// @spec CAP-02#6.2, CAP-11#6.2
fn read_item_source(src: &str) -> Result<String, String> {
    if src.contains('\n') {
        return Ok(src.to_owned());
    }
    read_build(src)
}

/// `whatif` params of the `whatif` command flags: `--add` / `--remove` / `--anoint` /
/// `--replace-item` / `--config` compose into one CAP-09 overlay; `--main` / `--preset` /
/// `--weapon-set` / `--fulldps` select the base snapshot.
// @spec CAP-11#6.2, CAP-11#7.2, CAP-09#4, CAP-09#5
pub fn whatif_params(args: &Args) -> Result<WhatifParams, String> {
    let mut edits = Vec::new();
    if !args.add.is_empty() {
        edits.push(Edit::AddNodes { ids: args.add.iter().map(|s| node_ref(s)).collect(), mode: None });
    }
    if !args.remove.is_empty() {
        edits.push(Edit::RemoveNodes { ids: args.remove.iter().map(|s| node_ref(s)).collect() });
    }
    if let Some(n) = &args.anoint {
        edits.push(Edit::GrantPassive { notable: node_ref(n) });
    }
    for (slot, src) in &args.replace_items {
        edits.push(Edit::ReplaceItem { slot: slot.clone(), item: read_item_source(src)? });
    }
    if !args.items.is_empty() {
        let Some(slot) = args.slot.as_deref() else {
            return Err("whatif --item needs --slot SLOT (or use --replace-item SLOT=FILE)".into());
        };
        for p in &args.items {
            edits.push(Edit::ReplaceItem { slot: slot.to_owned(), item: read_item_source(&p.to_string_lossy())? });
        }
    }
    let sp = summary_params(args);
    if let Some(config) = sp.config.clone() {
        edits.push(Edit::SetConfig { config });
    }
    if edits.is_empty() {
        return Err("whatif needs at least one of --add, --remove, --anoint, --replace-item or --config".into());
    }
    let mut other = std::collections::BTreeMap::new();
    let mut fulldps = !(args.no_fulldps || args.fast);
    match args.fulldps.as_deref().map(str::trim) {
        None | Some("saved") => {}
        Some("none") => fulldps = false,
        Some(_) => {
            other.insert("fulldps_groups".to_owned(), sp.fulldps.clone().unwrap_or(Value::Null));
        }
    }
    for (k, v) in [("main", sp.main.clone()), ("preset", sp.preset.clone().map(Value::from)), ("weapon_set", sp.weapon_set.map(Value::from))] {
        if let Some(v) = v {
            other.insert(k.to_owned(), v);
        }
    }
    other.insert("scorecard".to_owned(), json!(args.scorecard));
    Ok(WhatifParams {
        edits: Some(edits),
        stats: (!args.stats.is_empty()).then(|| args.stats.clone()),
        fulldps: Some(fulldps),
        fast: args.fast.then_some(true),
        other,
        ..Default::default()
    })
}

/// `pob2 whatif BUILD …`: a CAP-09 what-if on a one-shot engine (no server).
// @spec CAP-11#6.2, CAP-11#7.2, CAP-09#5
fn whatif_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("whatif needs exactly one BUILD") };
    let p = match whatif_params(args) {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let params = serde_json::to_value(&p).map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;
        let mut v = engine.call("whatif", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `combo` / `optimize` params of the command flags.
// @spec CAP-08#6.10, CAP-09#14, CAP-11#6.2
pub fn phase10_params(method: &str, args: &Args) -> Result<Value, String> {
    let sp = summary_params(args);
    let mut v = json!({});
    for (k, x) in [("main", sp.main.clone()), ("preset", sp.preset.clone().map(Value::from)), ("weapon_set", sp.weapon_set.map(Value::from))] {
        if let Some(x) = x {
            v[k] = x;
        }
    }
    if let Some(c) = sp.config.clone() {
        v["config"] = json!(c);
    }
    if let Some(f) = args.fulldps.as_deref().map(str::trim).filter(|f| *f != "saved") {
        v["fulldps_groups"] = sp.fulldps.clone().unwrap_or_else(|| json!(f));
    }
    if method == "combo" {
        if let Some(path) = &args.apl {
            v["apl"] = json!(std::fs::read_to_string(path).map_err(|e| format!("--apl {}: {e}", path.display()))?);
        }
        if let Some(w) = args.window {
            v["window"] = json!(w);
        }
    } else {
        let kind = args.kind.as_deref().filter(|k| OPTIMIZE_KINDS.contains(k)).ok_or("optimize needs --kind links|respec")?;
        v["kind"] = json!(kind);
        if let Some(g) = args.group {
            v["group"] = json!(g);
        }
        if let Some(k) = args.points {
            v["points"] = json!(k);
        }
        if let Some(s) = args.stats.first() {
            v["stat"] = json!(s);
        }
        if args.no_gate {
            v["gate"] = json!(false);
        }
    }
    Ok(v)
}

/// `pob2 combo BUILD …` / `pob2 optimize BUILD …` on a one-shot engine.
// @spec CAP-08#6.10, CAP-09#14, CAP-11#6.2
fn phase10_cmd(method: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{method} needs exactly one BUILD")) };
    let params = match phase10_params(method, args) {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let mut v = engine.call(method, params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 search [BUILD] QUERY`: CAP-11 §8 search of the pack (BUILD annotates node hits).
// @spec CAP-11#6.2, CAP-11#8
fn search_cmd(args: &Args, started: Instant) -> i32 {
    let (build, query) = match args.pos.as_slice() {
        [_, q] => (None, q.clone()),
        [_, b, q] => (Some(b.clone()), q.clone()),
        _ => return usage("search needs [BUILD] QUERY"),
    };
    let text = match build.as_deref().map(read_build) {
        Some(Err(e)) => return bad_input(&e),
        Some(Ok(t)) => Some(t),
        None => None,
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        let mut params = json!({ "query": query, "in": args.domain, "limit": args.limit });
        if let Some(t) = &text {
            let info = engine.load(t, None)?;
            params["build"] = json!(info.identity.build_id);
        }
        engine.call("search", params)
    })();
    emit_result(r, args, started)
}

/// Exit status of `pob2 encyclopedia --check-trap` when the text relies on a PoE1 rule, a known
/// false claim or a PoE1-only mechanic.
pub const EXIT_TRAP_FOUND: i32 = 3;

/// The `encyclopedia` params of a `pob2 encyclopedia` command line (positional words = query).
// @spec CAP-11#6.2, CAP-11#7.2
pub fn encyclopedia_params(args: &Args) -> EncyclopediaParams {
    let words = args.pos.get(1..).unwrap_or_default().join(" ");
    EncyclopediaParams {
        query: (!words.trim().is_empty()).then_some(words),
        topic: args.topic.clone(),
        check_trap: args.check_trap.clone(),
        status: args.status.clone(),
        category: args.category.clone(),
        limit: args.limit,
    }
}

/// `pob2 encyclopedia`: offline PoE2 mechanics lookup through the same handler as the
/// `encyclopedia` RPC method (no pack, no engine).
// @spec CAP-11#6.2, CAP-11#7.2, CAP-11#6.3
fn encyclopedia_cmd(args: &Args, started: Instant) -> i32 {
    let r = encyclopedia(&encyclopedia_params(args));
    let trap = matches!(&r, Ok(EncyclopediaResult { ok: Some(false), .. }));
    if args.json {
        let code = emit_result(r, args, started);
        return if code == exit::SUCCESS && trap { EXIT_TRAP_FOUND } else { code };
    }
    match r {
        Ok(res) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(render_encyclopedia(&res).as_bytes());
            let _ = out.flush();
            if trap {
                EXIT_TRAP_FOUND
            } else {
                exit::SUCCESS
            }
        }
        Err(e) => {
            let hint = e.data.as_ref().and_then(|d| d.get("suggestions")).and_then(Value::as_array).filter(|a| !a.is_empty());
            match hint {
                Some(a) => eprintln!("pob2: {} (did you mean: {})", e.message, a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
                None => eprintln!("pob2: {}", e.message),
            }
            if e.code == ErrorCode::BadArgs {
                exit::USAGE
            } else {
                exit::STRUCTURED_ERROR
            }
        }
    }
}

/// Human-readable text of an `encyclopedia` result.
// @spec CAP-11#6.3
pub fn render_encyclopedia(r: &EncyclopediaResult) -> String {
    let mut s = String::new();
    if let Some(e) = &r.entry {
        s.push_str(&format!("{} [{}] — {} · {} · PoE2 {}\n  {}\n", e.title, e.id, e.category, e.status, e.patch, e.summary));
        if let Some(f) = &e.poe2_formula {
            s.push_str(&format!("  PoE2 formula: {f}\n"));
        }
        if let Some(d) = &e.poe1_difference {
            s.push_str(&format!("  PoE1 difference: {d}\n"));
        }
        if !e.engine_stats.is_empty() {
            s.push_str(&format!("  engine stats: {}\n", e.engine_stats.join(", ")));
        }
        for t in &e.traps {
            s.push_str(&format!("  PoE1 trap: \"{}\" -> {}\n", t.claim, t.correction));
        }
        if !e.aliases.is_empty() {
            s.push_str(&format!("  aliases: {}\n", e.aliases.join(", ")));
        }
        s.push_str(&format!("  sources (PoE2 {}): {}\n", e.patch, e.sources.join("; ")));
    }
    if let Some(traps) = &r.traps {
        if traps.is_empty() {
            s.push_str(&format!("OK: no PoE1 rule, known false claim or PoE1-only mechanic found (catalog PoE2 {}, verified {})\n", r.patch, r.verified));
        }
        for t in traps {
            s.push_str(&format!("{}\n", t.message));
            if !t.engine_stats.is_empty() {
                s.push_str(&format!("  engine stats: {}\n", t.engine_stats.join(", ")));
            }
            for c in &t.citations {
                s.push_str(&format!("  cite: {c}\n"));
            }
        }
    }
    if let Some(hits) = &r.results {
        if hits.is_empty() {
            s.push_str(&format!("no encyclopedia entries match {:?} (PoE2 {})\n", r.query, r.patch));
        }
        for h in hits {
            s.push_str(&format!("{:<28} {:<11} {:<14} {}\n", h.id, h.status.as_str(), h.category, h.title));
        }
        if let Some(total) = r.total.filter(|t| *t as usize > hits.len()) {
            s.push_str(&format!("({} of {total} shown; --limit 0 for all)\n", hits.len()));
        }
    }
    s
}

/// Base-snapshot members shared by the sweep commands: `--main`, `--preset`, `--config`,
/// `--weapon-set`, `--threads` and `--fulldps` (groups ⇒ `fulldps_groups`). Returns the
/// `fulldps` flag (`None` = the engine default for the stat).
// @spec CAP-11#6.2, CAP-09#5, CAP-09#8
fn sweep_base(args: &Args, other: &mut std::collections::BTreeMap<String, Value>) -> Option<bool> {
    let sp = summary_params(args);
    for (k, v) in [("main", sp.main.clone()), ("preset", sp.preset.clone().map(Value::from)), ("weapon_set", sp.weapon_set.map(Value::from)), ("config", sp.config.clone().map(|c| json!(c))), ("threads", args.threads.map(Value::from))] {
        if let Some(v) = v {
            other.insert(k.to_owned(), v);
        }
    }
    if args.no_fulldps || args.fast {
        return Some(false);
    }
    match args.fulldps.as_deref().map(str::trim) {
        None => None,
        Some("saved") => Some(true),
        Some("none") => Some(false),
        Some(_) => {
            other.insert("fulldps_groups".to_owned(), sp.fulldps.clone().unwrap_or(Value::Null));
            Some(true)
        }
    }
}

/// The single `--stat` of a sweep command.
// @spec CAP-11#6.2
fn single_stat(args: &Args) -> Result<Option<String>, String> {
    match args.stats.as_slice() {
        [] => Ok(None),
        [s] => Ok(Some(s.clone())),
        _ => Err("sweeps take one --stat".into()),
    }
}

/// Node ids of `--ids` (numbers only: sweep targets are node hashes).
// @spec CAP-11#6.2, CAP-09#7.1
fn sweep_ids(args: &Args) -> Result<Option<Vec<u32>>, String> {
    if args.ids.is_empty() {
        return Ok(None);
    }
    args.ids.iter().map(|s| s.parse::<u32>().map_err(|_| format!("--ids {s}: sweep targets are node ids"))).collect::<Result<Vec<_>, _>>().map(Some)
}

/// `nodepower` params of the `nodepower` / `power-report` command flags.
// @spec CAP-11#6.2, CAP-09#7.1, CAP-09#7.4
pub fn nodepower_params(cmd: &str, args: &Args) -> Result<NodePowerParams, String> {
    if args.limit == Some(0) {
        return Err("--limit needs an integer >= 1".into());
    }
    let mut other = std::collections::BTreeMap::new();
    let fulldps = sweep_base(args, &mut other);
    let filters = (!args.node_types.is_empty() || args.keyword.is_some()).then(|| NodePowerFilters {
        node_type: (!args.node_types.is_empty()).then(|| args.node_types.clone()),
        keyword: args.keyword.clone(),
        ..Default::default()
    });
    Ok(NodePowerParams {
        stat: single_stat(args)?,
        max_depth: args.max_depth,
        per_point: args.per_point.then_some(true),
        allocated: args.allocated.then_some(true),
        limit: args.limit,
        path: (cmd == "power-report").then_some(true),
        filters,
        ids: sweep_ids(args)?,
        shard: args.shard,
        fulldps,
        other,
        ..Default::default()
    })
}

/// `pob2 nodepower BUILD …` / `pob2 power-report BUILD …`: a CAP-09 sweep on a one-shot engine.
// @spec CAP-11#6.2, CAP-09#7.1, CAP-09#7.4, CAP-09#8
fn sweep_cmd(cmd: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{cmd} needs exactly one BUILD")) };
    let p = match nodepower_params(cmd, args) {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let params = serde_json::to_value(&p).map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;
        let mut v = engine.call("nodepower", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `upgrade` params of the `upgrade` command flags (`kind` from `--kind` or the positional
/// `upgrade KIND BUILD` form; `--item FILE` texts become item candidates).
// @spec CAP-11#6.2, CAP-09#9
pub fn upgrade_params(kind: &str, args: &Args, items: Vec<String>) -> Result<UpgradeParams, String> {
    if args.limit == Some(0) {
        return Err("--limit needs an integer >= 1".into());
    }
    let kind: UpgradeKind = serde_json::from_value(json!(kind)).map_err(|_| format!("upgrade kind {kind}: expected one of {}", UPGRADE_KINDS.join(", ")))?;
    let mut other = std::collections::BTreeMap::new();
    if let Some(f) = sweep_base(args, &mut other) {
        other.insert("fulldps".to_owned(), json!(f));
    }
    other.insert("scorecard".to_owned(), json!(args.scorecard));
    if !args.ids.is_empty() {
        other.insert("ids".to_owned(), json!(args.ids.iter().map(|s| node_ref(s)).collect::<Vec<_>>()));
    }
    for (k, v) in [("sample", args.sample.map(Value::from)), ("index", args.index.map(Value::from)), ("var", args.var.clone().map(Value::from))] {
        if let Some(v) = v {
            other.insert(k.to_owned(), v);
        }
    }
    if !args.values.is_empty() {
        let vals: Vec<Value> = args
            .values
            .iter()
            .map(|v| match crate::calc::coerce_config(v) {
                pob2_model::ConfigValue::Bool(b) => json!(b),
                pob2_model::ConfigValue::Number(n) => json!(n),
                pob2_model::ConfigValue::String(s) => json!(s),
            })
            .collect();
        other.insert("values".to_owned(), json!(vals));
    }
    let texts: Vec<UpgradeCandidateSpec> = match kind {
        UpgradeKind::Item => items.into_iter().map(UpgradeCandidateSpec::Text).collect(),
        UpgradeKind::Rune => args.runes.iter().cloned().map(UpgradeCandidateSpec::Text).collect(),
        _ => Vec::new(),
    };
    if matches!(kind, UpgradeKind::Item | UpgradeKind::Rune) && texts.is_empty() {
        return Err(format!("upgrade --kind {} needs {}", if kind == UpgradeKind::Item { "item" } else { "rune" }, if kind == UpgradeKind::Item { "--item FILE" } else { "--rune NAME" }));
    }
    Ok(UpgradeParams {
        kind: Some(kind),
        stat: single_stat(args)?,
        slot: args.slot.clone(),
        group: args.group,
        limit: args.limit,
        candidates: (!texts.is_empty()).then_some(texts),
        other,
        ..Default::default()
    })
}

/// `pob2 upgrade BUILD --kind K …` (or `pob2 upgrade K BUILD …`): a CAP-09 upgrade sweep on a
/// one-shot engine.
// @spec CAP-11#6.2, CAP-09#9
fn upgrade_cmd(args: &Args, started: Instant) -> i32 {
    let (kind, build) = match (args.pos.as_slice(), args.kind.as_deref()) {
        ([_, build], Some(k)) => (k.to_owned(), build.clone()),
        ([_, k, build], None) if UPGRADE_KINDS.contains(&k.as_str()) => (k.clone(), build.clone()),
        _ => return usage("upgrade needs BUILD --kind anoint|support|item|rune|config"),
    };
    let mut items = Vec::new();
    for f in &args.items {
        match std::fs::read_to_string(f) {
            Ok(t) => items.push(t),
            Err(e) => return bad_input(&format!("cannot read --item {}: {e}", f.display())),
        }
    }
    let p = match upgrade_params(&kind, args, items) {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    let text = match read_build(&build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let params = serde_json::to_value(&p).map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;
        let mut v = engine.call("upgrade", params)?;
        strip_identity(&mut v);
        if let Some(rows) = v.get_mut("rows").and_then(Value::as_array_mut) {
            rows.iter_mut().for_each(strip_identity);
        }
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 tree-layout [VERSION]`: the CAP-11 §5.3 layout (no rules needed).
// @spec CAP-11#6.2, CAP-11#5.3
fn tree_layout_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 2 {
        return usage("tree-layout takes at most one VERSION");
    }
    let r = (|| -> Result<TreeLayoutResult, ErrorObject> {
        let chosen = discover(args)?;
        let pack = &chosen.pack;
        let version = args.pos.get(1).cloned().unwrap_or_else(|| pack.header().latest_tree_version.clone());
        let view = pob2_tree::tree_layout(pack, &version).map_err(|d| ErrorObject::not_found(d.message.clone()).with_data(json!({ "diagnostic": d, "tree_version": version })))?;
        Ok(TreeLayoutResult::from_view(view, Some(pack.pack_hash())))
    })();
    emit_result(r, args, started)
}

// @spec CAP-11#6.2, CAP-11#10.3
fn pack_cmd(args: &Args, started: Instant) -> i32 {
    match args.pos.get(1).map(String::as_str) {
        Some("which") if args.pos.len() == 2 => {
            let d = discovery::discover(args.pack.as_deref());
            let r = match &d.chosen {
                Some(c) => Ok(json!({
                    "schema": SCHEMA,
                    "pack_hash": c.pack.pack_hash(),
                    "chosen": PackInfo::from_pack(&c.pack, Some(c.path.display().to_string())),
                    "step": c.step,
                    "reason": c.reason,
                    "searched": d.searched_json(),
                    "diagnostics": d.diagnostics,
                })),
                None => Err(d.not_found_error()),
            };
            emit_result(r, args, started)
        }
        Some("list") if args.pos.len() == 2 => {
            let (packs, searched, diags) = discovery::list(args.pack.as_deref());
            let list: Vec<Value> = packs
                .iter()
                .map(|(step, info)| {
                    let mut v = serde_json::to_value(info).unwrap_or_default();
                    v["step"] = json!(step);
                    v
                })
                .collect();
            let v = json!({
                "schema": SCHEMA,
                "packs": list,
                "searched": searched.iter().map(discovery::Searched::to_json).collect::<Vec<_>>(),
                "diagnostics": diags,
            });
            emit_result(Ok(v), args, started)
        }
        _ => usage("pack needs list or which"),
    }
}

// @spec CAP-11#6.2, CAP-11#5.1
fn schema_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 2 {
        return usage("schema takes at most one TYPE");
    }
    let name = args.pos.get(1).map(String::as_str);
    let doc = generate_schema(name);
    let r = if doc.is_null() {
        let n = name.unwrap_or_default();
        Err(ErrorObject::not_found(format!("no schema type or method named {n}")).with_data(json!({ "type": n, "known": schema_names() })))
    } else {
        Ok(SchemaResult { schema: SCHEMA.to_owned(), json_schema: doc, diagnostics: Vec::new() })
    };
    emit_result(r, args, started)
}

// @spec CAP-11#11
fn selftest(args: &Args, started: Instant) -> i32 {
    let mut d = discovery::discover(args.pack.as_deref());
    let result = match d.chosen.take() {
        Some(c) => crate::selftest::full_checks(&c.pack, &c.path, c.step),
        None => vec![SelftestCheck::new("pack: discovered and hash verified", false, Some(json!({ "error": d.not_found_error() })))],
    };
    let pack_hash = result.first().and_then(|c| c.detail.as_ref()).and_then(|d| d.get("pack_hash")).and_then(Value::as_str).map(str::to_owned);
    let st = SelftestResult::from_checks(result, pack_hash);
    let code = if st.ok() { exit::SUCCESS } else { exit::STRUCTURED_ERROR };
    let mut v = serde_json::to_value(&st).unwrap_or_default();
    v["wall_ms"] = json!(wall_ms(started));
    emit(&v, args, code)
}

// @spec CAP-11#7.1, CAP-11#10.3
fn engine_for(args: &Args, started: Instant) -> Result<Arc<Engine>, ErrorObject> {
    let c = discover(args)?;
    let workers = args.workers.unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1));
    let opts = EngineOptions { pack_path: Some(c.path.display().to_string()), pack_step: Some(c.step.to_owned()), started, workers, rules_dir: None };
    Ok(Arc::new(Engine::new(Arc::new(c.pack), opts).with_selftest(Arc::new(crate::selftest::in_process_checks))))
}

// @spec CAP-11#12, CAP-11#13
fn startup_error(e: serve::StartupError) -> i32 {
    let v = json!({ "error": { "code": if e.exit == exit::USAGE { "bad_args" } else { "internal" }, "message": e.message,
        "data": { "diagnostic": Diagnostic::error(e.code, "CAP-11", "serve", e.message.clone()) } } });
    eprintln!("{}", serde_json::to_string(&v).unwrap_or_default());
    e.exit
}

// @spec CAP-11#12, CAP-11#13
fn non_loopback(msg: &str) -> i32 {
    let v = json!({ "error": { "code": "bad_args", "message": msg,
        "data": { "diagnostic": Diagnostic::error("cli.non_loopback_bind", "CAP-11", "serve", msg) } } });
    eprintln!("{}", serde_json::to_string(&v).unwrap_or_default());
    exit::USAGE
}

// @spec CAP-13#5
fn load_corpus(p: &std::path::Path) -> Result<Vec<crate::corpus::Fixture>, String> {
    crate::corpus::load(p)
}

// @spec CAP-11#7.1
fn serve_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 1 {
        return usage("serve takes no positional arguments");
    }
    let http = match args.http.as_deref().map(crate::http::parse_loopback_addr) {
        Some(Err(e)) => return non_loopback(&e),
        Some(Ok(a)) => Some(a),
        None => None,
    };
    let corpus = match args.corpus.as_deref().map(load_corpus) {
        Some(Err(e)) => return bad_input(&e),
        Some(Ok(c)) => Some(c),
        None => None,
    };
    if let Some(r) = &args.report {
        if !r.is_file() {
            return bad_input(&format!("--report {} is not a file", r.display()));
        }
    }
    let engine = match engine_for(args, started) {
        Ok(e) => e,
        Err(e) => return emit_result::<Value>(Err(e), args, started),
    };
    engine.warm_up();
    let opts = ServeOptions {
        stdio: args.stdio || (args.socket.is_none() && http.is_none()),
        socket: args.socket.clone(),
        http,
        allow_origins: args.allow_origin.clone(),
        corpus,
        report: args.report.clone(),
        ui: false,
        open_browser: false,
    };
    match serve::run(engine, opts) {
        Ok(code) => code,
        Err(e) => startup_error(e),
    }
}

// @spec CAP-13#5, CAP-13#6.6
fn ui_cmd(args: &Args, started: Instant) -> i32 {
    if !crate::assets::ui_enabled() {
        let e = ErrorObject::new(ErrorCode::Unsupported, "this pob2 binary was built without the UI (cargo feature `ui`)")
            .with_data(json!({ "feature": "ui" }));
        return emit_result::<Value>(Err(e), args, started);
    }
    let addr = match args.http.as_deref() {
        Some(h) => match crate::http::parse_loopback_addr(h) {
            Ok(a) => a,
            Err(e) => return non_loopback(&e),
        },
        None => std::net::SocketAddr::from(([127, 0, 0, 1], args.port.unwrap_or(0))),
    };
    let corpus = match &args.corpus {
        Some(p) => match load_corpus(p) {
            Ok(c) => Some(c),
            Err(e) => return bad_input(&e),
        },
        None if std::path::Path::new("fixtures/corpus.json").is_file() => load_corpus(std::path::Path::new("fixtures")).ok(),
        None => None,
    };
    if let Some(r) = &args.report {
        if !r.is_file() {
            return bad_input(&format!("--report {} is not a file", r.display()));
        }
    }
    let mut texts = Vec::new();
    for b in &args.pos[1..] {
        match read_build(b) {
            Ok(t) => texts.push((b.clone(), t)),
            Err(e) => return bad_input(&e),
        }
    }
    let engine = match engine_for(args, started) {
        Ok(e) => e,
        Err(e) => return emit_result::<Value>(Err(e), args, started),
    };
    engine.warm_up();
    for (path, text) in &texts {
        if let Err(e) = engine.load(text, None) {
            let e = ErrorObject { data: Some(json!({ "build": path, "import": e.data })), ..e };
            return emit_result::<Value>(Err(e), args, started);
        }
    }
    let opts = ServeOptions {
        stdio: false,
        socket: None,
        http: Some(addr),
        allow_origins: args.allow_origin.clone(),
        corpus,
        report: args.report.clone(),
        ui: true,
        open_browser: !args.no_open,
    };
    match serve::run(engine, opts) {
        Ok(code) => code,
        Err(e) => startup_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#6.2
    fn p(a: &[&str]) -> Result<Args, String> {
        parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    // @spec CAP-11#6.2, CAP-11#6.3
    #[test]
    fn parses_flags_anywhere_and_inline_values() {
        let a = p(&["info", "--pretty", "x.json", "--pack=foo.pack", "--diagnostics", "full"]).unwrap();
        assert_eq!(a.pos, vec!["info", "x.json"]);
        assert!(a.pretty);
        assert_eq!(a.pack, Some(PathBuf::from("foo.pack")));

        let r = p(&["realism", "build.xml", "--scenario", "pack-clear", "--slam-interval", "6", "--pack-size", "15"]).unwrap();
        assert_eq!(r.pos, vec!["realism", "build.xml"]);
        assert_eq!(r.scenario.as_deref(), Some("pack-clear"));
        assert_eq!(r.slam_interval, Some(6.0));
        assert_eq!(r.pack_size, Some(15));
        assert_eq!(a.diagnostics, DiagLevel::Full);
        let a = p(&["ui", "-", "--no-open", "--port", "0", "--allow-origin", "http://localhost:5173/"]).unwrap();
        assert_eq!(a.pos, vec!["ui", "-"]);
        assert_eq!(a.port, Some(0));
        assert_eq!(a.allow_origin, vec!["http://localhost:5173"]);
    }

    // @spec CAP-11#6.2, CAP-11#6.4, CAP-10#6.7
    #[test]
    fn summary_flags_become_summary_params() {
        let a = p(&["summary", "b.xml", "--config", "enemyIsBoss=Pinnacle", "--config=resistancePenalty=0", "--config", "x=true", "--preset", "boss", "--weapon-set", "2", "--fields", "Life, Mana"]).unwrap();
        let s = summary_params(&a);
        let c = s.config.unwrap();
        assert_eq!((c["enemyIsBoss"].clone(), c["resistancePenalty"].clone(), c["x"].clone()), (json!("Pinnacle"), json!(0.0), json!(true)));
        assert_eq!((s.preset.as_deref(), s.weapon_set), (Some("boss"), Some(2)));
        assert_eq!(s.fields, Some(vec!["Life".to_owned(), "Mana".to_owned()]));
        assert!(p(&["--config", "novalue"]).is_err());
        assert!(p(&["--weapon-set", "3"]).is_err());
        assert_eq!((s.main.clone(), s.fulldps.clone()), (None, None));
        let m = summary_params(&p(&["summary", "b.xml", "--main", "5", "--fulldps", "4, 8"]).unwrap());
        assert_eq!((m.main, m.fulldps), (Some(json!(5)), Some(json!([4, 8]))));
        let m = summary_params(&p(&["summary", "b.xml", "--main=Frost Bomb", "--fulldps", "all"]).unwrap());
        assert_eq!((m.main, m.fulldps), (Some(json!("Frost Bomb")), Some(json!("all"))));
        let b = p(&["breakdown", "b.xml", "Life", "--tree", "--actor", "minion"]).unwrap();
        assert!(b.tree && b.actor.as_deref() == Some("minion"));
        assert_eq!(p(&["export", "b.xml", "--format=code"]).unwrap().format.as_deref(), Some("code"));
        assert!(p(&["export", "b.xml", "--format", "json"]).is_err());
        assert_eq!(p(&["export", "b.xml", "--format", "build"]).unwrap().format.as_deref(), Some("build"));
        let c = p(&["config", "list", "--section", "Enemy Stats", "--keyword=boss"]).unwrap();
        assert_eq!((c.section.as_deref(), c.keyword.as_deref()), (Some("Enemy Stats"), Some("boss")));
    }

    // @spec CAP-11#6.2, CAP-09#4, CAP-11#8
    #[test]
    fn phase10_flags_build_params() {
        let a = p(&["combo", "b.xml", "--window", "20", "--main", "4"]).unwrap();
        let v = phase10_params("combo", &a).unwrap();
        assert_eq!((v["window"].as_f64(), v["main"].clone()), (Some(20.0), json!(4)));
        let o = p(&["optimize", "b.xml", "--kind", "respec", "--points", "3", "--stat", "Life", "--no-gate"]).unwrap();
        let v = phase10_params("optimize", &o).unwrap();
        assert_eq!(v, json!({ "kind": "respec", "points": 3, "stat": "Life", "gate": false }));
        assert!(phase10_params("optimize", &p(&["optimize", "b.xml"]).unwrap()).is_err());
        assert!(p(&["combo", "b.xml", "--window", "0"]).is_err());
        assert!(p(&["optimize", "b.xml", "--points", "0"]).is_err());
    }

    // @spec CAP-11#6.2, CAP-09#5
    #[test]
    fn whatif_and_search_flags() {
        let a = p(&["whatif", "b.xml", "--add", "1, 2", "--add=Heart of the Warrior", "--remove", "3", "--anoint", "Overkill", "--stat", "Life,CombinedDPS", "--stat", "Mana", "--fulldps", "4,8", "--scorecard", "--config", "x=1"]).unwrap();
        let w = whatif_params(&a).unwrap();
        let e = w.edits.clone().unwrap();
        assert_eq!(e.iter().map(Edit::kind).collect::<Vec<_>>(), vec!["add_nodes", "remove_nodes", "grant_passive", "set_config"]);
        assert_eq!(e[0], Edit::AddNodes { ids: vec![NodeRef::Id(1), NodeRef::Id(2), NodeRef::Text("Heart of the Warrior".into())], mode: None });
        assert_eq!(w.stats, Some(vec!["Life".to_owned(), "CombinedDPS".to_owned(), "Mana".to_owned()]));
        assert_eq!((w.fulldps, w.other["fulldps_groups"].clone(), w.other["scorecard"].clone()), (Some(true), json!([4, 8]), json!(true)));
        let f = whatif_params(&p(&["whatif", "b.xml", "--add", "1", "--fast"]).unwrap()).unwrap();
        assert_eq!((f.fulldps, f.fast, f.other["scorecard"].clone()), (Some(false), Some(true), json!(false)));
        let n = whatif_params(&p(&["whatif", "b.xml", "--remove", "1", "--fulldps", "none"]).unwrap()).unwrap();
        assert_eq!((n.fulldps, n.other.contains_key("fulldps_groups")), (Some(false), false));
        let s = whatif_params(&p(&["whatif", "b.xml", "--remove", "1", "--fulldps", "saved"]).unwrap()).unwrap();
        assert_eq!((s.fulldps, s.other.contains_key("fulldps_groups")), (Some(true), false));
        assert!(whatif_params(&p(&["whatif", "b.xml"]).unwrap()).is_err());
        let q = p(&["search", "life", "--in", "gems", "--limit", "5"]).unwrap();
        assert_eq!((q.domain.as_deref(), q.limit), (Some("gems"), Some(5)));
        assert!(p(&["search", "x", "--limit", "-1"]).is_err());
    }

    // @spec CAP-11#6.2, CAP-09#7.1, CAP-09#7.4, CAP-09#9, CAP-09#8
    #[test]
    fn sweep_and_upgrade_flags() {
        let a = p(&["nodepower", "b.xml", "--stat", "Life", "--max-depth", "2", "--per-point", "--allocated", "--limit", "5", "--threads", "2", "--shard", "1/3", "--type", "notable", "--keyword", "minion", "--fulldps", "4,8", "--main", "4", "--workers", "3"]).unwrap();
        let n = nodepower_params("nodepower", &a).unwrap();
        assert_eq!((n.stat.as_deref(), n.max_depth, n.per_point, n.allocated, n.limit, n.shard, n.path), (Some("Life"), Some(2), Some(true), Some(true), Some(5), Some([1, 3]), None));
        assert_eq!((n.fulldps, n.other["fulldps_groups"].clone(), n.other["threads"].clone(), n.other["main"].clone(), a.workers), (Some(true), json!([4, 8]), json!(2), json!(4), Some(3)));
        let f = n.filters.unwrap();
        assert_eq!((f.node_type, f.keyword.as_deref()), (Some(vec!["notable".to_owned()]), Some("minion")));
        let r = nodepower_params("power-report", &p(&["power-report", "b.xml", "--ids", "1,2", "--fulldps", "none"]).unwrap()).unwrap();
        assert_eq!((r.path, r.ids, r.fulldps), (Some(true), Some(vec![1, 2]), Some(false)));
        assert!(nodepower_params("nodepower", &p(&["nodepower", "b", "--stat", "Life,Mana"]).unwrap()).is_err());
        assert!(nodepower_params("nodepower", &p(&["nodepower", "b", "--ids", "Overkill"]).unwrap()).is_err());
        for bad in [&["--shard", "3/3"][..], &["--shard", "x"], &["--threads", "0"], &["--workers", "-1"], &["--kind", "bogus"], &["--max-depth", "-1"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
        let u = p(&["upgrade", "b.xml", "--kind", "item", "--slot", "Helmet", "--item", "x.txt", "--stat", "Life", "--scorecard", "--limit", "3"]).unwrap();
        assert_eq!((u.kind.as_deref(), u.items.len()), (Some("item"), 1));
        let up = upgrade_params("item", &u, vec!["Rarity: Rare\nX\nY".into()]).unwrap();
        assert_eq!((up.kind, up.slot.as_deref(), up.stat.as_deref(), up.limit, up.other["scorecard"].clone()), (Some(UpgradeKind::Item), Some("Helmet"), Some("Life"), Some(3), json!(true)));
        assert_eq!(up.candidates.map(|c| c.len()), Some(1));
        assert!(upgrade_params("item", &p(&["upgrade", "b"]).unwrap(), Vec::new()).is_err(), "item needs --item");
        let an = upgrade_params("anoint", &p(&["upgrade", "anoint", "b", "--sample", "4", "--ids", "Overkill"]).unwrap(), Vec::new()).unwrap();
        assert_eq!((an.other["sample"].clone(), an.other["ids"].clone(), an.candidates), (json!(4), json!(["Overkill"]), None));
        let cf = upgrade_params("config", &p(&["upgrade", "b", "--var", "enemyIsBoss", "--values", "None,Uber"]).unwrap(), Vec::new()).unwrap();
        assert_eq!((cf.other["var"].clone(), cf.other["values"].clone()), (json!("enemyIsBoss"), json!(["None", "Uber"])));
    }

    // @spec CAP-11#6.2, CAP-11#6.3
    #[test]
    fn rejects_bad_flags() {
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["--pack"]).is_err());
        assert!(p(&["--diagnostics", "loud"]).is_err());
        assert!(p(&["--port", "70000"]).is_err());
        assert!(p(&["--allow-origin", "*"]).is_err());
    }

    // @spec CAP-11#6.3
    #[test]
    fn diagnostics_filter_levels() {
        let mk = |sev: &str| json!({ "code": "x", "severity": sev, "cap": "CAP-02", "subject": "s", "message": "m" });
        let base = json!({ "diagnostics": [mk("error"), mk("warning"), mk("info")] });
        let count = |lvl| {
            let mut v = base.clone();
            filter_diagnostics(&mut v, lvl);
            v["diagnostics"].as_array().unwrap().len()
        };
        assert_eq!(count(DiagLevel::None), 0);
        assert_eq!(count(DiagLevel::Errors), 1);
        assert_eq!(count(DiagLevel::Warnings), 2);
        assert_eq!(count(DiagLevel::Full), 3);
    }
}
