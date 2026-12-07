//! Data Pack discovery (CAP-11 §10.3). First match wins:
//! 1. `--pack PATH` (file or directory) · 2. `$POB2_PACK` · 3. `./packs/poe2-0_5.pack`, else the
//!    newest `*.pack` in `./packs/` · 4. next to the executable (`pob2.pack`, then `packs/`) ·
//!    5. the per-user data dir · 6. the system data dirs.
//!
//! Within a directory holding several packs the newest tree version wins, ties broken by pack hash
//! ascending (`pack.multiple_candidates`, info). A pack with a mismatched schema is skipped with
//! `pack.schema_mismatch` (warning). Discovery never touches the network and never writes.

use pob2_data::{Diagnostic, Pack};
use pob2_sdk::{ErrorCode, ErrorObject, PackInfo};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const DEFAULT_PACK_NAME: &str = "poe2-0_5.pack";

/// One searched location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Searched {
    pub step: &'static str,
    pub path: PathBuf,
    /// `chosen`, `missing`, `empty`, `candidate`, `skipped: <reason>` or `not reached`.
    pub status: String,
}

impl Searched {
    // @spec CAP-11#10.3
    pub fn to_json(&self) -> Value {
        json!({ "step": self.step, "path": self.path.display().to_string(), "status": self.status })
    }
}

/// A pack chosen by discovery.
pub struct Chosen {
    pub step: &'static str,
    pub path: PathBuf,
    pub pack: Pack,
    pub reason: String,
}

pub struct Discovery {
    pub chosen: Option<Chosen>,
    pub searched: Vec<Searched>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Discovery {
    // @spec CAP-11#10.3
    pub fn searched_json(&self) -> Value {
        Value::Array(self.searched.iter().map(Searched::to_json).collect())
    }

    /// The `pack` error for "no pack anywhere" (`pack.not_found` listing every searched path).
    // @spec CAP-11#10.3, CAP-11#9
    pub fn not_found_error(&self) -> ErrorObject {
        let paths: Vec<String> = self.searched.iter().map(|s| s.path.display().to_string()).collect();
        let msg = "no Data Pack found; download packs/poe2-0_5.pack with `python3 tools/get-pack.py` (or from https://github.com/turlockmike/pob2-core/releases/tag/pack-0.5.5h), build from a local PoE2 install with `cargo run --release -p pob2-ggpk -- build-pack`, or pass --pack PATH / set POB2_PACK";
        ErrorObject::new(ErrorCode::Pack, msg).with_data(json!({
            "diagnostic": Diagnostic::error("pack.not_found", "CAP-11", "pack", msg).with_data(json!({ "searched": paths })),
            "searched": self.searched_json(),
        }))
    }
}

/// Every location in discovery order: `(step, path, is_dir_scan)`.
// @spec CAP-11#10.3
pub fn locations(explicit: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    let mut v: Vec<(&'static str, PathBuf)> = Vec::new();
    if let Some(p) = explicit {
        v.push(("--pack", p.to_path_buf()));
    }
    if let Some(p) = std::env::var_os("POB2_PACK").filter(|s| !s.is_empty()) {
        v.push(("$POB2_PACK", PathBuf::from(p)));
    }
    v.push(("./packs", PathBuf::from("packs").join(DEFAULT_PACK_NAME)));
    v.push(("./packs", PathBuf::from("packs")));
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push(("exe dir", dir.join("pob2.pack")));
        v.push(("exe dir", dir.join("packs")));
    }
    for p in user_data_dirs() {
        v.push(("user data dir", p));
    }
    for p in system_data_dirs() {
        v.push(("system data dir", p));
    }
    v
}

// @spec CAP-11#10.3.5
fn env_path(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|s| !s.is_empty()).map(PathBuf::from)
}

// @spec CAP-11#10.3.5
fn user_data_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        env_path("LOCALAPPDATA").map(|p| p.join("pob2").join("packs")).into_iter().collect()
    } else if cfg!(target_os = "macos") {
        env_path("HOME").map(|h| h.join("Library/Application Support/pob2/packs")).into_iter().collect()
    } else {
        env_path("XDG_DATA_HOME")
            .or_else(|| env_path("HOME").map(|h| h.join(".local/share")))
            .map(|p| p.join("pob2/packs"))
            .into_iter()
            .collect()
    }
}

// @spec CAP-11#10.3.6
fn system_data_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        env_path("ProgramData").map(|p| p.join("pob2").join("packs")).into_iter().collect()
    } else if cfg!(target_os = "macos") {
        vec![PathBuf::from("/opt/homebrew/share/pob2/packs"), PathBuf::from("/usr/local/share/pob2/packs")]
    } else {
        vec![PathBuf::from("/usr/local/share/pob2/packs"), PathBuf::from("/usr/share/pob2/packs")]
    }
}

/// Numeric sort key of a tree version label (`0_5` ⇒ `[0, 5]`).
// @spec CAP-11#10.3
fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect()
}

// @spec CAP-11#10.3
fn skip_diag(path: &Path, e: &pob2_data::format::PackError) -> Diagnostic {
    let code = if e.code == "pack.schema_mismatch" { "pack.schema_mismatch" } else { e.code };
    Diagnostic::warning(code, "CAP-11", path.display().to_string(), format!("skipped {}: {}", path.display(), e.message))
}

/// Open every `*.pack` directly in `dir`, sorted by file name.
// @spec CAP-11#10.3
fn packs_in_dir(dir: &Path) -> Vec<(PathBuf, Result<Pack, pob2_data::format::PackError>)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> =
        rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "pack")).collect();
    files.sort();
    files.into_iter().map(|p| { let r = Pack::open(&p); (p, r) }).collect()
}

