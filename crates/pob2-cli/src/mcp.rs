//! Native pure-Rust MCP (Model Context Protocol) JSON-RPC 2.0 stdio server (`pob2 serve --mcp`).
//!
//! Runs directly over `pob2-core`'s warm in-memory [`Engine`] with zero `.pack` reload latency
//! across tool calls and zero new dependencies.
//!
//! Features:
//! - MCP JSON-RPC 2.0 `initialize` (`2025-06-18` / `2024-11-05`), `notifications/initialized`,
//!   `ping`, `tools/list`, and `tools/call`.
//! - Upfront `INSTRUCTIONS` guardrails (AllDPS/FullDPS on minion builds, never invent numbers,
//!   check `summary.checks` for `zero_damage`/`padding_flags`/`unread_lines`).
//! - `ToolAnnotations` (`readOnlyHint`, `idempotentHint`, `destructiveHint`, `openWorldHint`).
//! - 60 KB JSON-preserving [`fit`] recursive array-halver so responses never blow LLM context.
//! - Structured `{error, message, tool, next_tools}` recovery hints on failure.
//! - 10 high-frequency `core` tools plus progressive discovery via `pob2_module`.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Mutex;

use pob2_sdk::{ErrorObject, VERSION};
use serde_json::{json, Value};

use crate::engine::Engine;

/// Maximum serialized JSON payload size (bytes) returned inside an MCP text content block.
pub const MAX_RESPONSE_BYTES: usize = 60_000;

/// Supported MCP protocol versions (newest preferred).
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-06-18", "2024-11-05"];

/// Upfront LLM guardrails sent in the MCP `initialize` result.
pub const INSTRUCTIONS: &str = "\
pob2-core native Path of Exile 2 calculation engine (warm in-memory Data Pack).
Guardrails:
1. Always use AllDPS or FullDPS on minion builds (CombinedDPS is player-only and returns 0 on pure-minion builds).
2. Never invent or estimate numbers; compute every DPS, EHP, Spirit, resistance, and upgrade delta through pob2 tools.
3. Always inspect summary.checks (zero_damage, padding_flags, unread_lines) before trusting headline numbers.
4. Use pob2_weights for Trade2 weighted-sum queries, sum_to_beat, linearity_check, martial other_bases, and --unique roll spreads; never hand-craft Trade2 stat filters.
5. Use pob2_encyclopedia (with check_trap) to verify PoE2 1.0 mechanics before recommending crafts or interactions.
6. Call pob2_module with action=\"list\" to discover extended tools (gem_table, rank_gems, nodepower, breakdown, sockets, realism, combo, inspect, groups, config_get, export).";

/// Core 10 high-frequency tool names advertised by `tools/list`.
pub const CORE_TOOLS: [&str; 10] = [
    "pob2_summary",
    "pob2_whatif",
    "pob2_weights",
    "pob2_rank_listings",
    "pob2_audit_gear",
    "pob2_optimize",
    "pob2_upgrade",
    "pob2_search",
    "pob2_encyclopedia",
    "pob2_module",
];

/// Extended actions reachable through `pob2_module` progressive discovery.
const MODULE_ACTIONS: [(&str, &str); 14] = [
    ("gem_table", "1-40 gem level scaling table (gem, levels?, quality?)"),
    ("rank_gems", "Cross-gem ranking at a level (level?, metric: attack_mult|spell_dmg|mana|spirit, limit?)"),
    ("nodepower", "Passive tree Node Power sweep (build_path?, stat?, max_depth?, limit?, per_point?)"),
    ("sockets", "Rank passive tree Jewel Sockets by Notable/Small density + hops (build_path?, radius?, max_hops?, limit?)"),
    ("breakdown", "Stat calculation breakdown (build_path?, stat, actor?: player|minion, tree?: bool)"),
    ("realism", "PoE2 Realism Layer 4-profile survival matrix & resource economy (build_path?, scenario?)"),
    ("combo", "Auto-Combo / APL rotation evaluator (build_path?, window?, apl?)"),
    ("inspect", "Inspect equipped items, parsed lines, and computed local values (build_path?)"),
    ("groups", "List socket groups, gems, levels, quality, and FullDPS flags (build_path?)"),
    ("config_get", "Read current build config values with input/default status (build_path?, preset?, config?)"),
    ("config_schema", "List ConfigSchema options (section?, keyword?)"),
    ("export", "Export loaded build as xml, code, or build (build_path?, format?)"),
    ("builds", "List builds currently cached in the warm engine"),
    ("drop", "Drop a cached build id from the engine (build)"),
];

