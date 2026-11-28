//! DESIGN and spec parsing: capability ids, constraints, the Design ↔ Spec mapping (R1) and the
//! set of citable anchors (README §5.8 "Anchors").

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::{Rule, Violation};

/// Repo-relative path of the design document.
pub const DESIGN_PATH: &str = "docs/DESIGN.md";
/// Repo-relative directory of the spec documents.
pub const SPECS_DIR: &str = "docs/specs";
/// Document key used for anchors in `docs/specs/README.md`.
pub const README_KEY: &str = "README";

/// One spec document and the anchors it declares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecDoc {
    /// Repo-relative path.
    pub file: String,
    /// Anchor id (`CAP-01#12.1`) → 1-based line where it is declared.
    pub anchors: BTreeMap<String, usize>,
}

/// Everything parsed from `docs/DESIGN.md` and `docs/specs/`.
#[derive(Debug, Clone, Default)]
pub struct SpecIndex {
    /// DESIGN §3 capability id → title.
    pub design_caps: BTreeMap<String, String>,
    /// DESIGN §5 constraint id (`C1`) → title.
    pub constraints: BTreeMap<String, String>,
    /// Document key (`CAP-01`, `README`) → parsed document.
    pub docs: BTreeMap<String, SpecDoc>,
    /// R1 findings.
    pub violations: Vec<Violation>,
}

impl SpecIndex {
    /// Whether an anchor id resolves to a parsed heading or numbered item.
    // @spec README#5.8.2
    pub fn resolves(&self, id: &str) -> bool {
        let Some((doc, _)) = id.split_once('#') else { return false };
        self.docs.get(doc).is_some_and(|d| d.anchors.contains_key(id))
    }

    /// Total number of citable anchors across all spec documents.
    // @spec README#5.8.2
    pub fn anchor_count(&self) -> usize {
        self.docs.values().map(|d| d.anchors.len()).sum()
    }

    /// Load and cross-check DESIGN and every spec under `root` (rule R1).
    // @spec README#5.8.1, README#5.8.2, README#5.3
    pub fn load(root: &Path) -> SpecIndex {
        let mut ix = SpecIndex::default();
        let mut cap_lines: BTreeMap<String, usize> = BTreeMap::new();
        match fs::read_to_string(root.join(DESIGN_PATH)) {
            Ok(text) => {
                let design = parse_design(&text);
                for (id, line) in &design.duplicates {
                    ix.r1(DESIGN_PATH, *line, format!("{id} is declared more than once in DESIGN §3"));
                }
                ix.design_caps = design.caps;
                ix.constraints = design.constraints;
                cap_lines = design.cap_lines;
            }
            Err(e) => ix.r1(DESIGN_PATH, 1, format!("cannot read design document: {e}")),
        }

        let mut spec_files: Vec<String> = match fs::read_dir(root.join(SPECS_DIR)) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".md"))
                .collect(),
            Err(e) => {
                ix.r1(SPECS_DIR, 1, format!("cannot read spec directory: {e}"));
                Vec::new()
            }
        };
        spec_files.sort();

        for name in &spec_files {
            let rel = format!("{SPECS_DIR}/{name}");
            let Some(id) = spec_file_cap(name) else { continue };
            let text = match fs::read_to_string(root.join(&rel)) {
                Ok(t) => t,
                Err(e) => {
                    ix.r1(&rel, 1, format!("cannot read spec: {e}"));
                    continue;
                }
            };
            if let Some(prev) = ix.docs.get(&id) {
                let msg = format!("{id} has more than one spec file (also {})", prev.file);
                ix.r1(&rel, 1, msg);
                continue;
            }
            if !ix.design_caps.contains_key(&id) {
                ix.r1(&rel, 1, format!("{id} spec has no matching capability in {DESIGN_PATH} §3"));
            }
            if !text.contains("](../DESIGN.md") {
                ix.r1(&rel, 1, format!("{id} spec does not link back to ../DESIGN.md"));
            }
            let title_ok = text
                .lines()
                .find(|l| l.starts_with("# "))
                .is_some_and(|l| l.contains(id.as_str()));
            if !title_ok {
                ix.r1(&rel, 1, format!("{id} spec title does not name its capability id {id}"));
            }
            let anchors = extract_anchors(&id, &text);
            ix.docs.insert(id, SpecDoc { file: rel, anchors });
        }

        let missing: Vec<(String, usize)> = ix
            .design_caps
            .keys()
            .filter(|id| !ix.docs.contains_key(*id))
            .map(|id| (id.clone(), cap_lines.get(id).copied().unwrap_or(1)))
            .collect();
        for (id, line) in missing {
            ix.r1(DESIGN_PATH, line, format!("{id} has no spec file {SPECS_DIR}/{id}-*.md"));
        }

        let readme = format!("{SPECS_DIR}/README.md");
        match fs::read_to_string(root.join(&readme)) {
            Ok(text) => {
                let anchors = extract_anchors(README_KEY, &text);
                ix.docs.insert(README_KEY.to_string(), SpecDoc { file: readme, anchors });
            }
            Err(e) => ix.r1(&readme, 1, format!("cannot read spec conventions: {e}")),
        }
        ix
    }

    // @spec README#5.8.1, README#5.3
    fn r1(&mut self, file: &str, line: usize, message: String) {
        self.violations.push(Violation { file: file.to_string(), line, rule: Rule::R1, message });
    }
}

