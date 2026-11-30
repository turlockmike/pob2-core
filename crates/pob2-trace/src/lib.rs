//! pob2-trace — repo-wide traceability linter (README §5.8): every function and test cites a spec
//! anchor with `@spec`, every anchor resolves into `docs/specs/`, every spec maps to a DESIGN
//! capability, and every anchor cited by code is also cited by a test.

pub mod js;
pub mod lint;
pub mod lua;
pub mod python;
pub mod report;
pub mod rust;
pub mod spec;
pub mod tags;

use std::fmt;
use std::fs;
use std::path::Path;

/// Directory names never scanned (vendored code, build output, data artifacts, caches).
pub const SKIP_DIRS: &[&str] = &[
    "vendor",
    "target",
    "packs",
    "artifacts",
    "node_modules",
    "__pycache__",
    ".git",
];

/// Repo-relative directories never scanned (`ui/dist/` is a build copy of `ui/src/`;
/// `apps/pob-redux/` is the opt-in Tauri/Svelte desktop UI).
pub const SKIP_PATHS: &[&str] = &["ui/dist", "apps/pob-redux"];

/// Source language of a scanned function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lang {
    Rust,
    Js,
    Python,
    Lua,
}

/// Traceability role of a function (README §5.8 "Kinds").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Code,
    TestHelper,
    Test,
}

impl Kind {
    /// Stable lower-case name used in diagnostics and the JSON report.
    // @spec README#5.8, README#5.3
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Code => "code",
            Kind::TestHelper => "test_helper",
            Kind::Test => "test",
        }
    }
}

/// One anchor id written after `@spec` (possibly malformed or unresolvable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// The anchor as written (`CAP-01#12.1`); empty when `@spec` had no anchor after it.
    pub id: String,
    /// 1-based line of the comment carrying the tag.
    pub line: usize,
}

/// One scanned function, method or test case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnRecord {
    /// Repo-relative path with `/` separators.
    pub file: String,
    /// 1-based line of the function name (or `test(` call).
    pub line: usize,
    /// Qualified display name (`Type::method`, `Class.method`, test title).
    pub name: String,
    pub kind: Kind,
    pub lang: Lang,
    pub tags: Vec<Tag>,
}

impl FnRecord {
    /// Stable identity used in the matrix: `path:line name`.
    // @spec README#5.8, README#5.4
    pub fn ident(&self) -> String {
        format!("{}:{} {}", self.file, self.line, self.name)
    }
}

/// Linter rule a violation belongs to (README §5.8 items 1–5, plus scan failures).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    R1,
    R2,
    R3,
    R4,
    R5,
    /// A source file could not be read or parsed, so its functions are unchecked.
    E0,
}

impl Rule {
    /// All rules in report order.
    pub const ALL: [Rule; 6] = [Rule::R1, Rule::R2, Rule::R3, Rule::R4, Rule::R5, Rule::E0];

    /// Short code printed in diagnostics.
    // @spec README#5.8, README#5.3
    pub fn code(self) -> &'static str {
        match self {
            Rule::R1 => "R1",
            Rule::R2 => "R2",
            Rule::R3 => "R3",
            Rule::R4 => "R4",
            Rule::R5 => "R5",
            Rule::E0 => "E0",
        }
    }

    /// One-line rule title for the summary table.
    // @spec README#5.8, README#5.3
    pub fn title(self) -> &'static str {
        match self {
            Rule::R1 => "design <-> spec",
            Rule::R2 => "broken @spec anchors",
            Rule::R3 => "code without @spec",
            Rule::R4 => "tests without @spec",
            Rule::R5 => "code anchors with no test",
            Rule::E0 => "unreadable/unparsable sources",
        }
    }
}

/// One linter finding with a `file:line` location.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Violation {
    pub file: String,
    pub line: usize,
    pub rule: Rule,
    pub message: String,
}

impl fmt::Display for Violation {
    // @spec README#5.3, README#5.8
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}: {}", self.file, self.line, self.rule.code(), self.message)
    }
}

/// Result of scanning one source file.
#[derive(Debug, Default)]
pub struct FileScan {
    pub fns: Vec<FnRecord>,
    pub errors: Vec<Violation>,
}

/// Which scanner (if any) owns a repo-relative path (README §5.8 "Scope").
// @spec README#5.8, README#5.8.3, README#5.8.4
pub fn lang_for(rel: &str) -> Option<Lang> {
    let ext = rel.rsplit_once('.').map(|(_, e)| e)?;
    match ext {
        "rs" if rel.starts_with("crates/") => Some(Lang::Rust),
        "js" | "mjs" if rel.starts_with("sdk/") || rel.starts_with("ui/") => Some(Lang::Js),
        "py" if rel.starts_with("tools/") => Some(Lang::Python),
        "lua" if rel.starts_with("tools/") => Some(Lang::Lua),
        _ => None,
    }
}