/// Cache mapping `(canonical path, len, modified nanos)` -> warm engine `build_id` so repeated
/// MCP calls on the same build file skip re-reading and re-importing.
#[derive(Default)]
struct BuildCache {
    by_file: Mutex<HashMap<(String, u64, u128), String>>,
}

impl BuildCache {
    fn load_path(&self, engine: &Engine, path: &str, squire_gear_path: Option<&str>) -> Result<String, ErrorObject> {
        let p = Path::new(path);
        let meta = std::fs::metadata(p).map_err(|e| ErrorObject::bad_args(format!("cannot read build_path {path:?}: {e}")))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let key_str = match squire_gear_path {
            Some(sg) => format!("{path}|sg:{sg}"),
            None => path.to_owned(),
        };
        let key = (key_str, meta.len(), mtime);
        if let Some(id) = self.by_file.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
            // Confirm build is still loaded in the engine.
            if engine.call("info", json!({ "build": id })).is_ok() {
                return Ok(id);
            }
        }
        let text = std::fs::read_to_string(p).map_err(|e| ErrorObject::bad_args(format!("cannot read build_path {path:?}: {e}")))?;
        let sg_text = match squire_gear_path {
            Some(sg) => Some(std::fs::read_to_string(sg).map_err(|e| ErrorObject::bad_args(format!("cannot read squire_gear_path {sg:?}: {e}")))?),
            None => None,
        };
        let info = engine.load_with_squire_gear(&text, Some(path.to_owned()), sg_text.as_deref())?;
        let id = info.identity.build_id.unwrap_or_default();
        self.by_file.lock().unwrap_or_else(|e| e.into_inner()).insert(key, id.clone());
        Ok(id)
    }
}

/// Ready-to-paste Claude Desktop / Codex / Antigravity MCP JSON config (`pob2 serve --mcp --print-config`).
pub fn print_config_json(exe_path: Option<&Path>, pack_path: Option<&Path>) -> Value {
    let command = exe_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| if cfg!(windows) { "pob2.exe".to_owned() } else { "pob2".to_owned() });
    let mut args = vec!["serve".to_owned(), "--mcp".to_owned()];
    if let Some(pack) = pack_path {
        args.push("--pack".to_owned());
        args.push(pack.display().to_string());
    }
    json!({
        "mcpServers": {
            "pob2": {
                "command": command,
                "args": args
            }
        }
    })
}

/// 60 KB JSON-preserving recursive array-halver: shrinks the largest arrays in `val` in half
/// repeatedly (annotating objects/arrays cleanly when trimmed) until `serde_json::to_string(&val)`
/// fits within `max_bytes`, guaranteeing valid JSON output that never blows LLM context limits.
pub fn fit(mut val: Value, max_bytes: usize) -> Value {
    let max_bytes = max_bytes.max(512);
    if serialized_len(&val) <= max_bytes {
        return val;
    }
    let mut trimmed_arrays = 0usize;
    for _ in 0..64 {
        if serialized_len(&val) <= max_bytes {
            break;
        }
        if !halve_largest_array(&mut val) {
            break;
        }
        trimmed_arrays += 1;
    }
    if serialized_len(&val) > max_bytes {
        truncate_long_strings(&mut val, 512);
    }
    if serialized_len(&val) > max_bytes {
        truncate_long_strings(&mut val, 128);
    }
    if trimmed_arrays > 0 {
        if let Value::Object(map) = &mut val {
            map.insert(
                "_mcp_truncated".to_owned(),
                json!({
                    "reason": "response exceeded size cap; largest arrays were halved to preserve valid JSON",
                    "max_bytes": max_bytes,
                    "halving_passes": trimmed_arrays
                }),
            );
            // If adding the notice pushed slightly over, halve once more.
            if serialized_len(&val) > max_bytes {
                let _ = halve_largest_array(&mut val);
            }
        }
    }
    val
}

