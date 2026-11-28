//! Binary Data Pack container (CAP-01 §6).
//!
//! ```text
//! offset 0   magic "POB2PACK"            8 bytes
//!        8   pack schema version         u32 LE
//!       12   header length H             u32 LE
//!       16   header (postcard PackHeader) H bytes
//!   16 + H   section bodies (postcard), contiguous, offsets relative to this point
//! ```
//!
//! The content hash is SHA-256 over the header metadata and, for every section in order,
//! its name, length and SHA-256 digest; it therefore covers all section bytes. Opening a
//! pack checks magic, schema, bounds and the section-table hash (cheap); [`verify_bodies`]
//! re-hashes every section body (`--verify`, not on the hot path).

use crate::diag::Diagnostic;
use crate::sym::SymbolTable;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"POB2PACK";
/// Bump on any incompatible change of the container or of a section's layout.
pub const PACK_SCHEMA_VERSION: u32 = 1;
pub const COMPILER_VERSION: &str = concat!("pob2-pack/", env!("CARGO_PKG_VERSION"));
pub const ATTRIBUTION: &str = "Game data extracted from Path of Building Community (PoE2) \
(https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2, MIT). Path of Exile 2 data \
and names are the property of Grinding Gear Games.";

/// Section names in file order. Every pack carries all of them.
pub const SECTION_NAMES: [&str; 14] = [
    "symbols",
    "trees",
    "items",
    "items_extra",
    "skills",
    "skill_details",
    "monsters",
    "world",
    "constants",
    "config",
    "modcache",
    "hooks",
    "indexes",
    "coverage",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionEntry {
    pub name: String,
    pub offset: u64,
    pub len: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackHeader {
    /// Game version label derived from the latest tree version (`0_5` ⇒ `0.5`).
    pub game_version: String,
    pub fork_commit: String,
    pub exporter_version: String,
    pub compiler_version: String,
    pub ir_schema: u32,
    pub tree_versions: Vec<String>,
    pub latest_tree_version: String,
    pub attribution: String,
    pub content_hash: [u8; 32],
    pub sections: Vec<SectionEntry>,
}

/// Header metadata supplied by the compiler (hash and section table are filled in by [`encode`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderMeta {
    pub game_version: String,
    pub fork_commit: String,
    pub exporter_version: String,
    pub ir_schema: u32,
    pub tree_versions: Vec<String>,
    pub latest_tree_version: String,
}

/// Pack-level failure. `code` is a stable diagnostic code (`pack.schema_mismatch`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackError {
    pub code: &'static str,
    pub message: String,
}

impl PackError {
    // @spec CAP-01#6
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        PackError { code, message: message.into() }
    }
    // @spec CAP-01#10, README#5.3
    pub fn to_diagnostic(&self, subject: &str) -> Diagnostic {
        Diagnostic::error(self.code, "CAP-01", subject, self.message.clone())
    }
}