/// Whether a repo-relative directory is excluded from scanning.
// @spec README#5.8
pub fn skip_dir(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    SKIP_DIRS.contains(&name) || SKIP_PATHS.contains(&rel)
}

/// All in-scope source files under `root`, repo-relative, sorted (deterministic, README §5.4).
// @spec README#5.8, README#5.4
pub fn walk_sources(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(&rel) };
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if !skip_dir(&child) {
                    stack.push(child);
                }
            } else if ft.is_file() && lang_for(&child).is_some() {
                out.push(child);
            }
        }
    }
    out.sort();
    out
}

/// Scan one file with the scanner for its language.
// @spec README#5.8.3, README#5.8.4, README#5.3
pub fn scan_file(root: &Path, rel: &str) -> FileScan {
    let Some(lang) = lang_for(rel) else { return FileScan::default() };
    let src = match fs::read_to_string(root.join(rel)) {
        Ok(s) => s,
        Err(e) => {
            return FileScan {
                fns: Vec::new(),
                errors: vec![Violation {
                    file: rel.to_string(),
                    line: 1,
                    rule: Rule::E0,
                    message: format!("cannot read source: {e}"),
                }],
            }
        }
    };
    match lang {
        Lang::Rust => rust::scan(rel, &src),
        Lang::Js => FileScan { fns: js::scan(rel, &src), errors: Vec::new() },
        Lang::Python => FileScan { fns: python::scan(rel, &src), errors: Vec::new() },
        Lang::Lua => FileScan { fns: lua::scan(rel, &src), errors: Vec::new() },
    }
}

/// Everything one linter run knows: the spec index, every scanned function and all violations.
#[derive(Debug)]
pub struct Analysis {
    pub spec: spec::SpecIndex,
    pub fns: Vec<FnRecord>,
    pub violations: Vec<Violation>,
}

impl Analysis {
    /// True when no rule is violated (exit status 0).
    // @spec README#5.8
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Number of violations of one rule.
    // @spec README#5.8, README#5.3
    pub fn count(&self, rule: Rule) -> usize {
        self.violations.iter().filter(|v| v.rule == rule).count()
    }
}

/// Run the full linter over a repository root.
// @spec README#5.8, README#5.8.1, README#5.8.2, README#5.8.3, README#5.8.4, README#5.8.5
pub fn analyze(root: &Path) -> Analysis {
    let spec = spec::SpecIndex::load(root);
    let mut fns = Vec::new();
    let mut scan_errors = Vec::new();
    for rel in walk_sources(root) {
        let scanned = scan_file(root, &rel);
        fns.extend(scanned.fns);
        scan_errors.extend(scanned.errors);
    }
    let mut violations = spec.violations.clone();
    violations.extend(scan_errors);
    violations.extend(lint::check(&spec, &fns));
    violations.sort();
    violations.dedup();
    Analysis { spec, fns, violations }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec README#5.8, README#5.8.3, README#5.8.4
    #[test]
    fn scope_routes_languages_and_skips_build_copies() {
        assert_eq!(lang_for("crates/pob2-data/src/lib.rs"), Some(Lang::Rust));
        assert_eq!(lang_for("tools/oracle/selftest.py"), Some(Lang::Python));
        assert_eq!(lang_for("tools/pack-exporter/export.lua"), Some(Lang::Lua));
        assert_eq!(lang_for("ui/build.mjs"), Some(Lang::Js));
        assert_eq!(lang_for("sdk/ts/src/index.js"), Some(Lang::Js));
        assert_eq!(lang_for("sdk/ts/src/index.d.ts"), None);
        assert_eq!(lang_for("vendor/x/src/a.rs"), None);
        assert_eq!(lang_for("README.md"), None);
        assert!(skip_dir("ui/dist"));
        assert!(skip_dir("crates/x/target"));
        assert!(skip_dir("sdk/ts/node_modules"));
        assert!(!skip_dir("ui/src"));
    }

    // @spec README#5.8, README#5.4, README#5.3
    #[test]
    fn violations_render_as_file_line_rule_message_and_names_are_stable() {
        let v = Violation { file: "a.rs".into(), line: 3, rule: Rule::R3, message: "m".into() };
        assert_eq!(v.to_string(), "a.rs:3: R3: m");
        assert_eq!(Kind::TestHelper.as_str(), "test_helper");
        assert_eq!(Rule::ALL.iter().map(|r| r.code()).collect::<Vec<_>>().join(","), "R1,R2,R3,R4,R5,E0");
        assert!(Rule::ALL.iter().all(|r| !r.title().is_empty()));
        let f = FnRecord {
            file: "a.rs".into(),
            line: 9,
            name: "T::f".into(),
            kind: Kind::Code,
            lang: Lang::Rust,
            tags: Vec::new(),
        };
        assert_eq!(f.ident(), "a.rs:9 T::f");
    }
}