fn serialized_len(v: &Value) -> usize {
    serde_json::to_string(v).map(|s| s.len()).unwrap_or(usize::MAX)
}

/// Find the array with the largest serialized footprint (with len > 1) and halve its length.
fn halve_largest_array(v: &mut Value) -> bool {
    let mut best_path: Vec<PathStep> = Vec::new();
    let mut best_size: usize = 0;
    let mut cur = Vec::new();
    find_largest_array(v, &mut cur, &mut best_path, &mut best_size);
    if best_size == 0 {
        return false;
    }
    let mut target = v;
    for step in best_path {
        target = match (target, step) {
            (Value::Object(m), PathStep::Key(k)) => m.get_mut(&k).expect("valid key"),
            (Value::Array(a), PathStep::Idx(i)) => a.get_mut(i).expect("valid idx"),
            _ => return false,
        };
    }
    if let Value::Array(arr) = target {
        if arr.len() > 1 {
            let keep = (arr.len() / 2).max(1);
            arr.truncate(keep);
            return true;
        }
    }
    false
}

#[derive(Clone)]
enum PathStep {
    Key(String),
    Idx(usize),
}

fn find_largest_array(v: &Value, cur: &mut Vec<PathStep>, best_path: &mut Vec<PathStep>, best_size: &mut usize) {
    match v {
        Value::Array(arr) => {
            if arr.len() > 1 {
                let sz = serialized_len(v);
                if sz > *best_size {
                    *best_size = sz;
                    *best_path = cur.clone();
                }
            }
            for (i, item) in arr.iter().enumerate() {
                cur.push(PathStep::Idx(i));
                find_largest_array(item, cur, best_path, best_size);
                cur.pop();
            }
        }
        Value::Object(map) => {
            for (k, child) in map {
                cur.push(PathStep::Key(k.clone()));
                find_largest_array(child, cur, best_path, best_size);
                cur.pop();
            }
        }
        _ => {}
    }
}

fn truncate_long_strings(v: &mut Value, max_chars: usize) {
    match v {
        Value::String(s) => {
            if s.chars().count() > max_chars {
                let mut out: String = s.chars().take(max_chars).collect();
                out.push_str("...[truncated]");
                *s = out;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                truncate_long_strings(item, max_chars);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                truncate_long_strings(child, max_chars);
            }
        }
        _ => {}
    }
}

fn read_only_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "idempotentHint": true,
        "destructiveHint": false,
        "openWorldHint": false
    })
}

