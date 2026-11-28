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
pob2 — Path of Building 2 engine CLI (Phase 2)

usage:
  pob2 info BUILD | inspect BUILD | groups BUILD     one-shot queries (BUILD: file path or - for stdin)
  pob2 summary BUILD [--main G] [--config k=v]... [--preset mapping|boss|pinnacle|uber] [--weapon-set 1|2]
                     [--fulldps 4,8|all|none] [--fields a,b]
                                                     main skill offence / ailments, pools, attributes, defences
                                                     and resistances (CAP-11 §6.4); G = index or gem/label substring
  pob2 breakdown BUILD STAT [--tree] [--actor player|minion] [--main G] [--preset P] [--config k=v]...
                                                     CAP-08 breakdown of one output (--tree: the full formula tree)
  pob2 export BUILD [--format xml|code|build]        re-export the build as PoB2 XML (default), a share code or
                                                     a GGG in-game Build Planner .build JSON (field `build`)
  pob2 config list [BUILD] [--section S] [--keyword K]
                                                     ConfigSchema options (with BUILD: relevant to that build)
  pob2 config get BUILD [--preset P] [--config k=v]...
                                                     current config values with input/default status and gate
  pob2 tree-layout [VERSION]                         passive tree geometry (default: the pack's latest tree)
  pob2 pack list | pack which                        discovered Data Packs / the pack that would be used
  pob2 schema [TYPE|METHOD]                          JSON Schema of the wire types
  pob2 serve [--stdio] [--socket PATH] [--http 127.0.0.1:PORT] [--allow-origin ORIGIN]...
             [--corpus DIR] [--report FILE]          persistent JSON-RPC server (stdio is the default)
  pob2 ui [BUILD...] [--corpus DIR] [--report FILE] [--no-open] [--port N]
                                                     Reference & Testing UI on a loopback port
  pob2 --selftest | --version | --help

global flags:
  --pack PATH                 Data Pack file or directory (else $POB2_PACK, ./packs, exe dir, data dirs)
  --pretty                    indent JSON output
  --diagnostics LEVEL         none | errors | warnings (default: errors+warnings) | full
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
            "--fields" => a.fields = Some(value("--fields")?.split(',').map(str::trim).filter(|f| !f.is_empty()).map(str::to_owned).collect()),
            "--help" | "-h" => a.help = true,
            "--version" | "-V" => a.version = true,
            "--selftest" => a.selftest = true,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(a)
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
        "breakdown" => breakdown_cmd(&args, started),
        "export" => export_cmd(&args, started),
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
    let workers = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let opts = EngineOptions { pack_path: Some(c.path.display().to_string()), pack_step: Some(c.step.to_owned()), started, workers, rules_dir: None };
    Ok(Arc::new(Engine::new(Arc::new(c.pack), opts)))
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
