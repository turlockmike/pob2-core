//! Phase 10 combo/optimize, pack search, nodepower/anoint/support sweeps, and upgrade sweep commands.

use std::time::Instant;

use pob2_sdk::*;
use serde_json::{json, Value};

use super::args::Args;
use super::inspect::{node_ref, strip_identity, summary_params};
use super::io_cmd::engine_for;
use super::{bad_input, emit_result, load_build, read_build, read_squire_gear, usage};

/// `combo` / `optimize` params of the command flags.
pub fn phase10_params(method: &str, args: &Args) -> Result<Value, String> {
    let sp = summary_params(args);
    let mut v = json!({});
    for (k, x) in [
        ("main", sp.main.clone()),
        ("preset", sp.preset.clone().map(Value::from)),
        ("weapon_set", sp.weapon_set.map(Value::from)),
        ("rulesVersion", sp.rules_version.clone().map(Value::from)),
    ] {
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
        if args.no_lineage {
            v["no_lineage"] = json!(true);
        }
        if !args.exclude.is_empty() {
            v["exclude"] = json!(args.exclude);
        }
        if args.protect_qol {
            v["protect_qol"] = json!(true);
        }
    }
    Ok(v)
}

/// `pob2 combo BUILD …` / `pob2 optimize BUILD …` on a one-shot engine.
pub(super) fn phase10_cmd(method: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{method} needs exactly one BUILD")) };
    let params = match phase10_params(method, args) {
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
        let mut v = engine.call(method, params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 search [BUILD] QUERY`: CAP-11 §8 search of the pack (BUILD annotates node hits).
pub(super) fn search_cmd(args: &Args, started: Instant) -> i32 {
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

/// Base-snapshot members shared by the sweep commands: `--main`, `--preset`, `--config`,
/// `--weapon-set`, `--threads` and `--fulldps` (groups ⇒ `fulldps_groups`). Returns the
/// `fulldps` flag (`None` = the engine default for the stat).
fn sweep_base(args: &Args, other: &mut std::collections::BTreeMap<String, Value>) -> Option<bool> {
    let sp = summary_params(args);
    for (k, v) in [
        ("main", sp.main.clone()),
        ("preset", sp.preset.clone().map(Value::from)),
        ("weapon_set", sp.weapon_set.map(Value::from)),
        ("rulesVersion", sp.rules_version.clone().map(Value::from)),
        ("config", sp.config.clone().map(|c| json!(c))),
        ("threads", args.threads.map(Value::from)),
    ] {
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
fn single_stat(args: &Args) -> Result<Option<String>, String> {
    match args.stats.as_slice() {
        [] => Ok(None),
        [s] => Ok(Some(s.clone())),
        _ => Err("sweeps take one --stat".into()),
    }
}

/// Node ids of `--ids` (numbers only: sweep targets are node hashes).
fn sweep_ids(args: &Args) -> Result<Option<Vec<u32>>, String> {
    if args.ids.is_empty() {
        return Ok(None);
    }
    args.ids.iter().map(|s| s.parse::<u32>().map_err(|_| format!("--ids {s}: sweep targets are node ids"))).collect::<Result<Vec<_>, _>>().map(Some)
}

/// `nodepower` params of the `nodepower` / `power-report` command flags.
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
pub(super) fn sweep_cmd(cmd: &str, args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else { return usage(&format!("{cmd} needs exactly one BUILD")) };
    let p = match nodepower_params(cmd, args) {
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
        let mut v = engine.call("nodepower", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `upgrade` params of the `upgrade` command flags (`kind` from `--kind` or the positional
/// `upgrade KIND BUILD` form; `--item FILE` texts become item candidates).
pub fn upgrade_params(kind: &str, args: &Args, items: Vec<String>) -> Result<UpgradeParams, String> {
    if args.limit == Some(0) {
        return Err("--limit needs an integer >= 1".into());
    }
    let kind: UpgradeKind = serde_json::from_value(json!(kind)).map_err(|_| format!("upgrade kind {kind}: expected one of {}", UPGRADE_KINDS.join(", ")))?;
    let mut other = std::collections::BTreeMap::new();
    if let Some(f) = sweep_base(args, &mut other) {
        other.insert("fulldps".to_owned(), json!(f));
    }
    let stat = single_stat(args)?;
    // When sweeping support gems for an explicit `--group G` without `--main`, auto-target
    // main=G for main-skill-scoped stats (`AllDPS`/`CombinedDPS`/default) so non-main groups
    // don't silently return 0.0 deltas.
    if kind == UpgradeKind::Support
        && args.main.is_none()
        && args.group.is_some()
        && matches!(stat.as_deref(), None | Some("AllDPS") | Some("CombinedDPS"))
    {
        if let Some(g) = args.group {
            other.insert("main".to_owned(), json!(g));
        }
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
        stat,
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
pub(super) fn upgrade_cmd(args: &Args, started: Instant) -> i32 {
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
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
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

/// `pob2 weights BUILD --slot S …`: character-specific marginal stat weights + Flux-aware
/// PoE2 1.0 Trade2 Weighted Sum link.
pub(super) fn weights_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else {
        return usage("weights needs BUILD --slot S");
    };
    let slot = args.slot.clone().unwrap_or_else(|| "Amulet".to_owned());
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let sp = summary_params(args);
    let mut params = json!({
        "slot": slot,
        "flux": !args.no_flux,
    });
    if let Some(m) = &args.mode {
        params["mode"] = json!(m);
    }
    if let Some(l) = &args.league {
        params["league"] = json!(l);
    }
    if let Some(p) = args.max_price {
        params["max_price"] = json!(p);
    }
    if let Some(c) = &args.currency {
        params["currency"] = json!(c);
    }
    if let Some(e) = args.min_es {
        params["min_es"] = json!(e);
    }
    if let Some(m) = args.min_minion {
        params["min_minion"] = json!(m);
    }
    if let Some(w) = args.min_weight {
        params["min_weight"] = json!(w);
    }
    if let Some(u) = &args.unique {
        params["unique"] = json!(u);
    }
    if let Some(m) = sp.main {
        params["main"] = m;
    }
    if let Some(p) = sp.preset {
        params["preset"] = json!(p);
    }
    if let Some(c) = sp.config {
        params["config"] = json!(c);
    }
    if let Some(ws) = sp.weapon_set {
        params["weapon_set"] = json!(ws);
    }
    if let Some(rv) = sp.rules_version {
        params["rulesVersion"] = json!(rv);
    }
    if let Some(fd) = sp.fulldps {
        params["fulldps_groups"] = fd;
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
        let mut v = engine.call("weights", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 sockets BUILD [--radius R] [--max-hops N] [--limit N]`: rank passive tree Jewel Sockets
/// by Notable/Small Passive density inside the chosen radius + shortest-path hops from the build.
pub(super) fn sockets_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else {
        return usage("sockets needs exactly one BUILD");
    };
    let text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let mut params = json!({});
    if let Some(rad) = &args.radius {
        params["radius"] = json!(rad);
    }
    if let Some(mh) = args.max_hops {
        params["max_hops"] = json!(mh);
    }
    if let Some(lim) = args.limit {
        params["limit"] = json!(lim);
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &text, squire_json.as_deref())?;
        let mut v = engine.call("sockets", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 rank-listings BUILD [--file FILE|-] [--slot SLOT] [--stat STAT] [--preset P] [--config k=v]...`:
/// zero-API clipboard Trade2 results-page & stacked item ranker.
pub(super) fn rank_listings_cmd(args: &Args, started: Instant) -> i32 {
    let (build, file_src) = match (args.pos.as_slice(), args.file.as_deref()) {
        ([_, build], Some(f)) => (build.as_str(), f),
        ([_, build, f], None) => (build.as_str(), f.as_str()),
        _ => return usage("rank-listings needs BUILD --file FILE|-"),
    };
    if build == "-" && file_src == "-" {
        return bad_input("rank-listings cannot read both BUILD and --file from stdin ('-')");
    }
    let build_text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let listings_text = match read_build(file_src) {
        Ok(t) => t,
        Err(e) => return bad_input(&e.replace("BUILD file", "listings file")),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let stat = match single_stat(args) {
        Ok(s) => s,
        Err(e) => return usage(&e),
    };
    let sp = summary_params(args);
    let mut params = json!({
        "text": listings_text,
        "keep_player_augments": !args.no_keep_runes,
    });
    if let Some(s) = &args.slot {
        params["slot"] = json!(s);
    }
    if let Some(s) = stat {
        params["stat"] = json!(s);
    }
    if let Some(lim) = args.limit {
        params["limit"] = json!(lim);
    }
    if let Some(th) = args.threads.or(args.workers) {
        params["threads"] = json!(th);
    }
    if let Some(m) = sp.main {
        params["main"] = m;
    }
    if let Some(p) = sp.preset {
        params["preset"] = json!(p);
    }
    if let Some(c) = sp.config {
        params["config"] = json!(c);
    }
    if let Some(ws) = sp.weapon_set {
        params["weapon_set"] = json!(ws);
    }
    if let Some(rv) = sp.rules_version {
        params["rulesVersion"] = json!(rv);
    }
    if let Some(fd) = sp.fulldps {
        params["fulldps_groups"] = fd;
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &build_text, squire_json.as_deref())?;
        let mut v = engine.call("rank_listings", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 audit-gear BUILD [--stat STAT] [--include-jewels] [--main G] [--preset P] [--config k=v]...`:
/// single-snapshot weakest-slot gear audit (strip-slot impact, leave-one-mod-out dead-mod detection, grade).
pub(super) fn audit_gear_cmd(args: &Args, started: Instant) -> i32 {
    let [_, build] = args.pos.as_slice() else {
        return usage("audit-gear needs exactly one BUILD");
    };
    let build_text = match read_build(build) {
        Ok(t) => t,
        Err(e) => return bad_input(&e),
    };
    let squire_json = match read_squire_gear(args) {
        Ok(s) => s,
        Err(e) => return bad_input(&e),
    };
    let stat = match single_stat(args) {
        Ok(s) => s,
        Err(e) => return usage(&e),
    };
    let sp = summary_params(args);
    let mut params = json!({
        "include_jewels": args.include_jewels,
    });
    if let Some(s) = stat {
        params["stat"] = json!(s);
    }
    if let Some(th) = args.threads.or(args.workers) {
        params["threads"] = json!(th);
    }
    if let Some(m) = sp.main {
        params["main"] = m;
    }
    if let Some(p) = sp.preset {
        params["preset"] = json!(p);
    }
    if let Some(c) = sp.config {
        params["config"] = json!(c);
    }
    if let Some(ws) = sp.weapon_set {
        params["weapon_set"] = json!(ws);
    }
    if let Some(rv) = sp.rules_version {
        params["rulesVersion"] = json!(rv);
    }
    if let Some(fd) = sp.fulldps {
        params["fulldps_groups"] = fd;
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        load_build(&engine, &build_text, squire_json.as_deref())?;
        let mut v = engine.call("audit_gear", params)?;
        strip_identity(&mut v);
        Ok(v)
    })();
    emit_result(r, args, started)
}

/// `pob2 gem-table GEM [--levels 1-40] [--quality Q]`: 1–40 gem scaling table over `SkillCatalog`.
pub(super) fn gem_table_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() < 2 {
        return usage("gem-table needs GEM [--levels 1-40]");
    }
    let gem = args.pos[1..].join(" ");
    let mut params = json!({ "gem": gem });
    if let Some(l) = &args.levels {
        params["levels"] = json!(l);
    }
    if let Some(q) = args.quality {
        params["quality"] = json!(q);
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.call("gem_table", params)
    })();
    emit_result(r, args, started)
}

/// `pob2 rank-gems [--level 20] [--metric attack_mult|spell_dmg|mana|spirit] [--limit N]`:
/// cross-gem ranking over `SkillCatalog`.
pub(super) fn rank_gems_cmd(args: &Args, started: Instant) -> i32 {
    if args.pos.len() > 1 {
        return usage("rank-gems takes no positional arguments");
    }
    let mut params = json!({});
    if let Some(lv) = args.level {
        params["level"] = json!(lv);
    }
    if let Some(m) = &args.metric {
        params["metric"] = json!(m);
    }
    if let Some(lim) = args.limit {
        params["limit"] = json!(lim);
    }
    let r = (|| -> Result<Value, ErrorObject> {
        let engine = engine_for(args, started)?;
        engine.call("rank_gems", params)
    })();
    emit_result(r, args, started)
}