/// The `tools/list` schema for the 10 core tools.
pub fn tool_definitions() -> Value {
    let ann = read_only_annotations();
    json!([
        {
            "name": "pob2_summary",
            "description": "Evaluate a PoE2 build (from build_path, xml/code, or cached build id) and return offence (player + minion), pools, defences, resistances, Spirit reservations, and summary.checks (zero_damage, padding_flags, unread_lines).",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string", "description": "Path to PoB2 XML, share code, GGG JSON, or .build file." },
                    "squire_gear_path": { "type": "string", "description": "Optional squire-gear/1 JSON file path." },
                    "xml": { "type": "string", "description": "Inline PoB2 XML or share code." },
                    "build": { "type": "string", "description": "Previously loaded build id (omit to use latest)." },
                    "main": { "description": "1-based socket group index or gem/label substring." },
                    "preset": { "type": "string", "enum": ["mapping", "boss", "pinnacle", "uber"] },
                    "weapon_set": { "type": "integer", "enum": [1, 2] },
                    "config": { "type": "object", "description": "Per-query config overrides." },
                    "fulldps": { "description": "FullDPS group selection: 'all', 'none', or array of group indices." },
                    "fields": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "pob2_whatif",
            "description": "Evaluate hypothetical edits (add/remove passive nodes, anoint, replace items, or config overrides) and return before/after/delta/pct, red flags, and optional 5-dimension scorecard.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "edits": { "type": "array", "description": "CAP-09 Edit objects (add_nodes, remove_nodes, grant_passive, replace_item, set_config, add_custom_mod)." },
                    "stats": { "type": "array", "items": { "type": "string" }, "description": "Stat selectors to compare (use AllDPS or FullDPS on minion builds)." },
                    "scorecard": { "type": "boolean" },
                    "main": {},
                    "preset": { "type": "string" },
                    "weapon_set": { "type": "integer" },
                    "config": { "type": "object" }
                },
                "required": ["edits"]
            }
        },
        {
            "name": "pob2_weights",
            "description": "Compute character-specific marginal stat weights, sum_to_beat, linearity_check, martial weapon other_bases offsets, --unique roll spreads, and Flux-aware PoE2 1.0 Trade2 weighted-sum URLs.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "slot": { "type": "string", "description": "Single slot (amulet, helmet, sapphire, squire-weapon, ...), batch scope (all|gear|jewels|squire), or comma-separated slots." },
                    "unique": { "type": "string", "description": "Unique item/jewel name to perturb variable roll lines (roll=0 vs roll=1) and build a Unique Trade2 URL." },
                    "mode": { "type": "string", "enum": ["balanced", "damage", "survival"] },
                    "league": { "type": "string" },
                    "max_price": { "type": "number" },
                    "currency": { "type": "string", "description": "divine, chaos, exalted, or relative." },
                    "flux": { "type": "boolean" },
                    "main": {},
                    "preset": { "type": "string" },
                    "config": { "type": "object" }
                }
            }
        },
        {
            "name": "pob2_rank_listings",
            "description": "Rank Trade2 results-page or stacked clipboard item text against a build with exact stat deltas, per-currency Pareto price_steps, and single-RedFlag better_but_break listings.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "text": { "type": "string", "description": "Raw clipboard Trade2 listings or stacked items." },
                    "file": { "type": "string", "description": "Path to file containing clipboard Trade2 listings." },
                    "slot": { "type": "string" },
                    "stat": { "type": "string", "description": "Ranking stat (use AllDPS or FullDPS on minion builds)." },
                    "keep_player_augments": { "type": "boolean" },
                    "limit": { "type": "integer" },
                    "main": {},
                    "preset": { "type": "string" },
                    "config": { "type": "object" }
                }
            }
        },
        {
            "name": "pob2_audit_gear",
            "description": "Single-snapshot weakest-slot gear audit: strip-slot impact, leave-one-mod-out dead-mod detection, and per-slot grade.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "stat": { "type": "string" },
                    "include_jewels": { "type": "boolean" },
                    "main": {},
                    "preset": { "type": "string" },
                    "config": { "type": "object" }
                }
            }
        },
        {
            "name": "pob2_optimize",
            "description": "Optimize support-gem links (kind='links', with no_lineage/exclude) or subtree-aware K-point passive tree respec (kind='respec', with protect_qol and multi-hop bridging).",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "kind": { "type": "string", "enum": ["links", "respec"] },
                    "group": { "type": "integer" },
                    "points": { "type": "integer" },
                    "stat": { "type": "string", "description": "Target stat (default FullDPS; use AllDPS/FullDPS on minion builds)." },
                    "gate": { "type": "boolean" },
                    "no_lineage": { "type": "boolean" },
                    "exclude": { "type": "array", "items": { "type": "string" } },
                    "protect_qol": { "type": "boolean", "description": "Protect AoE, duration, movement speed, reservation efficiency, freeze/chill/clear QoL Notables." },
                    "main": {},
                    "preset": { "type": "string" },
                    "config": { "type": "object" }
                },
                "required": ["kind"]
            }
        },
        {
            "name": "pob2_upgrade",
            "description": "Sweep anoint, support, item, rune, or config upgrades ranked by exact delta of stat (default AllDPS).",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build_path": { "type": "string" },
                    "squire_gear_path": { "type": "string" },
                    "xml": { "type": "string" },
                    "build": { "type": "string" },
                    "kind": { "type": "string", "enum": ["anoint", "support", "item", "rune", "config"] },
                    "stat": { "type": "string" },
                    "group": { "type": "integer" },
                    "slot": { "type": "string" },
                    "limit": { "type": "integer" },
                    "candidates": { "type": "array" },
                    "main": {},
                    "preset": { "type": "string" },
                    "config": { "type": "object" }
                },
                "required": ["kind"]
            }
        },
        {
            "name": "pob2_search",
            "description": "Search the loaded PoE2 Data Pack across nodes, gems, uniques, bases, runes, spectres (monster IDs + base spirit costs), or all.",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "in": { "type": "string", "enum": ["nodes", "gems", "uniques", "bases", "runes", "spectres", "all"] },
                    "limit": { "type": "integer" },
                    "build_path": { "type": "string", "description": "Optional build for node alloc/dist annotations." },
                    "build": { "type": "string" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "pob2_encyclopedia",
            "description": "Query the offline PoE2 1.0 mechanics encyclopedia or trap-check a proposal (check_trap catches PoE1 traps and verified 1.0 impossibilities).",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "topic": { "type": "string" },
                    "check_trap": { "type": "string" },
                    "status": { "type": "string" },
                    "category": { "type": "string" },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "pob2_module",
            "description": "Progressive discovery & dispatch for extended pob2-core modules: call action='list' to inspect available actions (gem_table, rank_gems, nodepower, sockets, breakdown, realism, combo, inspect, groups, config_get, config_schema, export, builds, drop).",
            "annotations": ann,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "description": "'list' or an extended module action name." },
                    "params": { "type": "object", "description": "Parameters for the action (may include build_path / xml)." }
                },
                "required": ["action"]
            }
        }
    ])
}