/// Parsed content of `docs/DESIGN.md`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Design {
    pub caps: BTreeMap<String, String>,
    pub cap_lines: BTreeMap<String, usize>,
    pub constraints: BTreeMap<String, String>,
    /// Capability ids declared again, with the line of the repeat.
    pub duplicates: Vec<(String, usize)>,
}

/// `CAP-NN` id at the start of `s`, if any.
// @spec README#5.8.1
fn cap_id_prefix(s: &str) -> Option<String> {
    let digits: String = s.strip_prefix("CAP-")?.chars().take_while(char::is_ascii_digit).collect();
    (digits.len() == 2).then(|| format!("CAP-{digits}"))
}

/// Capability id of a spec file name `CAP-NN-<slug>.md`.
// @spec README#5.8.1
pub fn spec_file_cap(name: &str) -> Option<String> {
    let id = cap_id_prefix(name)?;
    name[id.len()..].starts_with('-').then_some(id)
}

/// Extract capability rows (`| **CAP-NN** | Title | … |`) and constraints (`- **C1 — Title:**`).
// @spec README#5.8.1
pub fn parse_design(text: &str) -> Design {
    let mut d = Design::default();
    for (i, line) in text.lines().enumerate() {
        let lineno = i + 1;
        let t = line.trim();
        if t.starts_with('|') {
            let cells: Vec<&str> = t.trim_matches('|').split('|').map(str::trim).collect();
            let Some(first) = cells.first() else { continue };
            let Some(id) = cap_id_prefix(first.trim_matches('*')) else { continue };
            if d.caps.contains_key(&id) {
                d.duplicates.push((id, lineno));
                continue;
            }
            let title = cells.get(1).map(|c| c.trim_matches('*').trim().to_string()).unwrap_or_default();
            d.cap_lines.insert(id.clone(), lineno);
            d.caps.insert(id, title);
        } else if let Some(rest) = t.strip_prefix("- **C") {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() {
                continue;
            }
            let after = rest[digits.len()..].trim_start();
            let after = after.trim_start_matches(['—', '-', ':']).trim_start();
            let title = after.split("**").next().unwrap_or("").trim_end_matches(':').trim();
            d.constraints.insert(format!("C{digits}"), title.to_string());
        }
    }
    d
}

/// The section number of a numbered heading token (`6.` → `6`, `6.1` → `6.1`).
// @spec README#5.8.2
fn section_number(tok: &str) -> Option<String> {
    let n = tok.trim_end_matches('.');
    let ok = !n.is_empty() && n.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    ok.then(|| n.to_string())
}

