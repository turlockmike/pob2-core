//! Encyclopedia, tree-layout, pack, schema, selftest, serve, and desktop UI commands.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pob2_sdk::*;
use serde_json::{json, Value};

use super::args::Args;
use super::{bad_input, discover, emit, emit_result, read_build, usage, wall_ms};
use crate::discovery;
use crate::engine::{Engine, EngineOptions};
use crate::serve::{self, ServeOptions};

/// Exit status of `pob2 encyclopedia --check-trap` when the text relies on a PoE1 rule, a known
/// false claim or a PoE1-only mechanic.
pub const EXIT_TRAP_FOUND: i32 = 3;

/// The `encyclopedia` params of a `pob2 encyclopedia` command line (positional words = query).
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
pub(super) fn encyclopedia_cmd(args: &Args, started: Instant) -> i32 {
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

/// `pob2 tree-layout [VERSION]`: the CAP-11 §5.3 layout (no rules needed).
pub(super) fn tree_layout_cmd(args: &Args, started: Instant) -> i32 {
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

pub(super) fn pack_cmd(args: &Args, started: Instant) -> i32 {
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

pub(super) fn schema_cmd(args: &Args, started: Instant) -> i32 {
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

pub(super) fn selftest(args: &Args, started: Instant) -> i32 {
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

pub(super) fn engine_for(args: &Args, started: Instant) -> Result<Arc<Engine>, ErrorObject> {
    let c = discover(args)?;
    let workers = args.workers.unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1));
    let opts = EngineOptions { pack_path: Some(c.path.display().to_string()), pack_step: Some(c.step.to_owned()), started, workers, rules_dir: None };
    Ok(Arc::new(Engine::new(Arc::new(c.pack), opts).with_selftest(Arc::new(crate::selftest::in_process_checks))))
}

fn startup_error(e: serve::StartupError) -> i32 {
    let v = json!({ "error": { "code": if e.exit == exit::USAGE { "bad_args" } else { "internal" }, "message": e.message,
        "data": { "diagnostic": Diagnostic::error(e.code, "CAP-11", "serve", e.message.clone()) } } });
    eprintln!("{}", serde_json::to_string(&v).unwrap_or_default());
    e.exit
}

fn non_loopback(msg: &str) -> i32 {
    let v = json!({ "error": { "code": "bad_args", "message": msg,
        "data": { "diagnostic": Diagnostic::error("cli.non_loopback_bind", "CAP-11", "serve", msg) } } });
    eprintln!("{}", serde_json::to_string(&v).unwrap_or_default());
    exit::USAGE
}

fn load_corpus(p: &std::path::Path) -> Result<Vec<crate::corpus::Fixture>, String> {
    crate::corpus::load(p)
}

pub(super) fn serve_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 1 {
        return usage("serve takes no positional arguments");
    }
    if args.print_config {
        let exe = std::env::current_exe().ok();
        let pack = args
            .pack
            .clone()
            .or_else(|| discovery::discover(None).chosen.map(|c| c.path));
        let cfg = crate::mcp::print_config_json(exe.as_deref(), pack.as_deref());
        let mut s = serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_owned());
        s.push('\n');
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(s.as_bytes());
        let _ = out.flush();
        return exit::SUCCESS;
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
        stdio: !args.mcp && (args.stdio || (args.socket.is_none() && http.is_none())),
        mcp: args.mcp,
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

/// Platform executable name for the opt-in PoB Redux desktop UI (`apps/pob-redux/`).
const REDUX_BIN_NAME: &str = if cfg!(windows) { "pob-redux.exe" } else { "pob-redux" };

/// Locate a built opt-in PoB Redux desktop binary (`apps/pob-redux/`).
///
/// Search order:
/// 1. `env_override` (`POB2_REDUX_BIN`, file path or directory containing `pob-redux(.exe)`).
/// 2. Sibling next to `current_exe`.
/// 3. Repo-relative `apps/pob-redux/target/{release,debug}/pob-redux(.exe)` from `current_exe`
///    ancestors (`target/<profile>/pob2` or `target/<triple>/<profile>/pob2`) and `cwd`.
pub(super) fn find_redux_binary(
    env_override: Option<&Path>,
    current_exe: Option<&Path>,
    cwd: &Path,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };
    if let Some(ov) = env_override {
        if ov.is_dir() {
            push_unique(ov.join(REDUX_BIN_NAME));
        } else {
            push_unique(ov.to_path_buf());
        }
    }
    if let Some(exe) = current_exe {
        if let Some(exe_dir) = exe.parent() {
            push_unique(exe_dir.join(REDUX_BIN_NAME));
            for up in [2usize, 3] {
                if let Some(root) = exe_dir.ancestors().nth(up) {
                    push_unique(root.join("apps").join("pob-redux").join("target").join("release").join(REDUX_BIN_NAME));
                    push_unique(root.join("apps").join("pob-redux").join("target").join("debug").join(REDUX_BIN_NAME));
                }
            }
        }
    }
    push_unique(cwd.join("apps").join("pob-redux").join("target").join("release").join(REDUX_BIN_NAME));
    push_unique(cwd.join("apps").join("pob-redux").join("target").join("debug").join(REDUX_BIN_NAME));

    let found = candidates.iter().find(|p| p.is_file()).cloned();
    (found, candidates)
}

/// Launch the opt-in PoB Redux desktop UI (`pob2 ui --redux [BUILD]`).
fn ui_redux_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 2 {
        return usage("ui --redux takes at most one BUILD file path");
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let build_path = match args.pos.get(1) {
        Some(b) if b == "-" || b == "." => {
            return bad_input("ui --redux requires a build file path on disk (not '-' or '.')");
        }
        Some(b) => {
            let p = Path::new(b);
            if !p.is_file() {
                return bad_input(&format!("BUILD file not found: {b}"));
            }
            Some(if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) })
        }
        None => None,
    };

    let env_bin = std::env::var_os("POB2_REDUX_BIN").filter(|v| !v.is_empty()).map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    let (found, searched) = find_redux_binary(env_bin.as_deref(), current_exe.as_deref(), &cwd);

    let Some(bin) = found else {
        let e = ErrorObject::not_found(
            "opt-in PoB Redux desktop UI binary not found; build it with `cd apps/pob-redux && bun install && bun run build && cargo build --release -p pob-redux` or set POB2_REDUX_BIN",
        )
        .with_data(json!({
            "hint": "cd apps/pob-redux && bun install && bun run build && cargo build --release -p pob-redux",
            "env": "POB2_REDUX_BIN",
            "searched": searched.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        }));
        return emit_result::<Value>(Err(e), args, started);
    };

    let pack_path = args
        .pack
        .clone()
        .or_else(|| discovery::discover(None).chosen.map(|c| c.path));

    if args.no_open {
        let v = json!({
            "ui": "redux",
            "binary": bin.display().to_string(),
            "pack": pack_path.as_ref().map(|p| p.display().to_string()),
            "build": build_path.as_ref().map(|p| p.display().to_string()),
            "launched": false,
        });
        return emit_result(Ok(v), args, started);
    }

    let mut cmd = std::process::Command::new(&bin);
    cmd.env("POB_REDUX_GAME", "poe2");
    cmd.env_remove("POB_REDUX_POB_ROOT");
    if let Some(pack) = &pack_path {
        cmd.env("POB2_PACK", pack);
    }
    if let Some(build) = &build_path {
        cmd.env("POB_REDUX_OPEN", build);
    }
    match cmd.spawn() {
        Ok(child) => {
            let v = json!({
                "ui": "redux",
                "binary": bin.display().to_string(),
                "pack": pack_path.as_ref().map(|p| p.display().to_string()),
                "build": build_path.as_ref().map(|p| p.display().to_string()),
                "pid": child.id(),
                "launched": true,
            });
            emit_result(Ok(v), args, started)
        }
        Err(err) => {
            let e = ErrorObject::new(
                ErrorCode::Internal,
                format!("failed to launch PoB Redux binary {}: {err}", bin.display()),
            )
            .with_data(json!({ "binary": bin.display().to_string() }));
            emit_result::<Value>(Err(e), args, started)
        }
    }
}

pub(super) fn ui_cmd(args: &Args, started: Instant) -> i32 {
    if args.redux {
        return ui_redux_cmd(args, started);
    }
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
        mcp: false,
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