/// Structured MCP error recovery payload `{error, message, tool, next_tools}`.
fn recovery_error(tool: &str, code: &str, message: &str) -> Value {
    let next_tools: Vec<&str> = match code {
        "no_build" => vec!["pob2_summary", "pob2_module"],
        "unknown_tool" => vec!["pob2_module", "pob2_summary", "pob2_search"],
        "bad_args" => vec!["pob2_encyclopedia", "pob2_search", "pob2_module"],
        "not_found" => vec!["pob2_search", "pob2_encyclopedia"],
        _ => vec!["pob2_summary", "pob2_module"],
    };
    json!({
        "error": code,
        "message": message,
        "tool": tool,
        "next_tools": next_tools,
    })
}

/// Resolve optional `build_path` / `xml` / `code` into a warm engine `build_id` inside `params`.
fn ensure_build_loaded(engine: &Engine, cache: &BuildCache, params: &mut serde_json::Map<String, Value>) -> Result<(), ErrorObject> {
    let squire_path = params
        .remove("squire_gear_path")
        .and_then(|v| v.as_str().map(str::to_owned));
    if let Some(bp) = params.remove("build_path").and_then(|v| v.as_str().map(str::to_owned)) {
        let id = cache.load_path(engine, &bp, squire_path.as_deref())?;
        params.insert("build".into(), json!(id));
        return Ok(());
    }
    if let Some(xml) = params
        .remove("xml")
        .or_else(|| params.remove("code"))
        .and_then(|v| v.as_str().map(str::to_owned))
    {
        let sg_text = match squire_path.as_deref() {
            Some(sg) => Some(std::fs::read_to_string(sg).map_err(|e| ErrorObject::bad_args(format!("cannot read squire_gear_path {sg:?}: {e}")))?),
            None => None,
        };
        let info = engine.load_with_squire_gear(&xml, None, sg_text.as_deref())?;
        if let Some(id) = info.identity.build_id {
            params.insert("build".into(), json!(id));
        }
    }
    Ok(())
}

