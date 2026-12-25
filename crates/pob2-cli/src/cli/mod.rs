//! `pob2` argument parsing and one-shot commands (CAP-11 §6). Output: one UTF-8 JSON object per
//! invocation on stdout (`--pretty` to indent) with `wall_ms`; exit 0 success, 1 structured error
//! (`{"error": {...}}` on stdout), 2 usage error (message on stderr).

mod args;
mod inspect;
mod io_cmd;
mod sweeps;
#[cfg(test)]
mod tests;

pub use args::{parse_args, Args, DiagLevel, USAGE};
pub use inspect::{summary_params, whatif_params};
pub use io_cmd::{encyclopedia_params, render_encyclopedia, EXIT_TRAP_FOUND};
pub use sweeps::{nodepower_params, phase10_params, upgrade_params};

use std::io::{Read, Write};
use std::time::Instant;

use pob2_data::Diagnostic;
use pob2_sdk::*;
use serde_json::{json, Value};

use crate::discovery::{self, Chosen};
use inspect::{batch_cmd, breakdown_cmd, config_cmd, export_cmd, import_ggg_cmd, realism_cmd, summary_cmd, whatif_cmd};
use io_cmd::{encyclopedia_cmd, engine_for, pack_cmd, schema_cmd, selftest, serve_cmd, tree_layout_cmd, ui_cmd};
use sweeps::{audit_gear_cmd, gem_table_cmd, phase10_cmd, rank_gems_cmd, rank_listings_cmd, search_cmd, sockets_cmd, sweep_cmd, upgrade_cmd, weights_cmd};

/// Process outcome: exit code (stdout/stderr already written).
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
    if args.skill {
        if args.pos.len() > 1 || (args.skill_topic.is_some() && !args.pos.is_empty()) {
            return usage("--skill takes at most one TOPIC (overview, traps, calc, weights, mcp)");
        }
        let topic = args
            .skill_topic
            .as_deref()
            .or_else(|| args.pos.first().map(String::as_str))
            .unwrap_or("overview");
        return match crate::skill::render_topic(topic) {
            Ok(md) => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(md.as_bytes());
                let _ = out.flush();
                exit::SUCCESS
            }
            Err(e) => bad_input(&e),
        };
    }
    if args.selftest {
        return selftest(&args, started);
    }
    let Some(cmd) = args.pos.first().cloned() else { return usage("missing command") };
    match cmd.as_str() {
        "info" | "inspect" | "groups" => build_query(&cmd, &args, started),
        "summary" => summary_cmd(&args, started),
        "batch" => batch_cmd(&args, started),
        "realism" => realism_cmd(&args, started),
        "breakdown" => breakdown_cmd(&args, started),
        "export" => export_cmd(&args, started),
        "import-ggg" => import_ggg_cmd(&args, started),
        "whatif" => whatif_cmd(&args, started),
        "search" => search_cmd(&args, started),
        "gem-table" => gem_table_cmd(&args, started),
        "rank-gems" => rank_gems_cmd(&args, started),
        "encyclopedia" | "encyc" => encyclopedia_cmd(&args, started),
        "nodepower" => sweep_cmd("nodepower", &args, started),
        "power-report" => sweep_cmd("power-report", &args, started),
        "upgrade" => upgrade_cmd(&args, started),
        "weights" => weights_cmd(&args, started),
        "rank-listings" => rank_listings_cmd(&args, started),
        "audit-gear" => audit_gear_cmd(&args, started),
        "sockets" => sockets_cmd(&args, started),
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

pub(super) fn usage(msg: &str) -> i32 {
    eprintln!("pob2: {msg}\n\n{USAGE}");
    exit::USAGE
}

/// Usage error about an argument's value (no usage dump).
pub(super) fn bad_input(msg: &str) -> i32 {
    eprintln!("pob2: {msg}");
    exit::USAGE
}

pub(super) fn wall_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// Apply `--diagnostics` to the top-level `diagnostics` list of a result object.
pub fn filter_diagnostics(v: &mut Value, level: DiagLevel) {
    if let Some(Value::Array(list)) = v.get_mut("diagnostics") {
        list.retain(|d| serde_json::from_value::<Diagnostic>(d.clone()).map(|d| level.keeps(d.severity)).unwrap_or(true));
    }
}

pub(super) fn emit(v: &Value, args: &Args, code: i32) -> i32 {
    let mut v = v.clone();
    filter_diagnostics(&mut v, args.diagnostics);
    let mut s = if args.pretty { serde_json::to_string_pretty(&v).unwrap_or_default() } else { serde_json::to_string(&v).unwrap_or_default() };
    s.push('\n');
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
    code
}

pub(super) fn emit_result<T: serde::Serialize>(r: Result<T, ErrorObject>, args: &Args, started: Instant) -> i32 {
    let code = cli_exit_code(&r);
    emit(&cli_envelope(&r, wall_ms(started)), args, code)
}

pub(super) fn discover(args: &Args) -> Result<Chosen, ErrorObject> {
    let mut d = discovery::discover(args.pack.as_deref());
    d.chosen.take().ok_or_else(|| d.not_found_error())
}

pub(super) fn read_build(path: &str) -> Result<String, String> {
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

/// Read the optional `--squire-gear FILE` argument into a UTF-8 JSON string (file I/O stays
/// strictly inside `pob2-cli`, keeping `pob2-runtime` and `pob2-model` pure C1).
pub(super) fn read_squire_gear(args: &Args) -> Result<Option<String>, String> {
    let Some(path) = args.squire_gear.as_deref() else {
        return Ok(None);
    };
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read --squire-gear file {}: {e}", path.display()))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("--squire-gear file {} is not UTF-8", path.display()))
}

/// Read a Squire gear source from a `BatchSpec`: inline JSON (`{...}`) or a file path.
pub(super) fn read_squire_gear_source(src: &str) -> Result<String, String> {
    if src.trim_start().starts_with('{') {
        return Ok(src.to_owned());
    }
    let bytes = std::fs::read(src).map_err(|e| format!("cannot read squire_gear file {src}: {e}"))?;
    String::from_utf8(bytes).map_err(|_| format!("squire_gear file {src} is not UTF-8"))
}

/// Load a build into `engine`, optionally attaching `squire-gear/1` JSON.
pub(super) fn load_build(
    engine: &crate::engine::Engine,
    text: &str,
    squire_gear_json: Option<&str>,
) -> Result<InfoResult, ErrorObject> {
    engine.load_with_squire_gear(text, None, squire_gear_json)
}

fn build_query(cmd: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{cmd} needs exactly one BUILD")) };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        if cmd == "inspect" {
            // Through the engine: item lines, parse status and computed values need the rules.
            let engine = engine_for(args, started)?;
            load_build(&engine, &text, squire_json.as_deref())?;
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
        let mut doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
        if let Some(sg) = squire_json.as_deref() {
            pob2_model::attach_squire_gear_json(&mut doc, sg).map_err(|e| ErrorObject::from_import(&e))?;
            pob2_model::resolve::resolve(&mut doc, pack);
        }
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
