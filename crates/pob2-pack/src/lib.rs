//! pob2-pack — offline Data Pack compiler (CAP-01 §5): Raw IR JSON produced by
//! `tools/pack-exporter/export.lua` → validate → normalise → compile → `packs/*.pack` +
//! `coverage.json`. Same Raw IR ⇒ byte-identical pack (C2).

pub mod compile;
pub mod ir;
pub mod testkit;

use pob2_data::Diagnostic;
use serde_json::Value as J;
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
