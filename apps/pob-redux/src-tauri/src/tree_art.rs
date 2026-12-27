//! Passive tree art: downloaded once from R2 into the app's data folder; the bundle ships only small offline copies or static 1.0 sheets.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::downloads::{self, Job, Status};
use crate::game::Game;
use crate::AppState;

#[derive(Deserialize)]
struct FileList {
    files: BTreeMap<String, ArtFile>,
    #[serde(default)]
    offline: HashSet<String>,
}

#[derive(Deserialize)]
struct ArtJson {
    version: String,
    files: BTreeMap<String, ArtFile>,
    #[serde(default)]
    offline: HashSet<String>,
    manifest: Option<serde_json::Value>,
}

#[derive(Deserialize, Clone)]
struct ArtFile {
    hash: String,
    size: u64,
}

#[derive(Clone)]
struct ArtCatalog {
    version: String,
    list: Arc<FileList>,
    manifest_bytes: Option<Arc<Vec<u8>>>,
    from_pob_root: bool,
}

/// Resolved tree art asset, either on disk or synthesized from embedded `art.json` metadata.
pub enum Located {
    Path(PathBuf),
    Bytes { bytes: Vec<u8>, mime: &'static str },
}

fn key(rel: &str, file: &ArtFile) -> String {
    let ext = rel.rsplit_once('.').map_or("bin", |(_, e)| e);
    format!("{}.{ext}", file.hash)
}

fn statuses() -> &'static Mutex<HashMap<&'static str, Status>> {
    static S: OnceLock<Mutex<HashMap<&'static str, Status>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn publish(app: &AppHandle, status: Status) {
    statuses().lock().unwrap().insert(status.game.id(), status.clone());
    let _ = app.emit("tree-art", status);
}

fn store_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_local_data_dir().ok().map(|d| d.join("tree-art"))
}

fn dev_store() -> Option<PathBuf> {
    downloads::dev_files().then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/tree-art/store"))
}

fn present(store: &Path, key: &str) -> bool {
    store.join(key).is_file() || dev_store().is_some_and(|d| d.join(key).is_file())
}

fn has_trees_files(dir: &Path) -> bool {
    dir.join("art.json").is_file() || dir.join("1_0").join("web").join("manifest.json").is_file()
}

