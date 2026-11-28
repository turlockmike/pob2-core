//! Raw IR loading (manifest + 15 domain files from tools/pack-exporter/export.lua) and JSON helpers.

use pob2_data::format::{hex, sha256};
use serde_json::{Map, Value as J};
use std::collections::BTreeMap;
use std::path::Path;

pub const IR_SCHEMA: u64 = 1;
pub const DOMAINS: [&str; 15] = [
    "bases",
    "config",
    "constants",
    "emotions",
    "gems",
    "globals",
    "legion",
    "modcache",
    "mods",
    "monsters",
    "poe1_leftovers",
    "runes",
    "skills",
    "trees",
    "uniques",
];

#[derive(Debug, Clone)]
pub struct Hook {
    pub hook_id: String,
    pub owner: String,
    pub kind: String,
    pub source_file: String,
    pub line: u32,
    pub domain: String,
}

#[derive(Debug)]
pub struct Domain {
    pub data: J,
    pub hooks: Vec<Hook>,
    pub sources: Vec<String>,
    pub bytes: usize,
}

#[derive(Debug)]
pub struct RawIr {
    pub manifest: J,
    pub domains: BTreeMap<String, Domain>,
}

impl RawIr {
    // @spec CAP-01#5.1
    pub fn data(&self, domain: &str) -> &J {
        &self.domains[domain].data
    }
    // @spec CAP-01#5.1
    pub fn manifest_str(&self, key: &str) -> String {
        self.manifest.get(key).and_then(J::as_str).unwrap_or("unknown").to_owned()
    }
}

/// Load and integrity-check a Raw IR directory. Any failure here is fatal (the IR is
/// unusable as a whole); per-entity problems are reported later as diagnostics.
// @spec CAP-01#5.1, CAP-01#5.2
pub fn load(dir: &Path) -> Result<RawIr, String> {
    let read = |name: &str| -> Result<Vec<u8>, String> {
        std::fs::read(dir.join(name)).map_err(|e| format!("{}: {e}", dir.join(name).display()))
    };
    let manifest: J = serde_json::from_slice(&read("manifest.json")?).map_err(|e| format!("manifest.json: {e}"))?;
    let schema = manifest.get("ir_schema").and_then(J::as_u64);
    if schema != Some(IR_SCHEMA) {
        return Err(format!("manifest.json: ir_schema {schema:?}, this compiler reads {IR_SCHEMA}"));
    }
    let listed: BTreeMap<String, String> = manifest
        .get("domains")
        .and_then(J::as_array)
        .ok_or("manifest.json: missing domains list")?
        .iter()
        .filter_map(|d| Some((d.get("name")?.as_str()?.to_owned(), d.get("sha256")?.as_str()?.to_owned())))
        .collect();
    let mut domains = BTreeMap::new();
    for name in DOMAINS {
        let want = listed.get(name).ok_or_else(|| format!("manifest.json: domain {name} is not listed"))?;
        let bytes = read(&format!("{name}.json"))?;
        let got = hex(&sha256(&bytes));
        if &got != want {
            return Err(format!("{name}.json: sha256 {got} does not match manifest {want}"));
        }
        let doc: J = serde_json::from_slice(&bytes).map_err(|e| format!("{name}.json: {e}"))?;
        if doc.get("domain").and_then(J::as_str) != Some(name) || doc.get("ir_schema").and_then(J::as_u64) != Some(IR_SCHEMA) {
            return Err(format!("{name}.json: domain/ir_schema header mismatch"));
        }
        let hooks = doc
            .get("hooks")
            .and_then(J::as_array)
            .map(|a| {
                a.iter()
                    .map(|h| Hook {
                        hook_id: s(h, "hook_id").unwrap_or_default().to_owned(),
                        owner: s(h, "owner").unwrap_or_default().to_owned(),
                        kind: s(h, "kind").unwrap_or_default().to_owned(),
                        source_file: s(h, "source_file").unwrap_or_default().to_owned(),
                        line: h.get("line").and_then(J::as_u64).unwrap_or(0) as u32,
                        domain: name.to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sources = doc
            .get("sources")
            .and_then(J::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let data = match doc {
            J::Object(mut m) => m.remove("data").unwrap_or(J::Null),
            _ => J::Null,
        };
        domains.insert(name.to_owned(), Domain { data, hooks, sources, bytes: bytes.len() });
    }
    Ok(RawIr { manifest, domains })
}

// ---- small JSON accessors ---------------------------------------------------------

// @spec CAP-01#5
pub fn s<'a>(v: &'a J, key: &str) -> Option<&'a str> {
    v.get(key).and_then(J::as_str)
}
// @spec CAP-01#5
pub fn f(v: &J, key: &str) -> Option<f64> {
    v.get(key).and_then(J::as_f64)
}
// @spec CAP-01#5
pub fn b(v: &J, key: &str) -> bool {
    v.get(key).and_then(J::as_bool).unwrap_or(false)
}
// @spec CAP-01#5
pub fn obj<'a>(v: &'a J, key: &str) -> Option<&'a Map<String, J>> {
    v.get(key).and_then(J::as_object)
}
// @spec CAP-01#5
pub fn arr<'a>(v: &'a J, key: &str) -> &'a [J] {
    v.get(key).and_then(J::as_array).map(Vec::as_slice).unwrap_or(&[])
}
// @spec CAP-01#5
pub fn strs<'a>(v: &'a J, key: &str) -> Vec<&'a str> {
    arr(v, key).iter().filter_map(J::as_str).collect()
}
// @spec CAP-01#5
pub fn nums(v: &J, key: &str) -> Vec<f64> {
    arr(v, key).iter().filter_map(J::as_f64).collect()
}
/// Keys of a `{key: true}` set object, in sorted order, keeping only `true` members.
// @spec CAP-01#5
pub fn true_keys<'a>(v: &'a J, key: &str) -> Vec<&'a str> {
    obj(v, key).map(|m| m.iter().filter(|(_, x)| x.as_bool() == Some(true)).map(|(k, _)| k.as_str()).collect()).unwrap_or_default()
}
/// Numbered line fields `"1"`, `"2"`, ... in numeric order.
// @spec CAP-01#5
pub fn numbered_lines(v: &J) -> Vec<&str> {
    let mut out = Vec::new();
    for i in 1.. {
        match v.get(i.to_string()).and_then(J::as_str) {
            Some(line) => out.push(line),
            None => break,
        }
    }
    out
}
