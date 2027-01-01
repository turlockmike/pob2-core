//! pob2-pack — offline Data Pack compiler (CAP-01 §5): Raw IR JSON produced by
//! `tools/pack-exporter/export.lua` → validate → normalise → compile → `packs/*.pack` +
//! `coverage.json`. Same Raw IR ⇒ byte-identical pack (C2).

#![forbid(unsafe_code)]

pub mod compile;
pub mod ir;
pub mod testkit;

use pob2_data::Diagnostic;
use serde_json::Value as J;
use std::borrow::Cow;
use std::path::Path;
use std::process::Command;

/// A compiled pack.
pub struct Built {
    pub bytes: Vec<u8>,
    pub pack_hash: String,
    /// Coverage report including `pack_hash` (what `coverage.json` contains).
    pub coverage: J,
    pub diagnostics: Vec<Diagnostic>,
}

/// Compile a Raw IR directory into pack bytes.
pub fn build_from_ir_dir(dir: &Path) -> Result<Built, String> {
    let ir = ir::load(dir)?;
    let out = compile::compile(&ir);
    let (bytes, hash) = out.contents.encode(&out.meta).map_err(|e| e.to_string())?;
    let pack_hash = pob2_data::format::hex(&hash);
    let mut coverage = out.coverage;
    if let J::Object(m) = &mut coverage {
        m.insert("pack_hash".into(), J::String(pack_hash.clone()));
        m.insert("pack_bytes".into(), J::from(bytes.len()));
    }
    Ok(Built { bytes, pack_hash, coverage, diagnostics: out.diagnostics })
}

fn maybe_inflate<'a>(name: &str, bytes: &'a [u8]) -> Result<Cow<'a, [u8]>, String> {
    let looks_plain = bytes.starts_with(pob2_mods::rules::POSTCARD_MAGIC)
        || bytes.starts_with(pob2_calc::config::CONFIG_RULES_POSTCARD_MAGIC)
        || bytes.iter().find(|b| !b.is_ascii_whitespace()).copied() == Some(b'{');
    if looks_plain {
        Ok(Cow::Borrowed(bytes))
    } else {
        pob2_data::format::inflate(name, bytes)
            .map(Cow::Owned)
            .map_err(|e| format!("inflate {name}: {e}"))
    }
}

/// Compile `parser-rules.json` and `config-rules.json` (or already-compiled postcard / `.deflate`
/// bytes) into deterministic binary `postcard` payloads (`P2PR\x01` / `P2CR\x01`) for embedding
/// in a schema 2 single-file Data Pack.
pub fn compile_rules(parser_rules: &[u8], config_rules: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let p_raw = maybe_inflate("parser_rules", parser_rules)?;
    let c_raw = maybe_inflate("config_rules", config_rules)?;
    let p_bin = pob2_mods::rules::RuleSet::from_bytes(&p_raw)
        .and_then(|r| r.to_postcard())
        .map_err(|e| format!("compile parser rules: {e}"))?;
    let c_bin = pob2_calc::config::ConfigRules::from_bytes(&c_raw)
        .and_then(|r| r.to_postcard())
        .map_err(|e| format!("compile config rules: {e}"))?;
    Ok((p_bin, c_bin))
}

/// Compile and fold `parser-rules.json` / `config-rules.json` bytes into a built pack (schema 2
/// single-file pack, binary `postcard` + deflate); the coverage report's `pack_hash` /
/// `pack_bytes` follow the new bytes.
pub fn embed_rules(built: Built, parser_rules: &[u8], config_rules: &[u8]) -> Result<Built, String> {
    let (p_bin, c_bin) = compile_rules(parser_rules, config_rules)?;
    let (bytes, hash) = pob2_data::format::with_optional_sections(&built.bytes, &[("parser_rules", &p_bin), ("config_rules", &c_bin)]).map_err(|e| e.to_string())?;
    let pack_hash = pob2_data::format::hex(&hash);
    let mut coverage = built.coverage;
    if let J::Object(m) = &mut coverage {
        m.insert("pack_hash".into(), J::String(pack_hash.clone()));
        m.insert("pack_bytes".into(), J::from(bytes.len()));
        m.insert("embedded_rules".into(), J::Bool(true));
    }
    Ok(Built { bytes, pack_hash, coverage, diagnostics: built.diagnostics })
}

/// Run the LuaJIT exporter (offline only; never part of the `pob2` runtime, C1).
pub fn run_exporter(luajit: &str, exporter: &Path, fork: &Path, out: &Path) -> Result<(), String> {
    let status = Command::new(luajit)
        .arg(exporter)
        .arg("--fork")
        .arg(fork)
        .arg("--out")
        .arg(out)
        .status()
        .map_err(|e| format!("cannot run {luajit}: {e}"))?;
    if !status.success() {
        return Err(format!("exporter failed with {status}"));
    }
    Ok(())
}

