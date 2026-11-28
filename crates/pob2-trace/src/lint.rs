//! Rules R2–R5 over scanned functions (R1 is produced while loading the spec index).

use std::collections::{BTreeMap, BTreeSet};

use crate::spec::SpecIndex;
use crate::{FnRecord, Kind, Rule, Violation};

/// Valid (resolving) anchor ids of one function, deduplicated and sorted.
// @spec README#5.8.2, README#5.4
pub fn valid_anchors<'a>(spec: &SpecIndex, f: &'a FnRecord) -> BTreeSet<&'a str> {
    f.tags.iter().map(|t| t.id.as_str()).filter(|id| spec.resolves(id)).collect()
}

/// Anchors cited by code but by no test, each with the first code function citing it.
// @spec README#5.8.5
pub fn uncovered<'a>(spec: &SpecIndex, fns: &'a [FnRecord]) -> BTreeMap<&'a str, &'a FnRecord> {
    let tested: BTreeSet<&str> =
        fns.iter().filter(|f| f.kind == Kind::Test).flat_map(|f| valid_anchors(spec, f)).collect();
    let mut out: BTreeMap<&str, &FnRecord> = BTreeMap::new();
    for f in fns.iter().filter(|f| f.kind == Kind::Code) {
        for a in valid_anchors(spec, f) {
            if !tested.contains(a) {
                out.entry(a).or_insert(f);
            }
        }
    }
    out
}