/// Execute one MCP `tools/call` against `engine`. Returns `(payload, is_error)`.
fn dispatch_tool(engine: &Engine, cache: &BuildCache, name: &str, args: Value) -> (Value, bool) {
    let mut map = match args {
        Value::Object(m) => m,
        Value::Null => serde_json::Map::new(),
        _ => return (recovery_error(name, "bad_args", "arguments must be a JSON object"), true),
    };

    let run = (|| -> Result<Value, ErrorObject> {
        match name {
            "pob2_summary" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("summary", Value::Object(map))
            }
            "pob2_whatif" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("whatif", Value::Object(map))
            }
            "pob2_weights" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("weights", Value::Object(map))
            }
            "pob2_rank_listings" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                if let Some(file) = map.remove("file").and_then(|v| v.as_str().map(str::to_owned)) {
                    let txt = std::fs::read_to_string(&file)
                        .map_err(|e| ErrorObject::bad_args(format!("cannot read listings file {file:?}: {e}")))?;
                    map.insert("text".into(), json!(txt));
                }
                engine.call("rank_listings", Value::Object(map))
            }
            "pob2_audit_gear" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("audit_gear", Value::Object(map))
            }
            "pob2_optimize" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("optimize", Value::Object(map))
            }
            "pob2_upgrade" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("upgrade", Value::Object(map))
            }
            "pob2_search" => {
                ensure_build_loaded(engine, cache, &mut map)?;
                engine.call("search", Value::Object(map))
            }
            "pob2_encyclopedia" => engine.call("encyclopedia", Value::Object(map)),
            "pob2_module" => {
                let action = map
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("list")
                    .trim()
                    .to_owned();
                if action == "list" || action.is_empty() {
                    let modules: Vec<Value> = MODULE_ACTIONS
                        .iter()
                        .map(|(a, desc)| json!({ "action": a, "description": desc }))
                        .collect();
                    return Ok(json!({
                        "core_tools": CORE_TOOLS,
                        "modules": modules,
                    }));
                }
                let mut sub = match map.remove("params") {
                    Some(Value::Object(m)) => m,
                    Some(Value::Null) | None => serde_json::Map::new(),
                    _ => return Err(ErrorObject::bad_args("pob2_module: params must be an object")),
                };
                // Also accept top-level build_path/xml directly for convenience.
                for k in ["build_path", "squire_gear_path", "xml", "code", "build"] {
                    if let Some(v) = map.remove(k) {
                        sub.entry(k.to_owned()).or_insert(v);
                    }
                }
                let method = match action.as_str() {
                    "gem_table" | "gem-table" => "gem_table",
                    "rank_gems" | "rank-gems" => "rank_gems",
                    "nodepower" | "power-report" => "nodepower",
                    "sockets" => "sockets",
                    "breakdown" => {
                        if sub.remove("tree").and_then(|v| v.as_bool()).unwrap_or(false) {
                            "breakdown_tree"
                        } else {
                            "breakdown"
                        }
                    }
                    "breakdown_tree" => "breakdown_tree",
                    "realism" => "realism",
                    "combo" => "combo",
                    "inspect" => "inspect",
                    "groups" => "groups",
                    "config_get" => "config_get",
                    "config_schema" => "config_schema",
                    "export" => "export",
                    "builds" => "builds",
                    "drop" => "drop",
                    other => {
                        return Err(ErrorObject::bad_args(format!(
                            "unknown pob2_module action {other:?}; call action='list' to see supported actions"
                        )));
                    }
                };
                ensure_build_loaded(engine, cache, &mut sub)?;
                engine.call(method, Value::Object(sub))
            }
            other => Err(ErrorObject::new(
                pob2_sdk::ErrorCode::NoMethod,
                format!("unknown tool {other:?}"),
            )),
        }
    })();

    match run {
        Ok(val) => (fit(val, MAX_RESPONSE_BYTES), false),
        Err(err) => {
            let code_str = match err.code {
                pob2_sdk::ErrorCode::NoBuild => "no_build",
                pob2_sdk::ErrorCode::NoMethod => "unknown_tool",
                pob2_sdk::ErrorCode::NotFound => "not_found",
                pob2_sdk::ErrorCode::BadArgs => "bad_args",
                _ => "error",
            };
            (recovery_error(name, code_str, &err.message), true)
        }
    }
}

/// Handle one JSON-RPC 2.0 MCP message. Returns `None` for notifications (no response sent).
pub fn handle_message(engine: &Engine, raw_line: &str) -> Option<Value> {
    let cache = BuildCache::default();
    handle_message_with_cache(engine, &cache, raw_line)
}

fn handle_message_with_cache(engine: &Engine, cache: &BuildCache, raw_line: &str) -> Option<Value> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let msg: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            }));
        }
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    // Notifications have no `id` (e.g. `notifications/initialized`, `notifications/cancelled`).
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id_val = id.unwrap_or(Value::Null);
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let req_ver = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
            let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&req_ver) {
                req_ver
            } else {
                SUPPORTED_PROTOCOL_VERSIONS[0]
            };
            Some(json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "pob2",
                        "version": VERSION
                    },
                    "instructions": INSTRUCTIONS
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "tools/call" => {
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let tool_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (payload, is_error) = dispatch_tool(engine, cache, tool_name, tool_args);
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
            Some(json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }
            }))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {other}")
            }
        })),
    }
}

