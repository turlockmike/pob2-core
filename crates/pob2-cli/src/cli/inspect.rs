//! One-shot inspection, summary, realism, breakdown, config, export, and what-if commands.

use std::time::Instant;

use pob2_sdk::*;
use serde_json::{json, Value};

use super::args::Args;
use super::io_cmd::engine_for;
use super::{bad_input, discover, emit_result, read_build, usage};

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
        rules_version: args.rules.clone(),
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
pub(super) fn config_cmd(args: &Args, started: Instant) -> i32 {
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
pub(super) fn summary_cmd(args: &Args, started: Instant) -> i32 {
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
pub(super) fn realism_cmd(args: &Args, started: Instant) -> i32 {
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
            "rulesVersion": sp.rules_version,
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
pub(super) fn strip_identity(v: &mut Value) {
    if let Value::Object(m) = v {
        m.remove("build_id");
        m.remove("snapshot_id");
    }
}

/// `pob2 breakdown BUILD STAT`: the CAP-08 breakdown (`--tree`: `breakdown_tree`) of one output
/// under `--actor`, `--main`, `--preset` and `--config`.
// @spec CAP-11#6.2, CAP-11#5.3, CAP-08#4
pub(super) fn breakdown_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build, stat] = args.pos.as_slice() else { return usage("breakdown needs BUILD and STAT") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.load(&text, None)?;
        let sp = summary_params(args);
        let params = json!({ "stat": stat, "actor": args.actor, "main": sp.main, "preset": sp.preset, "config": sp.config, "weapon_set": sp.weapon_set, "rulesVersion": sp.rules_version });
        let mut v = engine.call(if args.tree { "breakdown_tree" } else { "breakdown" }, params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 export BUILD [--format xml|code|build]`: the build re-exported (CAP-02 §7). `build`
/// (GGG Build Planner `.build` JSON) needs only the pack, so it is served here, not by the engine.
// @spec CAP-11#6.2, CAP-02#7
pub(super) fn export_cmd(args: &Args, started: Instant) -> i32 {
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
pub(super) fn node_ref(s: &str) -> NodeRef {
    s.trim().parse::<u32>().map(NodeRef::Id).unwrap_or_else(|_| NodeRef::Text(s.trim().to_owned()))
}

/// Read a replacement item source: inline multiline item text, `-` (stdin), or a file path.
// @spec CAP-02#6.2, CAP-11#6.2
pub(super) fn read_item_source(src: &str) -> Result<String, String> {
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
    for (k, v) in [("main", sp.main.clone()), ("preset", sp.preset.clone().map(Value::from)), ("weapon_set", sp.weapon_set.map(Value::from)), ("rulesVersion", sp.rules_version.clone().map(Value::from))] {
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
pub(super) fn whatif_cmd(args: &Args, started: Instant) -> i32 {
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