impl std::fmt::Display for PackError {
    // @spec CAP-01#6
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PackError {}

// @spec CAP-01#6
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

// @spec CAP-01#6
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

// @spec CAP-01#6
fn content_hash(h: &PackHeader) -> [u8; 32] {
    let mut d = Sha256::new();
    d.update(b"pob2-pack-content/1\0");
    d.update(PACK_SCHEMA_VERSION.to_le_bytes());
    for field in [&h.game_version, &h.fork_commit, &h.exporter_version, &h.compiler_version, &h.latest_tree_version, &h.attribution] {
        d.update((field.len() as u64).to_le_bytes());
        d.update(field.as_bytes());
    }
    d.update(h.ir_schema.to_le_bytes());
    d.update((h.tree_versions.len() as u64).to_le_bytes());
    for v in &h.tree_versions {
        d.update((v.len() as u64).to_le_bytes());
        d.update(v.as_bytes());
    }
    for s in &h.sections {
        d.update((s.name.len() as u64).to_le_bytes());
        d.update(s.name.as_bytes());
        d.update(s.len.to_le_bytes());
        d.update(s.sha256);
    }
    d.finalize().into()
}

// @spec CAP-01#6
pub fn encode_section<T: Serialize>(name: &str, value: &T) -> Result<Vec<u8>, PackError> {
    postcard::to_stdvec(value).map_err(|e| PackError::new("pack.encode_failed", format!("section {name}: {e}")))
}

// @spec CAP-01#6
pub fn decode_section<T: DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T, PackError> {
    postcard::from_bytes(bytes).map_err(|e| PackError::new("pack.corrupt", format!("section {name} does not decode: {e}")))
}

/// Assemble a pack from already-encoded sections (in [`SECTION_NAMES`] order).
/// Returns the pack bytes and the content hash.
// @spec CAP-01#6, CAP-01#12.1
pub fn encode(meta: &HeaderMeta, sections: &[(&str, Vec<u8>)]) -> Result<(Vec<u8>, [u8; 32]), PackError> {
    let names: Vec<&str> = sections.iter().map(|(n, _)| *n).collect();
    if names != SECTION_NAMES {
        return Err(PackError::new("pack.encode_failed", format!("sections must be {SECTION_NAMES:?}, got {names:?}")));
    }
    let mut entries = Vec::with_capacity(sections.len());
    let mut offset = 0u64;
    for (name, body) in sections {
        entries.push(SectionEntry { name: (*name).to_owned(), offset, len: body.len() as u64, sha256: sha256(body) });
        offset += body.len() as u64;
    }
    let mut header = PackHeader {
        game_version: meta.game_version.clone(),
        fork_commit: meta.fork_commit.clone(),
        exporter_version: meta.exporter_version.clone(),
        compiler_version: COMPILER_VERSION.to_owned(),
        ir_schema: meta.ir_schema,
        tree_versions: meta.tree_versions.clone(),
        latest_tree_version: meta.latest_tree_version.clone(),
        attribution: ATTRIBUTION.to_owned(),
        content_hash: [0; 32],
        sections: entries,
    };
    header.content_hash = content_hash(&header);
    let hbytes = encode_section("header", &header)?;
    let mut out = Vec::with_capacity(16 + hbytes.len() + offset as usize);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&PACK_SCHEMA_VERSION.to_le_bytes());
    out.extend_from_slice(&(hbytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&hbytes);
    for (_, body) in sections {
        out.extend_from_slice(body);
    }
    Ok((out, header.content_hash))
}

/// Parse and check the container: magic, schema version, header, section bounds,
/// section table completeness and the content hash of the section table.
/// Returns the header and the body start offset.
// @spec CAP-01#6, CAP-01#10
pub fn read_header(bytes: &[u8]) -> Result<(PackHeader, usize), PackError> {
    if bytes.len() < 16 || &bytes[..8] != MAGIC {
        return Err(PackError::new("pack.corrupt", "not a pob2 data pack (bad magic)"));
    }
    let schema = u32::from_le_bytes(bytes[8..12].try_into().unwrap_or([0; 4]));
    if schema != PACK_SCHEMA_VERSION {
        return Err(PackError::new(
            "pack.schema_mismatch",
            format!("pack schema version {schema}, this build reads {PACK_SCHEMA_VERSION}"),
        ));
    }
    let hlen = u32::from_le_bytes(bytes[12..16].try_into().unwrap_or([0; 4])) as usize;
    let body_start = 16usize.checked_add(hlen).filter(|&e| e <= bytes.len()).ok_or_else(|| PackError::new("pack.corrupt", "header length exceeds file size"))?;
    let header: PackHeader = decode_section("header", &bytes[16..body_start])?;
    let body_len = (bytes.len() - body_start) as u64;
    let names: Vec<&str> = header.sections.iter().map(|s| s.name.as_str()).collect();
    if names != SECTION_NAMES {
        return Err(PackError::new("pack.corrupt", format!("unexpected section table {names:?}")));
    }
    for s in &header.sections {
        if s.offset.checked_add(s.len).is_none_or(|end| end > body_len) {
            return Err(PackError::new("pack.corrupt", format!("section {} is out of bounds", s.name)));
        }
    }
    if content_hash(&header) != header.content_hash {
        return Err(PackError::new("pack.hash_mismatch", "header content hash does not match the section table"));
    }
    Ok((header, body_start))
}

/// Re-hash every section body and compare with the section table (full verification).
// @spec CAP-01#6
pub fn verify_bodies(bytes: &[u8], header: &PackHeader, body_start: usize) -> Result<(), PackError> {
    for s in &header.sections {
        let start = body_start + s.offset as usize;
        let body = &bytes[start..start + s.len as usize];
        if sha256(body) != s.sha256 {
            return Err(PackError::new("pack.hash_mismatch", format!("section {} content does not match its digest", s.name)));
        }
    }
    Ok(())
}

// @spec CAP-01#6
pub fn section_bytes<'a>(bytes: &'a [u8], header: &PackHeader, body_start: usize, name: &str) -> Result<&'a [u8], PackError> {
    let s = header
        .sections
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| PackError::new("pack.corrupt", format!("missing section {name}")))?;
    let start = body_start + s.offset as usize;
    Ok(&bytes[start..start + s.len as usize])
}

// @spec CAP-01#6
pub fn decode_symbols(bytes: &[u8]) -> Result<SymbolTable, PackError> {
    let t: SymbolTable = decode_section("symbols", bytes)?;
    t.validate().map_err(|e| PackError::new("pack.corrupt", e))?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#6
    fn meta() -> HeaderMeta {
        HeaderMeta {
            game_version: "0.5".into(),
            fork_commit: "abc".into(),
            exporter_version: "x/1".into(),
            ir_schema: 1,
            tree_versions: vec!["0_5".into()],
            latest_tree_version: "0_5".into(),
        }
    }

    // @spec CAP-01#6
    fn sections() -> Vec<(&'static str, Vec<u8>)> {
        SECTION_NAMES.iter().enumerate().map(|(i, n)| (*n, vec![i as u8; i + 1])).collect()
    }

    #[test]
    // @spec CAP-01#6, CAP-01#10, CAP-01#12.1
    fn roundtrip_and_tamper_detection() {
        let (bytes, hash) = encode(&meta(), &sections()).unwrap();
        let (h, start) = read_header(&bytes).unwrap();
        assert_eq!(h.content_hash, hash);
        verify_bodies(&bytes, &h, start).unwrap();
        assert_eq!(section_bytes(&bytes, &h, start, "items").unwrap(), &[2, 2, 2]);
        // Deterministic.
        assert_eq!(encode(&meta(), &sections()).unwrap().0, bytes);
        // Body tamper: caught by full verification.
        let mut t = bytes.clone();
        let last = t.len() - 1;
        t[last] ^= 1;
        let (h2, s2) = read_header(&t).unwrap();
        assert_eq!(verify_bodies(&t, &h2, s2).unwrap_err().code, "pack.hash_mismatch");
        // Schema mismatch.
        let mut t = bytes.clone();
        t[8] = 9;
        assert_eq!(read_header(&t).unwrap_err().code, "pack.schema_mismatch");
        // Garbage never panics.
        for n in 0..64 {
            let _ = read_header(&bytes[..n.min(bytes.len())]);
        }
        assert_eq!(read_header(b"hello").unwrap_err().code, "pack.corrupt");
    }
}
