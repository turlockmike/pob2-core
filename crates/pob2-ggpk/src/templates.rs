//! Minimal pure-Rust UTF-16LE/UTF-8 GGG `.it` (item) & `.ot` (object/monster/character) template parser.

use crate::bundle::BundleIndex;
use crate::csd::decode_csd_text;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, Serialize)]
pub struct GggTemplate {
    pub version: Option<u32>,
    pub extends: Option<String>,
    /// Block name (e.g. `"Stats"`, `"Pathfinding"`, `"Sockets"`, `"Base"`) -> key -> raw value.
    pub blocks: BTreeMap<String, BTreeMap<String, String>>,
}

impl GggTemplate {
    /// Parse a GGG `.it` or `.ot` file (UTF-16LE with BOM or UTF-8).
    // @spec CAP-01#4, CAP-01#5
    pub fn parse(bytes: &[u8]) -> Self {
        let text = decode_csd_text(bytes);
        Self::parse_text(&text)
    }

    // @spec CAP-01#4, CAP-01#5
    pub fn parse_text(text: &str) -> Self {
        let mut tpl = GggTemplate::default();
        let mut cur_block: Option<String> = None;
        let mut depth: usize = 0;

        for raw in text.lines() {
            // Strip `//` line comments outside quotes
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if depth == 0 {
                if let Some(rest) = line.strip_prefix("version ") {
                    tpl.version = rest.trim().parse::<u32>().ok();
                    continue;
                }
                if let Some(rest) = line.strip_prefix("extends ") {
                    let parent = rest.trim().trim_matches('"').to_string();
                    if !parent.is_empty() && parent != "nothing" {
                        tpl.extends = Some(parent);
                    }
                    continue;
                }
                if line == "{" {
                    depth = 1;
                    continue;
                }
                if let Some(name) = line.strip_suffix('{') {
                    let bname = name.trim().to_string();
                    if !bname.is_empty() {
                        cur_block = Some(bname);
                    }
                    depth = 1;
                    continue;
                }
                // Standalone block header line (next line has `{`)
                if !line.contains('=') && !line.contains('}') {
                    cur_block = Some(line.to_string());
                }
            } else {
                if line == "{" {
                    depth += 1;
                    continue;
                }
                if line == "}" {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        cur_block = None;
                    }
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    if let Some(ref bname) = cur_block {
                        let key = k.trim().to_string();
                        let val = v.trim().trim_matches('"').to_string();
                        tpl.blocks.entry(bname.clone()).or_default().insert(key, val);
                    }
                }
            }
        }
        tpl
    }

    /// Load a template and merge its `extends` parent chain from a `BundleIndex`.
    // @spec CAP-01#4, CAP-01#5
    pub fn load_with_inheritance(
        idx: &BundleIndex,
        vpath: &str,
        ext: &str,
        codec_hist: &mut BTreeMap<String, usize>,
    ) -> Result<Self, String> {
        let mut visited = BTreeSet::new();
        load_chain(idx, vpath, ext, &mut visited, codec_hist)
    }

    /// Extract numeric entries from the named blocks (mirrors PoB2 `miscdata.lua` for `Character.ot` / `Monster.ot`).
    // @spec CAP-01#4, CAP-01#6
    pub fn numeric_constants(&self, block_names: &[&str]) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        for &bname in block_names {
            if let Some(kv) = self.blocks.get(bname) {
                for (k, v) in kv {
                    if let Ok(n) = v.parse::<f64>() {
                        out.insert(k.clone(), n);
                    }
                }
            }
        }
        out
    }
}

// @spec CAP-01#4
fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

// @spec CAP-01#4, CAP-01#5
fn load_chain(
    idx: &BundleIndex,
    vpath: &str,
    ext: &str,
    visited: &mut BTreeSet<String>,
    codec_hist: &mut BTreeMap<String, usize>,
) -> Result<GggTemplate, String> {
    let mut norm = vpath.replace('\\', "/").to_ascii_lowercase();
    if !norm.ends_with(ext) {
        norm.push_str(ext);
    }
    if !visited.insert(norm.clone()) {
        return Ok(GggTemplate::default());
    }
    let raw = idx.extract(&norm, codec_hist)?;
    let child = GggTemplate::parse(&raw);
    let mut merged = if let Some(ref parent) = child.extends {
        load_chain(idx, parent, ext, visited, codec_hist).unwrap_or_default()
    } else {
        GggTemplate::default()
    };
    merged.version = child.version.or(merged.version);
    merged.extends = child.extends.or(merged.extends);
    for (bname, kv) in child.blocks {
        let entry = merged.blocks.entry(bname).or_default();
        for (k, v) in kv {
            entry.insert(k, v);
        }
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5, CAP-01#6
    #[test]
    fn parses_utf16le_ot_and_it_blocks() {
        let text = "\
version 2
extends \"Metadata/Items/Equipment\"

Stats
{
    life_per_level = 12 // comment
    mana_per_level = 4
}
Sockets
{
    socket_info = \"2\"
}
";
        let mut u16b = vec![0xFFu8, 0xFE];
        for u in text.encode_utf16() {
            u16b.extend_from_slice(&u.to_le_bytes());
        }
        let t = GggTemplate::parse(&u16b);
        assert_eq!(t.version, Some(2));
        assert_eq!(t.extends.as_deref(), Some("Metadata/Items/Equipment"));
        let nums = t.numeric_constants(&["Stats"]);
        assert_eq!(nums.get("life_per_level"), Some(&12.0));
        assert_eq!(nums.get("mana_per_level"), Some(&4.0));
        assert_eq!(
            t.blocks.get("Sockets").and_then(|m| m.get("socket_info")).map(String::as_str),
            Some("2")
        );
    }
}
