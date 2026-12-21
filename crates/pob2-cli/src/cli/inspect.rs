//! One-shot inspection, summary, realism, breakdown, config, export, and what-if commands.

use std::time::Instant;

use pob2_sdk::*;
use serde_json::{json, Value};

use super::args::Args;
use super::io_cmd::engine_for;
use super::{bad_input, discover, emit_result, load_build, read_build, read_squire_gear, read_squire_gear_source, usage};

/// Summary params of the `summary` command flags.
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
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        if let Some(t) = &text {
            load_build(&engine, t, squire_json.as_deref())?;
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
pub(super) fn summary_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("summary needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<SummaryResult, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
        let mut s = engine.summary_of(None, &summary_params(args))?;
        s.identity = Identity::default();
        Ok(s)
    })();
    emit_result(r, args, started)
}

/// `pob2 realism BUILD`: Phase 10 PoE2-Native Realism Layer (`CAP-08 §6.11`).
pub(super) fn realism_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("realism needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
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
pub(super) fn strip_identity(v: &mut Value) {
    if let Value::Object(m) = v {
        m.remove("build_id");
        m.remove("snapshot_id");
    }
}

/// `pob2 breakdown BUILD STAT`: the CAP-08 breakdown (`--tree`: `breakdown_tree`) of one output
/// under `--actor`, `--main`, `--preset` and `--config`.
pub(super) fn breakdown_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build, stat] = args.pos.as_slice() else { return usage("breakdown needs BUILD and STAT") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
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
pub(super) fn export_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage("export needs exactly one BUILD") };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        if args.format.as_deref() == Some("build") {
            let chosen = discover(args)?;
            let pack = &chosen.pack;
            let mut doc = pob2_model::import(&text, Some(pack), &Default::default()).map_err(|e| ErrorObject::from_import(&e))?;
            if let Some(sg) = squire_json.as_deref() {
                pob2_model::attach_squire_gear_json(&mut doc, sg).map_err(|e| ErrorObject::from_import(&e))?;
                pob2_model::resolve::resolve(&mut doc, pack);
            }
            let (out, diagnostics) = pob2_model::ggg_build::export_with_diagnostics(&doc, pack);
            return Ok(json!({ "schema": "pob2/1", "pack_hash": pack.pack_hash(), "format": "build", "build": out, "diagnostics": diagnostics }));
        }
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
        let mut v = engine.call("export", json!({ "format": args.format.as_deref().unwrap_or("xml") }))?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 import-ggg CHAR_JSON [--into BUILD.xml] [--out FILE]`:
/// Pure offline GGG Character JSON importer & sync-merger in `pob2-core`.
/// When `--into BUILD.xml` is provided, preserves user `<Config>` sets, `include_in_full_dps`,
/// `main_socket_group`, minion `count`, and skill-part attributes via
/// `pob2_model::merge_character_sync`.
pub(super) fn import_ggg_cmd(args: &Args, started: Instant) -> i32 {
    let [_, char_json] = args.pos.as_slice() else {
        return usage("import-ggg needs CHAR_JSON (file path or - for stdin)");
    };
    let raw_json = match read_build(char_json) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let existing_xml = match &args.into {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) => return bad_input(&format!("{}: {e}", path.display())),
        },
        None => None,
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let chosen = discover(args)?;
        let pack = &chosen.pack;
        let opts = pob2_model::ImportOptions {
            format: Some(pob2_model::SourceFormat::GggJson),
            ..Default::default()
        };
        let mut incoming = pob2_model::import(&raw_json, Some(pack), &opts)
            .map_err(|e| ErrorObject::from_import(&e))?;
        let merged = if let Some(ref xml_text) = existing_xml {
            let existing = pob2_model::import(xml_text, Some(pack), &Default::default())
                .map_err(|e| ErrorObject::from_import(&e))?;
            pob2_model::merge_character_sync(&existing, &mut incoming)
        } else {
            false
        };
        let xml = pob2_model::export_xml(&incoming);
        if let Some(ref out_path) = args.out {
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            std::fs::write(out_path, &xml)
                .map_err(|e| ErrorObject::new(ErrorCode::Internal, format!("writing {}: {e}", out_path.display())))?;
            return Ok(json!({
                "schema": "pob2/1",
                "pack_hash": pack.pack_hash(),
                "character": incoming.character.name,
                "level": incoming.character.level,
                "class": incoming.character.class,
                "ascendancy": incoming.character.ascendancy,
                "merged": merged,
                "out": out_path.display().to_string(),
                "bytes": xml.len(),
                "diagnostics": incoming.diagnostics,
            }));
        }
        Ok(json!({
            "schema": "pob2/1",
            "pack_hash": pack.pack_hash(),
            "character": incoming.character.name,
            "level": incoming.character.level,
            "class": incoming.character.class,
            "ascendancy": incoming.character.ascendancy,
            "merged": merged,
            "xml": xml,
            "diagnostics": incoming.diagnostics,
        }))
    })();
    emit_result(r, args, started)
}

/// A node reference of a CLI value: a node id, else a name.
pub(super) fn node_ref(s: &str) -> NodeRef {
    s.trim().parse::<u32>().map(NodeRef::Id).unwrap_or_else(|_| NodeRef::Text(s.trim().to_owned()))
}

/// Read a replacement item source: inline multiline item text, `-` (stdin), or a file path.
pub(super) fn read_item_source(src: &str) -> Result<String, String> {
    if src.contains('\n') {
        return Ok(src.to_owned());
    }
    read_build(src)
}

/// `whatif` params of the `whatif` command flags: `--add` / `--remove` / `--anoint` /
/// `--replace-item` / `--config` compose into one CAP-09 overlay; `--main` / `--preset` /
/// `--weapon-set` / `--fulldps` select the base snapshot.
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
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
        let params = serde_json::to_value(&p).map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;
        let mut v = engine.call("whatif", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

#[derive(Debug, serde::Deserialize)]
struct BatchSpec {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    xml: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    mains: Option<Vec<Value>>,
    #[serde(default)]
    fields: Option<Vec<String>>,
    #[serde(default, alias = "squireGear")]
    squire_gear: Option<String>,
}

/// `pob2 batch [BUILD] --specs FILE [--mains 7,6] [--fields a,b]`:
/// Load the Data Pack ONCE and evaluate a JSON array of build variants in-process.
/// Each variant may supply `xml`, `path`, or omit both to reuse the positional `BUILD`.
/// Multi-skill `--mains` and extra `--fields` are merged into one object per variant without
/// clobbering default summary stats or reloading the pack.
pub(super) fn batch_cmd(args: &Args, started: Instant) -> i32 {
    let default_build_path = match args.pos.as_slice() {
        [_] => None,
        [_, b] => Some(b.as_str()),
        _ => return usage("batch accepts at most one optional BUILD plus --specs FILE"),
    };
    let Some(specs_src) = args.specs.as_deref() else {
        return usage("batch requires --specs FILE (or - for stdin)");
    };
    let specs_raw = match read_build(specs_src) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let specs: Vec<BatchSpec> = match serde_json::from_str(&specs_raw) {
        Ok(v) => v,
        Err(e) => return bad_input(&format!("invalid --specs JSON array: {e}")),
    };
    let default_xml = match default_build_path.map(read_build) {
        Some(Ok(s)) => Some(s),
        Some(Err(e)) => return bad_input(&e),
        None => None,
    };
    let default_squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };

    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        let base_sp = summary_params(args);
        let cli_mains: Vec<Value> = args
            .mains
            .iter()
            .map(|m| m.trim().parse::<u64>().map(|n| json!(n)).unwrap_or_else(|_| json!(m)))
            .collect();
        let mut results = Vec::with_capacity(specs.len());

        for (idx, spec) in specs.into_iter().enumerate() {
            let label = spec.id.unwrap_or_else(|| format!("variant_{idx}"));
            let xml = if let Some(x) = spec.xml {
                x
            } else if let Some(p) = spec.path {
                read_build(&p).map_err(ErrorObject::bad_args)?
            } else if let Some(x) = default_xml.as_ref() {
                x.clone()
            } else {
                return Err(ErrorObject::bad_args(format!(
                    "batch variant {label:?} has neither xml nor path and no default BUILD was given"
                )));
            };
            let variant_squire_json = if let Some(src) = spec.squire_gear.as_deref() {
                Some(read_squire_gear_source(src).map_err(ErrorObject::bad_args)?)
            } else {
                default_squire_json.clone()
            };

            load_build(&engine, &xml, variant_squire_json.as_deref())?;

            let mains: Vec<Option<Value>> = if let Some(ms) = spec.mains.filter(|v| !v.is_empty()) {
                ms.into_iter().map(Some).collect()
            } else if !cli_mains.is_empty() {
                cli_mains.iter().cloned().map(Some).collect()
            } else {
                vec![base_sp.main.clone()]
            };

            let extra_fields: Option<Vec<String>> = spec.fields.or_else(|| args.fields.clone());

            let mut first_sp = base_sp.clone();
            first_sp.fields = None;
            first_sp.main = mains[0].clone();
            let first = engine.summary_of(None, &first_sp)?;
            let mut player_val = serde_json::to_value(&first.player)
                .map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;

            if let Some(ef) = extra_fields.filter(|f| !f.is_empty()) {
                let mut f_sp = first_sp.clone();
                f_sp.fields = Some(ef);
                let extra_sum = engine.summary_of(None, &f_sp)?;
                let extra_val = serde_json::to_value(&extra_sum.player)
                    .map_err(|e| ErrorObject::new(ErrorCode::Internal, e.to_string()))?;
                if let (Value::Object(dst), Value::Object(src)) = (&mut player_val, extra_val) {
                    for (k, v) in src {
                        dst.insert(k, v);
                    }
                }
            }

            let mut skills_map = serde_json::Map::new();
            let first_key = first.build.main_socket_group.to_string();
            skills_map.insert(
                first_key,
                json!({
                    "main_skill": first.build.main_skill,
                    "player_dps": first.player.get("CombinedDPS").copied().flatten().or_else(|| first.player.get("TotalDPS").copied().flatten()),
                    "minion": first.minion,
                }),
            );

            for m in mains.into_iter().skip(1) {
                let mut m_sp = base_sp.clone();
                m_sp.fields = None;
                m_sp.main = m;
                let s = engine.summary_of(None, &m_sp)?;
                let key = s.build.main_socket_group.to_string();
                skills_map.insert(
                    key,
                    json!({
                        "main_skill": s.build.main_skill,
                        "player_dps": s.player.get("CombinedDPS").copied().flatten().or_else(|| s.player.get("TotalDPS").copied().flatten()),
                        "minion": s.minion,
                    }),
                );
            }

            let diags: Vec<_> = first
                .diagnostics
                .into_iter()
                .filter(|d| args.diagnostics.keeps(d.severity))
                .collect();
            results.push(json!({
                "id": label,
                "player": player_val,
                "reservations": first.reservations,
                "skills": Value::Object(skills_map),
                "diagnostics": diags,
            }));
        }

        Ok(json!({
            "schema": "pob2/1",
            "pack_hash": engine.pack().pack_hash(),
            "count": results.len(),
            "results": results,
        }))
    })();
    emit_result(r, args, started)
}