/// Check R2 (broken anchors), R3 (untagged code/helpers), R4 (untagged tests), R5 (coverage).
// @spec README#5.8.2, README#5.8.3, README#5.8.4, README#5.8.5, README#5.3
pub fn check(spec: &SpecIndex, fns: &[FnRecord]) -> Vec<Violation> {
    let mut out = Vec::new();
    for f in fns {
        for t in &f.tags {
            if t.id.is_empty() {
                out.push(Violation {
                    file: f.file.clone(),
                    line: t.line,
                    rule: Rule::R2,
                    message: format!("empty @spec tag on {} `{}`", f.kind.as_str(), f.name),
                });
            } else if !spec.resolves(&t.id) {
                let hint = if t.id.contains('#') { "" } else { " (a specific section anchor CAP-NN#N[.M] is required)" };
                out.push(Violation {
                    file: f.file.clone(),
                    line: t.line,
                    rule: Rule::R2,
                    message: format!("@spec {} on {} `{}` does not resolve in docs/specs/{hint}", t.id, f.kind.as_str(), f.name),
                });
            }
        }
        if valid_anchors(spec, f).is_empty() {
            let (rule, what) = match f.kind {
                Kind::Test => (Rule::R4, "test"),
                Kind::TestHelper => (Rule::R3, "test helper"),
                Kind::Code => (Rule::R3, "code fn"),
            };
            out.push(Violation {
                file: f.file.clone(),
                line: f.line,
                rule,
                message: format!("{what} `{}` has no valid @spec tag", f.name),
            });
        }
    }
    let code_cites: BTreeMap<&str, usize> = fns
        .iter()
        .filter(|f| f.kind == Kind::Code)
        .flat_map(|f| valid_anchors(spec, f))
        .fold(BTreeMap::new(), |mut m, a| {
            *m.entry(a).or_insert(0) += 1;
            m
        });
    for (anchor, f) in uncovered(spec, fns) {
        out.push(Violation {
            file: f.file.clone(),
            line: f.line,
            rule: Rule::R5,
            message: format!(
                "{anchor} is cited by {} code fn(s) (first: `{}`) but by no test",
                code_cites.get(anchor).copied().unwrap_or(0),
                f.name
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::{analyze, Rule};

    /// A throwaway repository under the system temp dir, removed on drop.
    struct Repo(PathBuf);

    impl Repo {
        // @spec README#5.8
        fn new() -> Repo {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "pob2-trace-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&dir);
            let repo = Repo(dir);
            repo.write(
                "docs/DESIGN.md",
                "## 3. Capabilities\n| ID | Name | Scope |\n|---|---|---|\n| **CAP-01** | Data | x |\n| **CAP-02** | Build | y |\n## 5. Constraints\n- **C1 — Pure Rust:** a\n",
            );
            repo.write("docs/specs/README.md", "# Specs\n## 5. Conventions\n### 5.3 Diagnostics\n");
            repo.write(
                "docs/specs/CAP-01-data.md",
                "# CAP-01 — Data\n## 1. Mapping\n[DESIGN](../DESIGN.md)\n## 6. Pack\n### 6.1 Header\n## 12. Verification & acceptance\n1. determinism\n2. counts\n",
            );
            repo.write("docs/specs/CAP-02-build.md", "# CAP-02 — Build\n## 1. Mapping\n[DESIGN](../DESIGN.md)\n## 4. Model\n");
            repo.write(
                "crates/a/src/lib.rs",
                "// @spec CAP-01#6.1\npub fn header() {}\n\n#[cfg(test)]\nmod tests {\n    // @spec CAP-01#6.1, CAP-01#12.1\n    #[test]\n    fn header_ok() {}\n    // @spec README#5.3\n    fn helper() {}\n}\n",
            );
            repo.write(
                "sdk/ts/src/index.js",
                "// @spec CAP-02#4\nexport function load() {}\n",
            );
            repo.write(
                "sdk/ts/test/client.test.js",
                "import { test } from 'node:test';\n// @spec CAP-02#4\ntest('load', () => {});\n",
            );
            repo.write("tools/oracle/selftest.py", "# @spec CAP-01#12.2\ndef test_counts():\n    pass\n");
            repo.write("tools/pack-exporter/export.lua", "-- @spec CAP-01#12.2\nlocal function count() end\n");
            repo.write("vendor/x/src/lib.rs", "pub fn ignored() {}\n");
            repo.write("ui/dist/app.js", "export function ignoredCopy() {}\n");
            repo
        }

        // @spec README#5.8
        fn write(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            fs::write(p, text).expect("write");
        }

        // @spec README#5.8
        fn root(&self) -> &Path {
            &self.0
        }

        /// `(rule, file, line)` of every violation.
        // @spec README#5.8, README#5.3
        fn violations(&self) -> Vec<(Rule, String, usize)> {
            analyze(self.root()).violations.into_iter().map(|v| (v.rule, v.file, v.line)).collect()
        }
    }

    impl Drop for Repo {
        // @spec README#5.8
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // @spec README#5.8, README#5.8.1, README#5.8.2, README#5.8.3, README#5.8.4, README#5.8.5
    #[test]
    fn valid_repo_is_clean_across_all_languages() {
        let repo = Repo::new();
        let a = analyze(repo.root());
        assert_eq!(a.violations, vec![], "unexpected violations");
        assert!(a.is_clean());
        let names: Vec<&str> = a.fns.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["header", "header_ok", "helper", "load", "load", "test_counts", "count"]);
        assert_eq!(a.spec.design_caps.len(), 2);
        assert_eq!(a.spec.constraints.keys().cloned().collect::<Vec<_>>(), vec!["C1"]);
    }

    // @spec README#5.8.3
    #[test]
    fn r3_flags_untagged_code_and_test_helpers() {
        let repo = Repo::new();
        repo.write("crates/a/src/extra.rs", "pub fn bare() {}\n#[cfg(test)]\nfn helper_bare() {}\n");
        assert_eq!(
            repo.violations(),
            vec![(Rule::R3, "crates/a/src/extra.rs".into(), 1), (Rule::R3, "crates/a/src/extra.rs".into(), 3)]
        );
    }

    // @spec README#5.8.4
    #[test]
    fn r4_flags_untagged_tests_in_every_language() {
        let repo = Repo::new();
        repo.write("crates/a/tests/it.rs", "#[test]\nfn bare_test() {}\n");
        repo.write("ui/test/ui.test.js", "test('bare', () => {});\n");
        repo.write("tools/oracle/selftest.py", "# @spec CAP-01#12.2\ndef test_counts():\n    pass\n\ndef check_bare():\n    pass\n");
        assert_eq!(
            repo.violations(),
            vec![
                (Rule::R4, "crates/a/tests/it.rs".into(), 2),
                (Rule::R4, "tools/oracle/selftest.py".into(), 5),
                (Rule::R4, "ui/test/ui.test.js".into(), 1),
            ]
        );
    }

    // @spec README#5.8.2, README#5.8.3
    #[test]
    fn r2_flags_broken_bare_and_empty_anchors() {
        let repo = Repo::new();
        repo.write(
            "crates/a/src/extra.rs",
            "// @spec CAP-01#99\npub fn broken() {}\n// @spec CAP-01\npub fn bare_cap() {}\n// @spec\npub fn empty() {}\n// @spec CAP-01#6, CAP-09#1\npub fn half_valid() {}\n",
        );
        repo.write("crates/a/tests/it.rs", "// @spec CAP-01#6\n#[test]\nfn covers_half_valid() {}\n");
        let v = repo.violations();
        let f = "crates/a/src/extra.rs".to_string();
        assert_eq!(
            v,
            vec![
                (Rule::R2, f.clone(), 1),
                (Rule::R3, f.clone(), 2),
                (Rule::R2, f.clone(), 3),
                (Rule::R3, f.clone(), 4),
                (Rule::R2, f.clone(), 5),
                (Rule::R3, f.clone(), 6),
                (Rule::R2, f.clone(), 7),
            ]
        );
        let msgs: Vec<String> = analyze(repo.root()).violations.into_iter().map(|v| v.message).collect();
        assert!(msgs.iter().any(|m| m.contains("specific section anchor")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("empty @spec tag")), "{msgs:?}");
    }

    // @spec README#5.8.5
    #[test]
    fn r5_flags_code_anchor_without_test_but_not_helper_or_test_only_anchors() {
        let repo = Repo::new();
        repo.write(
            "crates/a/src/extra.rs",
            "// @spec CAP-01#6\npub fn untested() {}\n// @spec CAP-01#6.1\npub fn tested_elsewhere() {}\n",
        );
        repo.write("sdk/ts/test/mock-server.js", "// @spec CAP-01#12\nexport function helperOnly() {}\n");
        assert_eq!(repo.violations(), vec![(Rule::R5, "crates/a/src/extra.rs".into(), 2)]);
        let a = analyze(repo.root());
        assert!(a.violations[0].message.starts_with("CAP-01#6 is cited by 1 code fn(s)"), "{}", a.violations[0]);
        assert_eq!(a.count(Rule::R5), 1);
    }

    // @spec README#5.8.1
    #[test]
    fn r1_flags_broken_design_spec_mapping() {
        let repo = Repo::new();
        fs::remove_file(repo.root().join("docs/specs/CAP-02-build.md")).expect("rm");
        repo.write("sdk/ts/src/index.js", "// @spec CAP-01#6.1\nexport function load() {}\n");
        repo.write("sdk/ts/test/client.test.js", "// @spec CAP-01#6.1\ntest('load', () => {});\n");
        repo.write("docs/specs/CAP-03-orphan.md", "# CAP-03 — Orphan\n## 1. Mapping\n[DESIGN](../DESIGN.md)\n");
        repo.write("docs/specs/CAP-01-data.md", "# Data without its id\n## 1. Mapping\nno link\n## 6. Pack\n### 6.1 Header\n## 12. V\n1. a\n2. b\n");
        let a = analyze(repo.root());
        let r1: Vec<(String, usize, String)> =
            a.violations.iter().filter(|v| v.rule == Rule::R1).map(|v| (v.file.clone(), v.line, v.message.clone())).collect();
        assert_eq!(r1.len(), 4, "{r1:?}");
        assert!(r1.iter().any(|(f, l, m)| f == "docs/DESIGN.md" && *l == 5 && m.contains("CAP-02 has no spec file")));
        assert!(r1.iter().any(|(f, _, m)| f == "docs/specs/CAP-03-orphan.md" && m.contains("no matching capability")));
        assert!(r1.iter().any(|(f, _, m)| f == "docs/specs/CAP-01-data.md" && m.contains("link back")));
        assert!(r1.iter().any(|(f, _, m)| f == "docs/specs/CAP-01-data.md" && m.contains("title")));
        assert_eq!(a.count(Rule::R1), 4);
        assert!(!a.is_clean());
    }

    // @spec README#5.8, README#5.3
    #[test]
    fn unparsable_rust_is_reported_not_skipped() {
        let repo = Repo::new();
        repo.write("crates/a/src/bad.rs", "pub fn oops( {\n");
        let v = repo.violations();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].0, v[0].1.as_str()), (Rule::E0, "crates/a/src/bad.rs"));
    }
}
