//! `--corpus` fixtures served at `GET /fixtures` and `GET /fixtures/<id>` (CAP-13 §5 fixture
//! picker). A directory holding `corpus.json` (`pob2-corpus/1`, CAP-12 §6.1) lists its entries;
//! any other directory lists its `*.xml`, `*.json` and `*.txt` files.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// One servable fixture. `format` is the `load` member the UI uses: `xml`, `code` or `json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixture {
    pub id: String,
    pub label: String,
    pub format: String,
    pub path: PathBuf,
}

// @spec CAP-13#5, CAP-12#6.1
fn load_member(format: &str) -> &'static str {
    match format {
        "xml" | "pob_xml" => "xml",
        "code" | "share_code" => "code",
        _ => "json",
    }
}

/// Load fixtures from a corpus directory or a `corpus.json` file.
// @spec CAP-13#5, CAP-12#6.1
pub fn load(path: &Path) -> Result<Vec<Fixture>, String> {
    let (dir, manifest) = if path.is_file() {
        (path.parent().map(Path::to_path_buf).unwrap_or_default(), Some(path.to_path_buf()))
    } else if path.is_dir() {
        let m = path.join("corpus.json");
        (path.to_path_buf(), m.is_file().then_some(m))
    } else {
        return Err(format!("corpus {} does not exist", path.display()));
    };
    match manifest {
        Some(m) => from_manifest(&dir, &m),
        None => from_dir(&dir),
    }
}

// @spec CAP-13#5, CAP-12#6.1
fn from_manifest(dir: &Path, manifest: &Path) -> Result<Vec<Fixture>, String> {
    let text = std::fs::read_to_string(manifest).map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", manifest.display()))?;
    let entries = v.get("entries").and_then(Value::as_array).ok_or_else(|| format!("{} has no entries array", manifest.display()))?;
    let mut out = Vec::new();
    for e in entries {
        let Some(id) = e.get("id").and_then(Value::as_str) else { continue };
        let Some(rel) = e.pointer("/input/path").and_then(Value::as_str) else { continue };
        let format = e.get("format").or_else(|| e.pointer("/input/format")).and_then(Value::as_str).unwrap_or("json");
        // Corpus paths are repository-relative (`fixtures/x.json`); the corpus usually lives in
        // `<repo>/fixtures/`, so try the parent first, then the directory itself.
        let rel_path = Path::new(rel);
        let mut candidates = Vec::new();
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join(rel_path));
        }
        candidates.push(dir.join(rel_path));
        if let Some(name) = rel_path.file_name() {
            candidates.push(dir.join(name));
        }
        let Some(path) = candidates.into_iter().find(|p| p.is_file()) else {
            return Err(format!("corpus entry {id}: input {rel} not found next to {}", manifest.display()));
        };
        let label = e.get("label").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
            let ex = e.get("expected");
            match ex.and_then(|x| Some((x.get("class")?.as_str()?, x.get("ascendancy")?.as_str()?, x.get("level")?.as_u64()?))) {
                Some((c, a, l)) => format!("{id} ({c}/{a} {l})"),
                None => id.to_owned(),
            }
        });
        out.push(Fixture { id: id.to_owned(), label, format: load_member(format).to_owned(), path });
    }
    Ok(out)
}

// @spec CAP-13#5, CAP-12#6.1
fn from_dir(dir: &Path) -> Result<Vec<Fixture>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    files.sort();
    Ok(files
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?.to_owned();
            let format = match p.extension()?.to_str()? {
                "xml" => "xml",
                "json" => "json",
                "txt" => "code",
                _ => return None,
            };
            Some(Fixture { id: name.clone(), label: name, format: format.to_owned(), path: p })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-13#5, CAP-12#6.1
    #[test]
    fn repo_corpus_lists_moonlaif_and_the_phase2_builds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let f = load(&dir).unwrap();
        let rows: Vec<(&str, &str, &str)> = f.iter().map(|x| (x.id.as_str(), x.format.as_str(), x.label.as_str())).collect();
        assert_eq!(rows, vec![
            ("moonlaif", "json", "moonlaif (Witch/Lich 97)"),
            ("phase2_attack", "xml", "phase2_attack (Ranger/Deadeye 85)"),
            ("phase2_dot", "xml", "phase2_dot (Ranger/Pathfinder 85)"),
        ]);
        assert!(f[0].path.ends_with("fixtures/moonlaif.char.json"));
        assert!(f[1].path.ends_with("fixtures/phase2_attack.xml") && f[2].path.ends_with("fixtures/phase2_dot.xml"));
        // Pointing at the manifest file gives the same list.
        assert_eq!(load(&dir.join("corpus.json")).unwrap(), f);
        assert!(load(Path::new("/no/such/corpus")).is_err());
    }
}