/// Run discovery. With `explicit`, a missing or unreadable `--pack` is final (no fallback).
// @spec CAP-11#10.3, CAP-11#10.3.1
pub fn discover(explicit: Option<&Path>) -> Discovery {
    let mut d = Discovery { chosen: None, searched: Vec::new(), diagnostics: Vec::new() };
    for (step, path) in locations(explicit) {
        if d.chosen.is_some() {
            d.searched.push(Searched { step, path, status: "not reached".into() });
            continue;
        }
        if path.is_file() {
            match Pack::open(&path) {
                Ok(pack) => {
                    d.searched.push(Searched { step, path: path.clone(), status: "chosen".into() });
                    d.chosen = Some(Chosen { step, path, pack, reason: format!("first match in discovery order ({step})") });
                }
                Err(e) => {
                    d.diagnostics.push(skip_diag(&path, &e));
                    d.searched.push(Searched { step, path, status: format!("skipped: {}: {}", e.code, e.message) });
                }
            }
        } else if path.is_dir() {
            let mut ok: Vec<(PathBuf, Pack)> = Vec::new();
            for (p, r) in packs_in_dir(&path) {
                match r {
                    Ok(pack) => ok.push((p, pack)),
                    Err(e) => {
                        d.diagnostics.push(skip_diag(&p, &e));
                        d.searched.push(Searched { step, path: p, status: format!("skipped: {}: {}", e.code, e.message) });
                    }
                }
            }
            if ok.is_empty() {
                d.searched.push(Searched { step, path, status: "empty".into() });
                continue;
            }
            ok.sort_by(|(_, a), (_, b)| {
                version_key(&b.header().latest_tree_version)
                    .cmp(&version_key(&a.header().latest_tree_version))
                    .then_with(|| a.pack_hash().cmp(b.pack_hash()))
            });
            let n = ok.len();
            let (best_path, best) = ok.remove(0);
            if n > 1 {
                let skipped: Vec<String> = ok.iter().map(|(p, _)| p.display().to_string()).collect();
                d.diagnostics.push(
                    Diagnostic::info("pack.multiple_candidates", "CAP-11", path.display().to_string(), format!("{n} packs in {}; chose {}", path.display(), best_path.display()))
                        .with_data(json!({ "chosen": best_path.display().to_string(), "skipped": skipped })),
                );
            }
            for (p, _) in &ok {
                d.searched.push(Searched { step, path: p.clone(), status: "candidate".into() });
            }
            d.searched.push(Searched { step, path: best_path.clone(), status: "chosen".into() });
            let reason = if n > 1 {
                format!("newest tree version among {n} packs in {} ({step}); ties by pack hash", path.display())
            } else {
                format!("only pack in {} ({step})", path.display())
            };
            d.chosen = Some(Chosen { step, path: best_path, pack: best, reason });
        } else {
            d.searched.push(Searched { step, path, status: "missing".into() });
        }
        // An explicit --pack that did not yield a pack ends discovery.
        if step == "--pack" && d.chosen.is_none() {
            break;
        }
    }
    d
}

/// Every readable pack in every location (`pob2 pack list`).
// @spec CAP-11#10.3
pub fn list(explicit: Option<&Path>) -> (Vec<(&'static str, PackInfo)>, Vec<Searched>, Vec<Diagnostic>) {
    let mut packs = Vec::new();
    let mut searched = Vec::new();
    let mut diags = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (step, path) in locations(explicit) {
        let files: Vec<(PathBuf, Result<Pack, pob2_data::format::PackError>)> = if path.is_file() {
            vec![(path.clone(), Pack::open(&path))]
        } else if path.is_dir() {
            packs_in_dir(&path)
        } else {
            searched.push(Searched { step, path, status: "missing".into() });
            continue;
        };
        if files.is_empty() {
            searched.push(Searched { step, path, status: "empty".into() });
        }
        for (p, r) in files {
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            match r {
                Ok(pack) => {
                    let dup = !seen.insert(canon);
                    searched.push(Searched { step, path: p.clone(), status: if dup { "duplicate".into() } else { "candidate".into() } });
                    if !dup {
                        packs.push((step, PackInfo::from_pack(&pack, Some(p.display().to_string()))));
                    }
                }
                Err(e) => {
                    diags.push(skip_diag(&p, &e));
                    searched.push(Searched { step, path: p, status: format!("skipped: {}: {}", e.code, e.message) });
                }
            }
        }
    }
    (packs, searched, diags)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#10.3
    #[test]
    fn version_keys_order_numerically() {
        assert!(version_key("0_10") > version_key("0_5"));
        assert!(version_key("1_0") > version_key("0_10"));
        assert_eq!(version_key("0_5"), vec![0, 5]);
    }

    // @spec CAP-11#10.3, CAP-11#10.3.1, CAP-11#9
    #[test]
    fn explicit_missing_pack_is_final() {
        let d = discover(Some(Path::new("/definitely/not/here.pack")));
        assert!(d.chosen.is_none());
        assert_eq!(d.searched.len(), 1);
        assert_eq!(d.searched[0].status, "missing");
        let e = d.not_found_error();
        assert_eq!(e.code, ErrorCode::Pack);
        assert_eq!(e.data.unwrap()["diagnostic"]["code"], "pack.not_found");
    }

    // @spec CAP-11#10.3, CAP-11#10.3.1, CAP-11#10.3.5, CAP-11#10.3.6
    #[test]
    fn locations_follow_spec_order() {
        let l = locations(Some(Path::new("x.pack")));
        assert_eq!(l[0].0, "--pack");
        let steps: Vec<&str> = l.iter().map(|x| x.0).collect();
        let pos = |s: &str| steps.iter().position(|x| *x == s).unwrap();
        assert!(pos("./packs") < pos("user data dir"));
        assert!(pos("user data dir") < pos("system data dir"));
    }
}
