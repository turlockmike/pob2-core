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
//! Schema 1 packs carry exactly the [`SECTION_NAMES`]. Schema 2 packs (Phase 8 single-file
//! pack) append an ordered subset of [`OPTIONAL_SECTION_NAMES`] after them: the compiled mod
//! parser rules (`P2PR`) and config template rules (`P2CR`) as raw-deflate compressed binary
//! `postcard` payloads (readers also accept legacy JSON payloads). A pack without optional
//! sections is always written as schema 1, byte-identical to earlier compilers; a
//! schema-1-only reader rejects a schema 2 pack with `pack.schema_mismatch`.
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
/// The newest schema this build writes and reads (2 = embedded rule sections).
pub const PACK_SCHEMA_VERSION: u32 = 2;
/// Oldest schema this build still reads (1 = the required sections only).
pub const MIN_PACK_SCHEMA_VERSION: u32 = 1;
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

/// Optional sections, in file order, after [`SECTION_NAMES`] (schema 2 only). Bodies are raw
/// deflate streams of the compiled binary `postcard` (or JSON) rule tables.
pub const OPTIONAL_SECTION_NAMES: [&str; 2] = ["parser_rules", "config_rules"];

/// Deflate level of the embedded rule sections (fixed, so packs stay byte-deterministic).
pub const RULES_DEFLATE_LEVEL: u32 = 9;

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
fn content_hash(schema: u32, h: &PackHeader) -> [u8; 32] {
    let mut d = Sha256::new();
    d.update(b"pob2-pack-content/1\0");
    d.update(schema.to_le_bytes());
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

/// Raw-deflate `bytes` at [`RULES_DEFLATE_LEVEL`] (pure Rust, deterministic).
// @spec CAP-01#6
pub fn deflate(bytes: &[u8]) -> Result<Vec<u8>, PackError> {
    use std::io::Write;
    let mut e = flate2::write::DeflateEncoder::new(Vec::with_capacity(bytes.len() / 4), flate2::Compression::new(RULES_DEFLATE_LEVEL));
    e.write_all(bytes).and_then(|_| e.finish()).map_err(|e| PackError::new("pack.encode_failed", format!("deflate: {e}")))
}

/// Inflate a raw-deflate section body (`pack.corrupt` on a damaged stream).
// @spec CAP-01#6
pub fn inflate(name: &str, bytes: &[u8]) -> Result<Vec<u8>, PackError> {
    use std::io::Read;
    let mut out = Vec::with_capacity(bytes.len().saturating_mul(8));
    flate2::read::DeflateDecoder::new(bytes)
        .read_to_end(&mut out)
        .map_err(|e| PackError::new("pack.corrupt", format!("section {name} does not inflate: {e}")))?;
    Ok(out)
}

/// The schema a section table needs: 1 for the required sections only, 2 when optional
/// sections follow; `Err` for anything else (unknown, missing, duplicated or out of order).
// @spec CAP-01#6
fn table_schema(names: &[&str]) -> Result<u32, String> {
    if names.len() < SECTION_NAMES.len() || names[..SECTION_NAMES.len()] != SECTION_NAMES {
        return Err(format!("sections must start with {SECTION_NAMES:?}, got {names:?}"));
    }
    let extra = &names[SECTION_NAMES.len()..];
    let mut pos = 0;
    for n in extra {
        match OPTIONAL_SECTION_NAMES[pos..].iter().position(|o| o == n) {
            Some(i) => pos += i + 1,
            None => return Err(format!("unexpected optional section {n:?} (allowed, in order: {OPTIONAL_SECTION_NAMES:?})")),
        }
    }
    Ok(if extra.is_empty() { 1 } else { 2 })
}

/// Assemble a pack from already-encoded sections: the [`SECTION_NAMES`] in order, then an
/// ordered subset of [`OPTIONAL_SECTION_NAMES`] (bodies already compressed with [`deflate`]).
/// Returns the pack bytes and the content hash. Written as schema 1 when no optional section
/// is present (byte-identical to earlier compilers), else schema 2.
// @spec CAP-01#6, CAP-01#12.1
pub fn encode(meta: &HeaderMeta, sections: &[(&str, Vec<u8>)]) -> Result<(Vec<u8>, [u8; 32]), PackError> {
    let names: Vec<&str> = sections.iter().map(|(n, _)| *n).collect();
    let schema = table_schema(&names).map_err(|e| PackError::new("pack.encode_failed", e))?;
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
    header.content_hash = content_hash(schema, &header);
    let hbytes = encode_section("header", &header)?;
    let mut out = Vec::with_capacity(16 + hbytes.len() + offset as usize);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&schema.to_le_bytes());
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
    read_header_max(bytes, PACK_SCHEMA_VERSION)
}

