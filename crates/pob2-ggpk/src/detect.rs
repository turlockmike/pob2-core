//! Auto-detection of local Path of Exile 2 installs and committed `crates/pob2-ggpk/schemas/` assets.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Return `true` if `path` looks like a PoE2 Steam install (`Bundles2/_.index.bin`) or standalone
/// `Content.ggpk` install.
// @spec CAP-01#4, CAP-01#5
pub fn is_poe2_install(path: &Path) -> bool {
    if path.is_file() {
        return path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("Content.ggpk"));
    }
    path.join("Bundles2").join("_.index.bin").is_file()
        || path.join("_.index.bin").is_file()
        || path.join("Content.ggpk").is_file()
}

/// Extract Steam library root paths from a `libraryfolders.vdf` file (`"path" "..."` entries).
// @spec CAP-01#4, CAP-01#5
pub fn parse_steam_library_paths(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in vdf.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(inner) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(raw) = unescape_vdf_value(inner) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        if seen.insert(raw.clone()) {
            out.push(PathBuf::from(raw));
        }
    }
    out
}

// @spec CAP-01#4, CAP-01#5
fn unescape_vdf_value(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(out);
        }
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => return None,
            }
        } else {
            out.push(c);
        }
    }
    None
}

// @spec CAP-01#4, CAP-01#5
fn env_nonempty(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

// @spec CAP-01#4, CAP-01#5
fn steam_vdf_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(p) = env_nonempty("ProgramFiles(x86)") {
            v.push(p.join("Steam").join("steamapps").join("libraryfolders.vdf"));
        }
        if let Some(p) = env_nonempty("ProgramFiles") {
            v.push(p.join("Steam").join("steamapps").join("libraryfolders.vdf"));
        }
        if let Some(p) = env_nonempty("LOCALAPPDATA") {
            v.push(p.join("Steam").join("steamapps").join("libraryfolders.vdf"));
        }
        v.push(PathBuf::from(
            r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf",
        ));
        v.push(PathBuf::from(
            r"C:\Program Files\Steam\steamapps\libraryfolders.vdf",
        ));
    } else if cfg!(target_os = "macos") {
        if let Some(h) = env_nonempty("HOME") {
            v.push(h.join("Library/Application Support/Steam/steamapps/libraryfolders.vdf"));
        }
    } else if let Some(h) = env_nonempty("HOME") {
        v.push(h.join(".local/share/Steam/steamapps/libraryfolders.vdf"));
        v.push(h.join(".steam/steam/steamapps/libraryfolders.vdf"));
        v.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/libraryfolders.vdf"));
    }
    v
}

// @spec CAP-01#4, CAP-01#5
fn fallback_install_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(target_os = "windows") {
        v.push(PathBuf::from(
            r"C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2",
        ));
        v.push(PathBuf::from(
            r"C:\Program Files\Steam\steamapps\common\Path of Exile 2",
        ));
        v.push(PathBuf::from(
            r"C:\Program Files (x86)\Grinding Gear Games\Path of Exile 2",
        ));
        v.push(PathBuf::from(
            r"C:\Program Files\Grinding Gear Games\Path of Exile 2",
        ));
    } else if cfg!(target_os = "macos") {
        if let Some(h) = env_nonempty("HOME") {
            v.push(h.join("Library/Application Support/Steam/steamapps/common/Path of Exile 2"));
        }
    } else if let Some(h) = env_nonempty("HOME") {
        v.push(h.join(".local/share/Steam/steamapps/common/Path of Exile 2"));
        v.push(h.join(".steam/steam/steamapps/common/Path of Exile 2"));
    }
    v
}

/// Auto-detect a local Path of Exile 2 install directory (`POE2_GAME_DIR`, Steam
/// `libraryfolders.vdf`, or standard Steam/Standalone paths).
// @spec CAP-01#4, CAP-01#5
pub fn detect_poe2_dir() -> Result<PathBuf, String> {
    if let Some(env_dir) = env_nonempty("POE2_GAME_DIR") {
        if is_poe2_install(&env_dir) {
            return Ok(env_dir);
        }
        return Err(format!(
            "POE2_GAME_DIR={} does not contain Bundles2/_.index.bin or Content.ggpk",
            env_dir.display()
        ));
    }

    let mut candidates = Vec::new();
    for vdf_path in steam_vdf_candidates() {
        if let Ok(text) = std::fs::read_to_string(&vdf_path) {
            for lib in parse_steam_library_paths(&text) {
                candidates.push(lib.join("steamapps").join("common").join("Path of Exile 2"));
            }
        }
    }
    candidates.extend(fallback_install_candidates());

    let mut checked = Vec::new();
    let mut seen = BTreeSet::new();
    for cand in candidates {
        if !seen.insert(cand.clone()) {
            continue;
        }
        if is_poe2_install(&cand) {
            return Ok(cand);
        }
        checked.push(cand.display().to_string());
    }

    Err(format!(
        "could not auto-detect a Path of Exile 2 install (checked: {}). Pass `--poe2 \"<Path of Exile 2 dir>\"` (or set POE2_GAME_DIR), or download the prebuilt pack via `python3 tools/get-pack.py`.",
        if checked.is_empty() {
            "<none>".to_string()
        } else {
            checked.join(", ")
        }
    ))
}

/// Locate a committed schema/overlay/rules asset under `crates/pob2-ggpk/schemas/`.
// @spec CAP-01#4, CAP-01#6
pub fn resolve_schema_asset(filename: &str) -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("crates/pob2-ggpk/schemas").join(filename),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("schemas")
            .join(filename),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("schemas").join(filename));
            for anc in exe.ancestors().skip(1).take(4) {
                candidates.push(anc.join("crates/pob2-ggpk/schemas").join(filename));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5
    #[test]
    fn parses_steam_library_paths_from_vdf() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"apps"
		{
			"2694490"		"12345"
		}
	}
	"2"
	{
		"path"		"D:\\SteamLibrary"
	}
}
"#;
        let libs = parse_steam_library_paths(vdf);
        assert_eq!(
            libs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary"),
            ]
        );
    }

    // @spec CAP-01#4, CAP-01#6
    #[test]
    fn resolves_committed_schema_assets() {
        assert!(resolve_schema_asset("poe2-0.5.5h.schema.json").is_some());
        assert!(resolve_schema_asset("skill-stat-map-0.5.5h.json").is_some());
        assert!(resolve_schema_asset("uniques-0.5.5h.json").is_some());
    }
}