/// Run the blocking MCP stdio loop over stdin/stdout until EOF.
pub fn run_stdio(engine: &Engine) {
    let cache = BuildCache::default();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if let Some(resp) = handle_message_with_cache(engine, &cache, &line) {
            let mut s = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_owned());
            s.push('\n');
            let mut out = io::stdout().lock();
            if out.write_all(s.as_bytes()).and_then(|_| out.flush()).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineOptions};
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn fit_recursively_halves_arrays_to_stay_under_cap_and_stays_valid_json() {
        let big_rows: Vec<Value> = (0..500)
            .map(|i| json!({ "id": i, "name": format!("Node {i}"), "detail": "x".repeat(200) }))
            .collect();
        let input = json!({ "schema": "pob2/1", "rows": big_rows });
        assert!(serialized_len(&input) > MAX_RESPONSE_BYTES);
        let fitted = fit(input, MAX_RESPONSE_BYTES);
        let s = serde_json::to_string(&fitted).unwrap();
        assert!(s.len() <= MAX_RESPONSE_BYTES, "fitted len {} > cap", s.len());
        let reparsed: Value = serde_json::from_str(&s).unwrap();
        assert!(reparsed["rows"].as_array().unwrap().len() < 500);
        assert!(reparsed.get("_mcp_truncated").is_some());
    }

    #[test]
    fn print_config_outputs_valid_mcp_servers_json() {
        let cfg = print_config_json(Some(Path::new("/usr/local/bin/pob2")), Some(Path::new("/data/poe2-1_0.pack")));
        assert_eq!(cfg["mcpServers"]["pob2"]["command"], "/usr/local/bin/pob2");
        let args = cfg["mcpServers"]["pob2"]["args"].as_array().unwrap();
        assert_eq!(args[0], "serve");
        assert_eq!(args[1], "--mcp");
        assert_eq!(args[2], "--pack");
    }

    #[test]
    fn mcp_handshake_tools_list_and_calls_work_over_warm_engine() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pack_path = root.join("packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return;
        }
        let pack = Arc::new(pob2_data::Pack::open(&pack_path).unwrap());
        let eng = Engine::new(
            pack,
            EngineOptions {
                rules_dir: Some(root.join("packs")),
                ..Default::default()
            },
        );
        let cache = BuildCache::default();

        // 1. initialize (2025-06-18 & 2024-11-05)
        let init = handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(init["result"]["instructions"].as_str().unwrap().contains("AllDPS"));

        let init24 = handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        )
        .unwrap();
        assert_eq!(init24["result"]["protocolVersion"], "2024-11-05");

        // 2. notifications/initialized -> None
        assert!(handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .is_none());

        // 3. ping
        let ping = handle_message_with_cache(&eng, &cache, r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#).unwrap();
        assert_eq!(ping["result"], json!({}));

        // 4. tools/list -> 10 core tools with ToolAnnotations
        let list = handle_message_with_cache(&eng, &cache, r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), CORE_TOOLS.len());
        assert_eq!(tools[0]["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(tools[0]["annotations"]["idempotentHint"], json!(true));

        // 5. tools/call -> pob2_search (spectres) & pob2_module (list + gem_table) & error recovery
        let search_resp = handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"pob2_search","arguments":{"query":"Vaal Guard","in":"spectres"}}}"#,
        )
        .unwrap();
        assert_eq!(search_resp["result"]["isError"], json!(false));
        let search_body: Value = serde_json::from_str(search_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(!search_body["results"].as_array().unwrap().is_empty());

        let mod_list = handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"pob2_module","arguments":{"action":"list"}}}"#,
        )
        .unwrap();
        assert_eq!(mod_list["result"]["isError"], json!(false));
        let mod_body: Value = serde_json::from_str(mod_list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(mod_body["modules"].as_array().unwrap().len() >= 10);

        let err_resp = handle_message_with_cache(
            &eng,
            &cache,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"pob2_summary","arguments":{}}}"#,
        )
        .unwrap();
        assert_eq!(err_resp["result"]["isError"], json!(true));
        let err_body: Value = serde_json::from_str(err_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(err_body["tool"], "pob2_summary");
        assert!(!err_body["next_tools"].as_array().unwrap().is_empty());
    }
}