/// Every citable anchor of one spec document, keyed `<doc>#<number>`.
///
/// Numbered headings (`## 6.` → `#6`, `### 6.1` → `#6.1`) and unindented numbered list items
/// inside a numbered section (item `3.` under `## 11.` → `#11.3`) are anchors. Fenced code
/// blocks are ignored.
// @spec README#5.8.2
pub fn extract_anchors(doc: &str, text: &str) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    let mut section: Option<String> = None;
    let mut in_fence = false;
    for (i, line) in text.lines().enumerate() {
        let lineno = i + 1;
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        if hashes > 0 && line[hashes..].starts_with(' ') {
            section = if hashes >= 2 {
                line[hashes..].split_whitespace().next().and_then(section_number)
            } else {
                None
            };
            if let Some(n) = &section {
                out.entry(format!("{doc}#{n}")).or_insert(lineno);
            }
            continue;
        }
        let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() && line[digits.len()..].starts_with(". ") {
            if let Some(sec) = &section {
                out.entry(format!("{doc}#{sec}.{digits}")).or_insert(lineno);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "# CAP-07 — Thing\n\n## 1. Mapping to docs/DESIGN.md\nSee [DESIGN](../DESIGN.md).\n\n## 6. Rules\n1. first\n2. second\n### 6.1 Sub\n1. nested first\n   2. indented is not an item\n```\n## 9. fenced heading\n1. fenced item\n```\n## Appendix\n1. unnumbered section item\n## 11. Verification & acceptance\n1. **A** x\n10. **B** y\n";

    // @spec README#5.8.2
    #[test]
    fn anchors_cover_headings_subsections_and_numbered_items() {
        let a = extract_anchors("CAP-07", SPEC);
        let ids: Vec<&str> = a.keys().map(String::as_str).collect();
        assert_eq!(
            ids,
            vec![
                "CAP-07#1", "CAP-07#11", "CAP-07#11.1", "CAP-07#11.10", "CAP-07#6", "CAP-07#6.1",
                "CAP-07#6.1.1", "CAP-07#6.2"
            ]
        );
        // `1.` under `## 6.` and the `### 6.1` heading are the same anchor; first line wins.
        assert_eq!(a["CAP-07#6.1"], 7);
        assert_eq!(a["CAP-07#11.10"], 20);
    }

    // @spec README#5.8.1
    #[test]
    fn design_rows_and_constraints_are_parsed() {
        let text = "## 3. Capabilities\n| ID | Name | Scope |\n|---|---|---|\n| **CAP-01** | Data | x |\n| **CAP-02** | Build | y |\n| **CAP-01** | Again | z |\n## 5. Constraints\n- **C1 — Pure Rust:** a\n- **C2 — Deterministic:** b\n- **Other**\n";
        let d = parse_design(text);
        assert_eq!(d.caps.keys().cloned().collect::<Vec<_>>(), vec!["CAP-01", "CAP-02"]);
        assert_eq!(d.caps["CAP-02"], "Build");
        assert_eq!(d.cap_lines["CAP-02"], 5);
        assert_eq!(d.duplicates, vec![("CAP-01".to_string(), 6)]);
        assert_eq!(d.constraints["C1"], "Pure Rust");
        assert_eq!(d.constraints.len(), 2);
        assert_eq!(spec_file_cap("CAP-04-passive-tree.md").as_deref(), Some("CAP-04"));
        assert_eq!(spec_file_cap("CAP-4-x.md"), None);
        assert_eq!(spec_file_cap("README.md"), None);
    }

    // @spec README#5.8.2
    #[test]
    fn resolves_only_declared_specific_anchors() {
        let mut ix = SpecIndex::default();
        ix.docs.insert(
            "CAP-07".into(),
            SpecDoc { file: "x".into(), anchors: extract_anchors("CAP-07", SPEC) },
        );
        assert!(ix.resolves("CAP-07#6.1.1"));
        assert!(!ix.resolves("CAP-07"));
        assert!(!ix.resolves("CAP-07#9"));
        assert!(!ix.resolves("CAP-08#1"));
        assert!(!ix.resolves(""));
        assert_eq!(ix.anchor_count(), 8);
    }
}
