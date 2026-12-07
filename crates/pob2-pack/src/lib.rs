//! pob2-pack — offline Data Pack compiler (CAP-01 §5): Raw IR JSON produced by
//! `tools/pack-exporter/export.lua` → validate → normalise → compile → `packs/*.pack` +
//! `coverage.json`. Same Raw IR ⇒ byte-identical pack (C2).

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
// @spec CAP-01#5, CAP-01#6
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

// @spec CAP-01#6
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
// @spec CAP-01#6, CAP-03#6.1, CAP-10#6.2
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
// @spec CAP-01#6, CAP-01#12.1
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
// @spec CAP-01#5.1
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