/// [`read_header`] for a reader that understands schemas up to `max_schema` (tests pin how an
/// older, schema-1-only build rejects a schema 2 pack).
// @spec CAP-01#6, CAP-01#10
pub fn read_header_max(bytes: &[u8], max_schema: u32) -> Result<(PackHeader, usize), PackError> {
    if bytes.len() < 16 || &bytes[..8] != MAGIC {
        return Err(PackError::new("pack.corrupt", "not a pob2 data pack (bad magic)"));
    }
    let schema = u32::from_le_bytes(bytes[8..12].try_into().unwrap_or([0; 4]));
    if !(MIN_PACK_SCHEMA_VERSION..=max_schema).contains(&schema) {
        return Err(PackError::new(
            "pack.schema_mismatch",
            format!("pack schema version {schema}, this build reads {MIN_PACK_SCHEMA_VERSION}..={max_schema}"),
        ));
    }
    let hlen = u32::from_le_bytes(bytes[12..16].try_into().unwrap_or([0; 4])) as usize;
    let body_start = 16usize.checked_add(hlen).filter(|&e| e <= bytes.len()).ok_or_else(|| PackError::new("pack.corrupt", "header length exceeds file size"))?;
    let header: PackHeader = decode_section("header", &bytes[16..body_start])?;
    let body_len = (bytes.len() - body_start) as u64;
    let names: Vec<&str> = header.sections.iter().map(|s| s.name.as_str()).collect();
    match table_schema(&names) {
        Ok(need) if need == schema => {}
        Ok(need) => return Err(PackError::new("pack.corrupt", format!("schema {schema} pack has a schema {need} section table {names:?}"))),
        Err(e) => return Err(PackError::new("pack.corrupt", format!("unexpected section table: {e}"))),
    }
    for s in &header.sections {
        if s.offset.checked_add(s.len).is_none_or(|end| end > body_len) {
            return Err(PackError::new("pack.corrupt", format!("section {} is out of bounds", s.name)));
        }
    }
    if content_hash(schema, &header) != header.content_hash {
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

/// Whether the pack carries the section `name` (optional sections may be absent).
// @spec CAP-01#6
pub fn has_section(header: &PackHeader, name: &str) -> bool {
    header.sections.iter().any(|s| s.name == name)
}

/// Re-encode an existing pack with the given optional sections (uncompressed bodies; deflated
/// here) replacing any it already carries. Every required section is copied byte-for-byte and
/// fully verified first; the header metadata is kept (the compiler string is re-stamped).
// @spec CAP-01#6, CAP-01#12.1
pub fn with_optional_sections(bytes: &[u8], optional: &[(&str, &[u8])]) -> Result<(Vec<u8>, [u8; 32]), PackError> {
    if let Some((n, _)) = optional.iter().find(|(n, _)| !OPTIONAL_SECTION_NAMES.contains(n)) {
        return Err(PackError::new("pack.encode_failed", format!("unknown optional section {n}")));
    }
    let (h, start) = read_header(bytes)?;
    verify_bodies(bytes, &h, start)?;
    let meta = HeaderMeta {
        game_version: h.game_version.clone(),
        fork_commit: h.fork_commit.clone(),
        exporter_version: h.exporter_version.clone(),
        ir_schema: h.ir_schema,
        tree_versions: h.tree_versions.clone(),
        latest_tree_version: h.latest_tree_version.clone(),
    };
    let mut sections: Vec<(&str, Vec<u8>)> = Vec::with_capacity(SECTION_NAMES.len() + optional.len());
    for name in SECTION_NAMES {
        sections.push((name, section_bytes(bytes, &h, start, name)?.to_vec()));
    }
    for name in OPTIONAL_SECTION_NAMES {
        if let Some((_, body)) = optional.iter().find(|(n, _)| *n == name) {
            sections.push((name, deflate(body)?));
        }
    }
    encode(&meta, &sections)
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

    #[test]
    // @spec CAP-01#6, CAP-01#10, CAP-01#12.1
    fn optional_rule_sections_bump_schema_and_stay_backward_compatible() {
        let (v1, h1) = encode(&meta(), &sections()).unwrap();
        assert_eq!(u32::from_le_bytes(v1[8..12].try_into().unwrap()), 1, "no optional sections => schema 1");
        let parser = br#"{"rules":[1,2,3]}"#.repeat(200);
        let config = br#"{"config":true}"#.to_vec();
        let (v2, h2) = with_optional_sections(&v1, &[("parser_rules", &parser), ("config_rules", &config)]).unwrap();
        assert_eq!(u32::from_le_bytes(v2[8..12].try_into().unwrap()), 2);
        assert_ne!(h1, h2, "the content hash covers the embedded rules");
        let (h, start) = read_header(&v2).unwrap();
        verify_bodies(&v2, &h, start).unwrap();
        for name in SECTION_NAMES {
            assert_eq!(section_bytes(&v2, &h, start, name).unwrap(), section_bytes(&v1, &read_header(&v1).unwrap().0, read_header(&v1).unwrap().1, name).unwrap());
        }
        assert!(has_section(&h, "parser_rules") && has_section(&h, "config_rules"));
        assert_eq!(inflate("parser_rules", section_bytes(&v2, &h, start, "parser_rules").unwrap()).unwrap(), parser);
        assert_eq!(inflate("config_rules", section_bytes(&v2, &h, start, "config_rules").unwrap()).unwrap(), config);
        assert!(section_bytes(&v2, &h, start, "parser_rules").unwrap().len() < parser.len() / 4, "compressed");
        // Deterministic, and re-embedding replaces rather than appends.
        assert_eq!(with_optional_sections(&v1, &[("parser_rules", &parser), ("config_rules", &config)]).unwrap().0, v2);
        assert_eq!(with_optional_sections(&v2, &[("parser_rules", &parser), ("config_rules", &config)]).unwrap().0, v2);
        // One optional section alone is fine; an empty set falls back to schema 1, byte-identical.
        let (only_cfg, _) = with_optional_sections(&v1, &[("config_rules", &config)]).unwrap();
        assert!(!has_section(&read_header(&only_cfg).unwrap().0, "parser_rules"));
        assert_eq!(with_optional_sections(&v2, &[]).unwrap().0, v1);
        // A schema-1-only reader rejects schema 2 cleanly; this build still reads schema 1.
        assert_eq!(read_header_max(&v2, 1).unwrap_err().code, "pack.schema_mismatch");
        assert_eq!(read_header_max(&v1, 1).unwrap().0.content_hash, h1);
        // Unknown optional sections are refused on both sides.
        assert_eq!(with_optional_sections(&v1, &[("lua", b"x")]).unwrap_err().code, "pack.encode_failed");
        let mut bad = sections();
        bad.push(("config_rules", deflate(&config).unwrap()));
        bad.push(("parser_rules", deflate(&parser).unwrap()));
        assert_eq!(encode(&meta(), &bad).unwrap_err().code, "pack.encode_failed", "optional sections are ordered");
        // Schema byte flipped 2 -> 1 on a pack with optional sections: corrupt, never mis-read.
        let mut t = v2.clone();
        t[8] = 1;
        assert_eq!(read_header(&t).unwrap_err().code, "pack.corrupt");
        // A damaged compressed body fails verification and inflation with an error, not a panic.
        let p = h.sections.iter().find(|s| s.name == "parser_rules").unwrap();
        let mut t = v2.clone();
        let at = start + p.offset as usize + 1;
        t[at] ^= 0xff;
        let (ht, st) = read_header(&t).unwrap();
        assert_eq!(verify_bodies(&t, &ht, st).unwrap_err().code, "pack.hash_mismatch");
        let _ = inflate("parser_rules", section_bytes(&t, &ht, st, "parser_rules").unwrap());
        assert_eq!(inflate("parser_rules", b"\xff\xff\xff\xff").unwrap_err().code, "pack.corrupt");
        for n in 0..v2.len().min(512) {
            let _ = read_header(&v2[..n]);
        }
    }
}