/// PoB2's `ModCache.lua` verdicts of a reference pack (`pob2-pack dump-modcache`): each line's mod
/// list (`null` when PoB2 cannot parse it) and unparsed remainder.
pub fn modcache_json(pack: &pob2_data::Pack) -> Result<J, String> {
    let syms = pack.symbols();
    let lines = &pack.modcache().map_err(|e| e.to_string())?.lines;
    if lines.is_empty() {
        return Err("the pack has no ModCache; build it from a Path of Building checkout".into());
    }
    Ok(lines.iter().map(|l| serde_json::json!([syms.get(l.line), l.parsed.then(|| l.mods.to_json(syms)), l.extra.as_sym().map(|x| syms.get(x))])).collect())
}

/// The items section of a pack as JSON with every symbol resolved (`pob2-pack dump-items`), so two
/// packs, or a pack and another tool's export, can be compared by ID.
pub fn items_json(pack: &pob2_data::Pack) -> J {
    let strs = |v: &[pob2_data::Sym]| -> Vec<&str> { v.iter().map(|&s| pack.str(s)).collect() };
    let it = pack.items();
    serde_json::json!({
        "bases": it.bases.iter().map(|b| serde_json::json!({
            "name": pack.str(b.name), "type": pack.str(b.item_type), "sub_type": pack.opt_str(b.sub_type),
            "tags": strs(&b.tags), "implicit": pack.opt_str(b.implicit), "quality": b.quality,
            "socket_limit": b.socket_limit, "spirit": b.spirit, "charm_limit": b.charm_limit,
            "hidden": b.hidden, "extra": b.extra.to_json(pack.symbols()),
        })).collect::<Vec<_>>(),
        "affixes": it.affixes.iter().map(|a| serde_json::json!({
            "id": pack.str(a.id), "pool": pack.str(a.pool), "kind": pack.opt_str(a.kind), "affix": pack.opt_str(a.affix),
            "group": pack.opt_str(a.group), "level": a.level, "lines": strs(&a.lines), "stat_order": a.stat_order,
            "mod_tags": strs(&a.mod_tags), "weight_keys": strs(&a.weight_keys), "weight_vals": a.weight_vals,
            "extra": a.extra.to_json(pack.symbols()),
        })).collect::<Vec<_>>(),
        "uniques": it.uniques.iter().map(|u| serde_json::json!({
            "name": pack.str(u.name), "base": pack.str(u.base), "base_resolved": u.base_resolved,
            "variants": strs(&u.variants), "implicits": u.implicits, "lines": strs(&u.lines),
            "meta": u.meta.iter().map(|&(k, v)| [pack.str(k), pack.str(v)]).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "runes": it.runes.iter().map(|r| serde_json::json!({
            "name": pack.str(r.name), "slot": pack.str(r.slot), "kind": pack.str(r.kind), "level_req": r.level_req,
            "lines": strs(&r.lines), "bonded_lines": strs(&r.bonded_lines), "limit": r.limit,
        })).collect::<Vec<_>>(),
    })
}

/// The gems and skills of a pack as JSON, keyed by ID (`pob2-pack dump-skills`).
pub fn skills_json(pack: &pob2_data::Pack) -> Result<J, String> {
    let details = pack.skill_details().map_err(|e| e.to_string())?;
    let list = pack.skills();
    let types = |v: &[u32]| v.iter().copied().collect::<std::collections::BTreeSet<_>>();
    let strs = |v: &[pob2_data::Sym]| -> Vec<&str> { v.iter().map(|&s| pack.str(s)).collect() };
    let gems = list.gems.iter().map(|g| {
        let gem = serde_json::json!({
            "name": pack.str(g.name), "effect": pack.str(g.granted_effect_id), "additional": strs(&g.additional_granted_effects),
            "support": g.support, "tags": strs(&g.tags), "req": [g.req_str, g.req_dex, g.req_int], "tier": g.tier,
        });
        (pack.str(g.id).to_string(), gem)
    });
    let skills = list.skills.iter().zip(&details.details).map(|(s, d)| {
        let skill = serde_json::json!({
            "name": pack.str(s.name), "support": s.support, "types": types(&s.skill_types), "minions": strs(&s.minion_list),
            "hooks": strs(&s.hooks), "detail": d.to_json(pack.symbols()),
        });
        (pack.str(s.id).to_string(), skill)
    });
    Ok(serde_json::json!({"gems": gems.collect::<serde_json::Map<_, _>>(), "skills": skills.collect::<serde_json::Map<_, _>>()}))
}