/// Locate the static `trees/poe2` directory (for bundled `1_0/web/*`, `Assets/*`, and `art.json`)
/// without requiring `Launch.lua` or `POB_REDUX_POB_ROOT`.
pub(crate) fn find_trees_dir(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("POB_REDUX_TREES_DIR") {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(res) = app.path().resource_dir() {
        candidates.push(res.join("trees").join("poe2"));
        candidates.push(res.join("resources").join("trees").join("poe2"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            candidates.push(anc.join("trees").join("poe2"));
            candidates.push(anc.join("apps").join("pob-redux").join("trees").join("poe2"));
        }
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../trees/poe2"));
    candidates.into_iter().find(|p| has_trees_files(p))
}

fn load_catalog(pob_root: &Path, trees_dir: Option<&Path>) -> Option<ArtCatalog> {
    static LISTS: OnceLock<Mutex<HashMap<(PathBuf, PathBuf), ArtCatalog>>> = OnceLock::new();
    let lists = LISTS.get_or_init(Default::default);
    let cache_key = (
        pob_root.to_path_buf(),
        trees_dir.map(Path::to_path_buf).unwrap_or_default(),
    );
    if let Some(found) = lists.lock().unwrap().get(&cache_key) {
        return Some(found.clone());
    }

    let found = if !pob_root.as_os_str().is_empty() && pob_root.join("SYNC.json").is_file() {
        let sync: serde_json::Value = serde_json::from_slice(&std::fs::read(pob_root.join("SYNC.json")).ok()?).ok()?;
        let version = sync.get("tree_art")?.as_str()?.to_string();
        let path = pob_root.join("TreeData").join(&version).join("web").join("files.json");
        let list: FileList = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        ArtCatalog {
            version,
            list: Arc::new(list),
            manifest_bytes: None,
            from_pob_root: true,
        }
    } else {
        let td = trees_dir?;
        let art_path = td.join("art.json");
        let art: ArtJson = serde_json::from_slice(&std::fs::read(&art_path).ok()?).ok()?;
        let manifest_bytes = art
            .manifest
            .and_then(|m| serde_json::to_vec(&m).ok())
            .map(Arc::new);
        ArtCatalog {
            version: art.version,
            list: Arc::new(FileList { files: art.files, offline: art.offline }),
            manifest_bytes,
            from_pob_root: false,
        }
    };

    lists.lock().unwrap().insert(cache_key, found.clone());
    Some(found)
}

fn trees_asset_fallback(trees_dir: &Path, inner: &str) -> Option<PathBuf> {
    let assets_dir = trees_dir.join("Assets");
    let mapped = match inner {
        "JewelRing.png" => assets_dir.join("ring.png"),
        "ShadedInnerRing.png"
        | "ShadedInnerRingFlipped.png"
        | "ShadedOuterRing.png"
        | "ShadedOuterRingFlipped.png" => assets_dir.join(inner),
        _ => return None,
    };
    mapped.is_file().then_some(mapped)
}

/// Pure-path resolution helper shared between `locate` and unit tests.
pub(crate) fn locate_with_dirs(
    store: Option<&Path>,
    dev: Option<&Path>,
    pob_root: &Path,
    trees_dir: Option<&Path>,
    rel: &str,
) -> Option<Located> {
    let has_pob_root = !pob_root.as_os_str().is_empty();
    let bundled = has_pob_root.then(|| pob_root.join(rel));

    if let Some(inner_asset) = rel.strip_prefix("Assets/") {
        if let Some(td) = trees_dir {
            let p = td.join("Assets").join(inner_asset);
            if p.is_file() {
                return Some(Located::Path(p));
            }
        }
        return bundled.filter(|p| p.is_file()).map(Located::Path);
    }

    let Some((version, inner)) = rel.strip_prefix("TreeData/").and_then(|r| r.split_once("/web/")) else {
        return bundled.filter(|p| p.is_file()).map(Located::Path);
    };

    // Static per-version tree art shipped in trees/poe2/<version>/web/ (e.g., 1_0/web/*)
    if let Some(td) = trees_dir {
        let local_static = td.join(version).join("web").join(inner);
        if local_static.is_file() {
            return Some(Located::Path(local_static));
        }
    }

    let catalog = load_catalog(pob_root, trees_dir);
    let Some(cat) = catalog else {
        if let Some(td) = trees_dir {
            if let Some(fb) = trees_asset_fallback(td, inner) {
                return Some(Located::Path(fb));
            }
        }
        return bundled.filter(|p| p.is_file()).map(Located::Path);
    };

    if cat.version == version && inner == "manifest.json" {
        if let Some(b) = bundled.as_ref().filter(|p| p.is_file()) {
            return Some(Located::Path(b.clone()));
        }
        if let Some(bytes) = &cat.manifest_bytes {
            return Some(Located::Bytes {
                bytes: bytes.as_ref().clone(),
                mime: "application/json",
            });
        }
    }

    let Some(file) = cat.list.files.get(inner).filter(|_| cat.version == version) else {
        if let Some(td) = trees_dir {
            if let Some(fb) = trees_asset_fallback(td, inner) {
                return Some(Located::Path(fb));
            }
        }
        return bundled.filter(|p| p.is_file()).map(Located::Path);
    };

    if cat.from_pob_root && cat.list.offline.contains(inner) {
        if let Some(b) = bundled.filter(|p| p.is_file()) {
            return Some(Located::Path(b));
        }
    }

    let k = key(inner, file);
    if let Some(found) = store.into_iter().chain(dev).map(|d| d.join(&k)).find(|p| p.is_file()) {
        return Some(Located::Path(found));
    }

    if let Some(td) = trees_dir {
        if let Some(fb) = trees_asset_fallback(td, inner) {
            return Some(Located::Path(fb));
        }
    }

    None
}

/// The asset behind a `pobasset://` relative path, or `None` when downloaded art is not in the store yet.
pub fn locate(app: &AppHandle, pob_root: &Path, rel: &str) -> Option<Located> {
    let store = store_dir(app);
    let dev = dev_store();
    let trees_dir = find_trees_dir(app);
    locate_with_dirs(store.as_deref(), dev.as_deref(), pob_root, trees_dir.as_deref(), rel)
}

/// Downloads the game's missing tree art, reporting progress as `tree-art` events.
pub async fn ensure(app: &AppHandle, game: Game, pob_root: &Path) {
    if matches!(statuses().lock().unwrap().get(game.id()).map(|s| s.state), Some("checking" | "downloading")) {
        return;
    }
    publish(app, Status::new(game, "checking"));
    let status = download(app, game, pob_root).await;
    let ready = status.state == "ready";
    if let Some(e) = &status.error {
        log::warn!("tree art for {}: {e}", game.id());
    }
    publish(app, status);
    if ready {
        cleanup(app);
    }
}

async fn download(app: &AppHandle, game: Game, pob_root: &Path) -> Status {
    let trees_dir = (game == Game::Poe2).then(|| find_trees_dir(app)).flatten();
    if game != Game::Poe2 && pob_root.as_os_str().is_empty() {
        return Status::new(game, "none");
    }
    let Some(cat) = load_catalog(pob_root, trees_dir.as_deref()) else {
        return Status::new(game, "none");
    };
    let Some(store) = store_dir(app) else {
        return Status { error: Some("no app data folder".into()), ..Status::new(game, "failed") };
    };
    let base = downloads::base_url();
    let jobs: Vec<Job> = cat
        .list
        .files
        .iter()
        .filter(|(rel, _)| {
            // Only skip offline entries if they actually exist on disk under pob_root; in standalone
            // pob2-core mode there is no bundled TreeData/<version>/web folder, so fetch all of them once.
            if !cat.from_pob_root || !cat.list.offline.contains(rel.as_str()) {
                return true;
            }
            !pob_root
                .join("TreeData")
                .join(&cat.version)
                .join("web")
                .join(rel.as_str())
                .is_file()
        })
        .map(|(rel, f)| (key(rel, f), f))
        .filter(|(key, _)| !present(&store, key))
        .map(|(key, f)| Job { url: format!("{base}/tree/{key}"), hash: f.hash.clone(), size: f.size, dest: store.join(&key) })
        .collect();
    let total: u64 = jobs.iter().map(|j| j.size).sum();
    if jobs.is_empty() {
        return Status::new(game, "ready");
    }
    publish(app, Status { total, ..Status::new(game, "downloading") });
    let reporter = app.clone();
    let progress = downloads::throttled(total, move |done| publish(&reporter, Status { done, total, ..Status::new(game, "downloading") }));
    match downloads::fetch_all(jobs, progress).await {
        Ok(()) => Status { done: total, total, ..Status::new(game, "ready") },
        Err(e) => Status { total, error: Some(e), ..Status::new(game, "failed") },
    }
}

/// Deletes stored files neither game's current art lists.
fn cleanup(app: &AppHandle) {
    let Some(store) = store_dir(app) else { return };
    let mut keep = HashSet::new();
    let mut any_catalog = false;
    for game in [Game::Poe1, Game::Poe2] {
        let pob_root = crate::find_pob_root(app, game).unwrap_or_default();
        let trees_dir = (game == Game::Poe2).then(|| find_trees_dir(app)).flatten();
        if let Some(cat) = load_catalog(&pob_root, trees_dir.as_deref()) {
            any_catalog = true;
            keep.extend(cat.list.files.iter().map(|(rel, f)| key(rel, f)));
        }
    }
    if !any_catalog {
        return;
    }
    for entry in std::fs::read_dir(&store).into_iter().flatten().flatten() {
        if !keep.contains(entry.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[tauri::command]
pub fn tree_art_status(state: State<'_, AppState>) -> Status {
    let game = state.game();
    statuses().lock().unwrap().get(game.id()).cloned().unwrap_or_else(|| Status::new(game, "checking"))
}

#[tauri::command]
pub fn tree_art_retry(app: AppHandle, state: State<'_, AppState>) {
    downloads::start(&app, state.game(), state.pob_root());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_trees_dir_serves_1_0_and_the_shared_atlas_without_pob_root() {
        let trees_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../trees/poe2");
        assert!(trees_dir.join("art.json").is_file(), "missing trees/poe2/art.json");
        assert!(trees_dir.join("1_0/web/manifest.json").is_file(), "missing 1_0/web/manifest.json");

        let empty_root = Path::new("");
        match locate_with_dirs(None, None, empty_root, Some(&trees_dir), "TreeData/1_0/web/manifest.json") {
            Some(Located::Path(p)) => assert!(p.ends_with("1_0\\web\\manifest.json") || p.ends_with("1_0/web/manifest.json")),
            other => panic!("expected static Path for 1_0 manifest, got {:?}", other.is_some()),
        }
        match locate_with_dirs(None, None, empty_root, Some(&trees_dir), "TreeData/1_0/web/skills.webp") {
            Some(Located::Path(p)) => assert!(p.is_file()),
            other => panic!("expected static Path for 1_0 skills.webp, got {:?}", other.is_some()),
        }
        // art.json lists the downloadable atlas; it keeps the version it was drawn for, and the 1_0
        // manifest takes its group, jewel and frame art from it.
        match locate_with_dirs(None, None, empty_root, Some(&trees_dir), "TreeData/0_5/web/manifest.json") {
            Some(Located::Bytes { bytes, mime }) => {
                assert_eq!(mime, "application/json");
                let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert!(v.get("assets").is_some());
            }
            other => panic!("expected synthesized Bytes for 0_5 manifest, got {:?}", other.is_some()),
        }
        match locate_with_dirs(None, None, empty_root, Some(&trees_dir), "TreeData/0_5/web/JewelRing.png") {
            Some(Located::Path(p)) => assert!(p.is_file()),
            other => panic!("expected Assets fallback for JewelRing.png, got {:?}", other.is_some()),
        }
    }
}
