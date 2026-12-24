//! Pure-Rust PoB2 calculation engine adapter (`pob2-core` -> `pob-redux` JSON bridge).
//!
//! Zero LuaJIT / zero `mlua`: every build import, passive tree graph operation, stat calculation,
//! Full DPS sum, breakdown, search, what-if delta, and multi-threaded Node Power sweep runs
//! natively in Rust through `pob2-core` (`pob2-data`, `pob2-model`, `pob2-calc`, `pob2-cli`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use pob2_cli::{Engine as CoreEngine, EngineOptions};
use pob2_data::model::{node_flags, NodeKind};
use pob2_data::Pack;
use pob2_model::{BuildDoc, ConfigValue, ImportOptions, SourceFormat};
use serde_json::{json, Map, Value};

use crate::{Error, Result};

mod config;
mod items;
mod optimizer;
mod power;
mod skills;
mod stats;
mod tree;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Directory containing PoB2 assets (`TreeData/0_5/tree.json`, sprites) or a `packs/` dir.
    pub pob_root: PathBuf,
    /// User directory holding `Path of Building (PoE2)/Builds/`.
    pub user_dir: PathBuf,
    /// Unused by `pob2-core` (retained for API compatibility).
    pub cache_dir: Option<PathBuf>,
    /// Unused by `pob2-core` (retained for API compatibility).
    pub data_dir: Option<PathBuf>,
}

fn default_build_xml(tree_version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="1" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Config activeConfigSet="1"><ConfigSet id="1" title="Default"/></Config>
	<Items activeItemSet="1" useSecondWeaponSet="false" showStatDifferences="true"><ItemSet id="1" title="Default" useSecondWeaponSet="false"/></Items>
	<Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
	<Tree activeSpec="1"><Spec title="Default" treeVersion="{tree_version}" classId="1" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>
"#
    )
}

const POE2_SLOT_ORDER: &[(&str, &str, Option<u8>)] = &[
    ("Weapon 1", "Weapon 1", Some(1)),
    ("Weapon 2", "Weapon 2", Some(1)),
    ("Weapon 1 Swap", "Weapon 1 (Set II)", Some(2)),
    ("Weapon 2 Swap", "Weapon 2 (Set II)", Some(2)),
    ("Helmet", "Helmet", None),
    ("Body Armour", "Body Armour", None),
    ("Gloves", "Gloves", None),
    ("Boots", "Boots", None),
    ("Amulet", "Amulet", None),
    ("Ring 1", "Ring 1", None),
    ("Ring 2", "Ring 2", None),
    ("Belt", "Belt", None),
    ("Flask 1", "Life Flask", None),
    ("Flask 2", "Mana Flask", None),
    ("Charm 1", "Charm 1", None),
    ("Charm 2", "Charm 2", None),
    ("Charm 3", "Charm 3", None),
];

struct SharedPack {
    pack: Arc<Pack>,
    pack_path: PathBuf,
    rules_dir: PathBuf,
}

static SHARED_PACK: OnceLock<std::result::Result<SharedPack, String>> = OnceLock::new();

const PACK_FILENAMES: [&str; 2] = ["poe2-1_0.pack", "poe2-0_5.pack"];

fn push_dir_packs(candidates: &mut Vec<PathBuf>, dir: &Path) {
    for name in PACK_FILENAMES {
        candidates.push(dir.join(name));
    }
}

fn resolve_pack_and_rules(cfg: &EngineConfig) -> Result<&'static SharedPack> {
    let res = SHARED_PACK.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("POB2_PACK") {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                push_dir_packs(&mut candidates, &pb);
            } else {
                candidates.push(pb);
            }
        }
        if !cfg.pob_root.as_os_str().is_empty() {
            push_dir_packs(&mut candidates, &cfg.pob_root.join("packs"));
            push_dir_packs(&mut candidates, &cfg.pob_root);
        }
        // In-repo layout: apps/pob-redux/target/{release,debug}/pob-redux -> ../../../../packs/
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                push_dir_packs(&mut candidates, &dir.join("packs"));
                push_dir_packs(&mut candidates, dir);
                push_dir_packs(&mut candidates, &dir.join("../../packs"));
                push_dir_packs(&mut candidates, &dir.join("../../../../packs"));
            }
        }
        // Compile-time repo fallback: apps/pob-redux/crates/pob-engine -> ../../../../packs/
        push_dir_packs(&mut candidates, &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs"));
        push_dir_packs(&mut candidates, Path::new("packs"));

        let discovered = candidates
            .into_iter()
            .find(|p| p.is_file())
            .or_else(|| pob2_cli::discovery::discover(None).chosen.map(|c| c.path));

        let pack_path = discovered.ok_or_else(|| {
            "could not locate a PoE2 data pack (packs/poe2-1_0.pack or packs/poe2-0_5.pack; download via `python3 tools/get-pack.py` or build locally, or set POB2_PACK)".to_string()
        })?;
        let rules_dir = pack_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let pack = Pack::open(&pack_path).map_err(|e| format!("failed to open {}: {e:?}", pack_path.display()))?;
        Ok(SharedPack { pack: Arc::new(pack), pack_path, rules_dir })
    });
    res.as_ref().map_err(|e| Error::Other(e.clone()))
}

use crate::poe2_features::{CompareEntry, GearOptJob, SharedItemEntry, SkillOptJob, UniqueRankEntry};

/// Named loadout bundling one tree spec, skill set, item set, and config set.
#[derive(Debug, Clone)]
pub(crate) struct LoadoutEntry {
    pub name: String,
    pub spec_idx: usize,
    pub skill_set_id: u32,
    pub item_set_id: u32,
    pub config_set_id: u32,
}

/// Cached parallel `upgrade(kind: "support")` results for `(rev, group_index, sort_field)`.
#[derive(Debug, Clone)]
pub(crate) struct SupportDpsCache {
    pub base_dps: f64,
    /// Map of lowercase gem name -> `(after_val, delta)`.
    pub scores: HashMap<String, (f64, f64)>,
    /// Lowercase gem names that are valid compatible supports for this socket group.
    pub valid_names: std::collections::HashSet<String>,
}

/// Pure-Rust `pob2-core` engine behind `pob-redux`'s JSON-in/JSON-out method table.
pub struct Engine {
    pub(crate) cfg: EngineConfig,
    pub(crate) pack: Arc<Pack>,
    pub(crate) core: CoreEngine,
    pub(crate) build_id: String,
    pub(crate) doc: BuildDoc,
    pub(crate) specs: Vec<pob2_model::Passives>,
    pub(crate) active_spec: usize,
    pub(crate) loadouts: Vec<LoadoutEntry>,
    pub(crate) active_loadout: String,
    pub(crate) build_name: String,
    build_file: Option<String>,
    generation: u64,
    pub(crate) rev: u64,
    findings_rev: u64,
    ignored_findings: std::collections::BTreeSet<String>,
    pub(crate) overview_columns: BTreeMap<String, Vec<String>>,
    unsaved: bool,
    undo_stack: Vec<String>,
    redo_stack: Vec<String>,
    checkpoints: Vec<(String, String)>,
    linked_character_name: Option<String>,
    linked_character_realm: Option<String>,
    last_summary: Option<Value>,
    last_power: Option<Value>,
    calc_mode: String,
    show_stat_diffs: bool,
    notes: String,
    app_options: Value,
    skills_options: Value,
    pub(crate) support_dps_cache: BTreeMap<(u64, u32, String), SupportDpsCache>,
    pub(crate) unique_rank_cache: BTreeMap<(u64, String, String), BTreeMap<String, UniqueRankEntry>>,
    pub(crate) shared_items: Vec<SharedItemEntry>,
    pub(crate) compare_entries: Vec<CompareEntry>,
    pub(crate) compare_active: usize,
    pub(crate) gear_opt_job: Option<GearOptJob>,
    pub(crate) skill_opt_job: Option<SkillOptJob>,
    pub(crate) party_boxes: BTreeMap<String, String>,
    pub(crate) party_export_buffs: bool,
    pub(crate) trade_weights: Value,
    pub(crate) last_trade_query: String,
    started: Instant,
    pub boot_ms: u128,
}

impl Engine {
    pub fn boot(cfg: EngineConfig) -> Result<Self> {
        let t0 = Instant::now();
        let _ = std::fs::create_dir_all(&cfg.user_dir);
        let shared = resolve_pack_and_rules(&cfg)?;
        let workers = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
        let opts = EngineOptions {
            pack_path: Some(shared.pack_path.display().to_string()),
            rules_dir: if shared.pack.has_embedded_rules() {
                None
            } else {
                Some(shared.rules_dir.clone())
            },
            workers,
            ..EngineOptions::default()
        };
        let core = CoreEngine::new(shared.pack.clone(), opts);
        let default_xml = default_build_xml(&shared.pack.header().latest_tree_version);
        let doc = pob2_model::import(&default_xml, Some(&shared.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("default build import failed: {e}")))?;
        let loaded = core
            .call("load", json!({ "xml": default_xml }))
            .map_err(|e| Error::Other(format!("core load failed: {e:?}")))?;
        let build_id = loaded["build_id"].as_str().unwrap_or("b1").to_string();
        let boot_ms = t0.elapsed().as_millis();
        log::info!("pob2-core (zero-LuaJIT) engine booted in {boot_ms} ms ({workers} workers)");
        let initial_spec = doc.passives.clone();
        let initial_loadout = LoadoutEntry {
            name: "Default".into(),
            spec_idx: 0,
            skill_set_id: doc.selection.active_skill_set,
            item_set_id: doc.selection.active_item_set,
            config_set_id: doc.selection.active_config_set,
        };
        let initial_notes = extract_notes_from_doc(&doc);
        let mut engine = Self {
            cfg,
            pack: shared.pack.clone(),
            core,
            build_id,
            doc,
            specs: vec![initial_spec],
            active_spec: 0,
            loadouts: vec![initial_loadout],
            active_loadout: "Default".into(),
            build_name: "Unnamed build".into(),
            build_file: None,
            generation: 1,
            rev: 1,
            findings_rev: 1,
            ignored_findings: std::collections::BTreeSet::new(),
            overview_columns: BTreeMap::new(),
            unsaved: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            checkpoints: Vec::new(),
            linked_character_name: None,
            linked_character_realm: None,
            last_summary: None,
            last_power: None,
            calc_mode: "EFFECTIVE".into(),
            show_stat_diffs: true,
            notes: initial_notes,
            app_options: json!({
                "showThousandsSeparators": true,
                "thousandsSeparator": ",",
                "decimalSeparator": ".",
                "defaultGemQuality": 0,
                "defaultCharLevel": 1,
                "defaultItemAffixQuality": 0.5,
            }),
            skills_options: json!({
                "defaultGemLevel": "normalMaximum",
                "defaultGemQuality": 0,
                "sortGemsByDPS": true,
                "sortGemsByDPSField": "FullDPS",
                "showSupportGemTypes": "ALL",
                "showLegacyGems": false,
                "sortFields": [
                    "FullDPS",
                    "CombinedDPS",
                    "TotalDPS",
                    "AverageDamage",
                    "TotalDot",
                    "IgniteDPS",
                    "BleedDPS",
                    "TotalPoisonDPS",
                    "TotalEHP"
                ],
                "supportTypes": ["ALL", "NORMAL", "LINEAGE"],
            }),
            support_dps_cache: BTreeMap::new(),
            unique_rank_cache: BTreeMap::new(),
            shared_items: Vec::new(),
            compare_entries: Vec::new(),
            compare_active: 0,
            gear_opt_job: None,
            skill_opt_job: None,
            party_boxes: BTreeMap::new(),
            party_export_buffs: false,
            trade_weights: json!([]),
            last_trade_query: String::new(),
            started: t0,
            boot_ms,
        };
        engine.load_shared_items_from_disk();
        Ok(engine)
    }

    pub fn uptime_ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    pub fn method_names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = SUPPORTED_METHODS.iter().map(|s| (*s).to_string()).collect();
        names.sort();
        Ok(names)
    }

    pub fn hold_idle_work(&self) -> bool {
        false
    }

    pub fn idle_step(&self) -> bool {
        false
    }

    /// Raw Lua eval is intentionally unavailable in the zero-LuaJIT `pob2-core` backend.
    pub fn eval(&self, _code: &str) -> Result<Value> {
        Err(Error::Other("Lua eval is disabled in the zero-LuaJIT pob2-core backend".into()))
    }

    /// Invoke a PoB Redux bridge method with JSON params; returns its JSON result.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        match method {
            // -- Lifecycle ----------------------------------------------------
            "ping" => Ok(json!({ "ok": true, "backend": "pob2-core", "luajit": false })),
            "mem" => Ok(json!({ "mb": 0, "kb": 0, "backend": "pob2-core" })),
            "gc" => Ok(json!({ "mb": 0 })),
            "idle_step" => Ok(Value::Bool(false)),
            "take_clipboard" => Ok(json!({ "text": Value::Null })),
            "set_paste" => Ok(json!({ "ok": true })),
            "version" => Ok(self.m_version()),
            "refresh" => {
                self.invalidate_calc();
                self.ensure_summary()?;
                Ok(json!({ "rev": self.rev }))
            }

            // -- Build I/O ----------------------------------------------------
            "new_build" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("Unnamed build");
                let xml = default_build_xml(&self.pack.header().latest_tree_version);
                self.load_raw_build(&xml, Some(SourceFormat::Xml), Some(name), None, false)
            }
            "load_build_xml" => {
                let xml = req_str(params, "xml")?;
                let name = params.get("name").and_then(Value::as_str);
                let path = params.get("path").and_then(Value::as_str);
                let unsaved = params.get("unsaved").and_then(Value::as_bool).unwrap_or(false);
                self.load_raw_build(xml, Some(SourceFormat::Xml), name, path, unsaved)
            }
            "load_build_code" => {
                let code = req_str(params, "code")?;
                let name = params.get("name").and_then(Value::as_str);
                self.load_raw_build(code, Some(SourceFormat::Code), name, None, true)
            }
            "load_build_file" => {
                let path = req_str(params, "path")?;
                let raw = std::fs::read_to_string(path)?;
                let stem = Path::new(path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string);
                self.load_raw_build(&raw, None, stem.as_deref(), Some(path), false)
            }
            "import_character" => {
                let data = req_str(params, "data")?;
                let name = params.get("name").and_then(Value::as_str);
                let char_name = name
                    .map(str::to_string)
                    .or_else(|| {
                        serde_json::from_str::<Value>(data)
                            .ok()
                            .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
                    });
                let realm = params.get("realm").and_then(Value::as_str).map(str::to_string);
                let res = self.load_raw_build(data, Some(SourceFormat::GggJson), name, None, true)?;
                self.linked_character_name = char_name;
                self.linked_character_realm = realm.or_else(|| Some("pc".into()));
                Ok(res)
            }
            "import_character_into" => {
                let data = req_str(params, "data")?;
                let char_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        serde_json::from_str::<Value>(data)
                            .ok()
                            .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
                    });
                let realm = params.get("realm").and_then(Value::as_str).map(str::to_string);
                // Preserve open build name, local file path, linked character metadata,
                // and delegate Config/FullDPS/minion-count preservation to `pob2_model::merge_character_sync`
                // (single source of truth shared with `pob2 import-ggg`).
                let prev_name = self.build_name.clone();
                let prev_file = self.build_file.clone();
                let prev_char = self.linked_character_name.clone();
                let prev_realm = self.linked_character_realm.clone();
                let prev_doc = self.doc.clone();
                let keep_name = if prev_name.is_empty() || prev_name == "Unnamed build" {
                    char_name.clone()
                } else {
                    Some(prev_name)
                };
                let res = self.load_raw_build(
                    data,
                    Some(SourceFormat::GggJson),
                    keep_name.as_deref(),
                    prev_file.as_deref(),
                    true,
                )?;
                let final_char = char_name.or(prev_char);
                let final_realm = realm.or(prev_realm).or_else(|| Some("pc".into()));
                self.linked_character_name = final_char.clone();
                self.linked_character_realm = final_realm.clone();
                let mut changed = pob2_model::merge_character_sync(&prev_doc, &mut self.doc);
                if let Some(ref cn) = final_char {
                    self.doc.set_import_link(Some(cn), final_realm.as_deref());
                    changed = true;
                }
                if changed {
                    self.sync_doc_to_core()?;
                }
                // Return fresh build info with characterLinked = true
                let _ = res;
                self.m_get_build()
            }
            "link_character" => {
                let name = req_str(params, "name")?.trim().to_string();
                let realm = params
                    .get("realm")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| "pc".into());
                if !name.is_empty() {
                    self.doc.set_import_link(Some(&name), Some(&realm));
                    self.sync_doc_to_core()?;
                    self.linked_character_name = Some(name);
                    self.linked_character_realm = Some(realm);
                }
                self.m_get_build()
            }
            "file_mtime" => {
                let path = req_str(params, "path")?;
                Ok(json!({ "mtime": file_mtime_secs(path) }))
            }
            "linked_character" => Ok(self.m_linked_character(params)),
            "community_facets" => Ok(self.m_community_facets()),
            "import_game_build" => self.m_import_game_build(params),
            "import_game_builds" => self.m_import_game_builds(params),
            "planner_variants" => Ok(self.m_planner_variants()),
            "export_game_build" => self.m_export_game_build(params),
            "merge_build" => {
                let code = req_str(params, "code")?;
                self.load_raw_build(code, Some(SourceFormat::Code), None, None, true)
            }
            "code_game" => {
                let code = req_str(params, "code")?;
                let game = match pob2_model::code::decode(code) {
                    Ok(xml) if xml.contains("<PathOfBuilding2") => Value::String("poe2".into()),
                    Ok(xml) if xml.contains("<PathOfBuilding") => Value::String("poe1".into()),
                    _ => Value::Null,
                };
                Ok(json!({ "game": game }))
            }
            "save_build_xml" => {
                let xml = self.export_current_xml()?;
                let mtime = self.build_file.as_deref().and_then(file_mtime_secs);
                Ok(json!({ "xml": xml, "fileModified": mtime, "unsaved": self.unsaved }))
            }
            "save_build_code" => {
                let code = self.export_current_code()?;
                Ok(json!({ "code": code }))
            }
            "save_build_file" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| self.build_file.clone())
                    .ok_or_else(|| Error::Other("save_build_file requires a path".into()))?;
                let xml = self.export_current_xml()?;
                if let Some(parent) = Path::new(&path).parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::write(&path, &xml)?;
                self.build_file = Some(path.clone());
                self.unsaved = false;
                let mtime = file_mtime_secs(&path);
                Ok(json!({
                    "ok": true,
                    "path": path,
                    "unsaved": false,
                    "generation": self.generation,
                    "rev": self.rev,
                    "snapshot": { "xml": xml, "fileModified": mtime, "unsaved": false },
                }))
            }
            "set_build_name" => {
                self.build_name = req_str(params, "name")?.to_string();
                self.unsaved = true;
                self.m_get_build()
            }
            "get_build" => self.m_get_build(),
            "build_summary" => self.m_build_summary(),
            "build_warnings" => self.m_build_warnings(),
            "sanity_check" => self.m_sanity_check(),
            "ignore_finding" => {
                if let Some(id) = params.get("id").and_then(Value::as_str) {
                    self.ignored_findings.insert(id.to_string());
                    self.findings_rev += 1;
                }
                self.m_sanity_check()
            }
            "restore_finding" => {
                if let Some(id) = params.get("id").and_then(Value::as_str) {
                    self.ignored_findings.remove(id);
                    self.findings_rev += 1;
                }
                self.m_sanity_check()
            }

            // -- Stats, Overview, Sidebar & Breakdowns ------------------------
            "get_stats" => self.m_get_stats(params),
            "get_overview_stats" => self.m_get_overview_stats(params),
            "set_overview_stats" => Ok(self.m_set_overview_stats(params)),
            "overview_stat_catalog" => self.m_overview_stat_catalog(),
            "list_stat_keys" => self.m_list_stat_keys(),
            "get_sidebar" => self.m_get_sidebar(),
            "stat_breakdown" => self.m_stat_breakdown(params),
            "sidebar_breakdown" => self.m_sidebar_breakdown(params),
            "calc_mode" => {
                if let Some(m) = params.get("mode").and_then(Value::as_str) {
                    if self.calc_mode != m {
                        self.calc_mode = m.to_string();
                        self.invalidate_calc();
                    }
                }
                Ok(json!({ "mode": self.calc_mode, "modes": ["EFFECTIVE", "COMBAT", "BUFFED", "UNBUFFED"] }))
            }
            "calc_skill" => self.m_calc_skill(params),
            "calc_sections" => self.m_calc_sections(params),
            "calc_report" => self.m_calc_report(params),
            "calc_effects" => self.m_calc_effects(params),
            "calc_cell_breakdown" => self.m_calc_cell_breakdown(params),
            "config_visibility" => self.m_config_visibility(),

            // -- Character & Passive Tree -------------------------------------
            "set_level" => {
                let lvl = params.get("level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 100) as u32;
                self.push_undo()?;
                self.doc.character.level = lvl;
                self.sync_doc_to_core()?;
                self.m_get_build()
            }
            "set_level_auto" => {
                self.doc.character.level_auto = params.get("auto").and_then(Value::as_bool).unwrap_or(false);
                self.sync_doc_to_core()?;
                self.m_get_build()
            }
            "list_classes" => Ok(self.m_list_classes()),
            "select_class" => self.m_select_class(params),
            "get_tree_state" => self.m_get_tree_state(),
            "spec_alloc" => Ok(self.m_spec_alloc(params)),
            "list_specs" | "convert_tree" => Ok(self.m_list_specs()),
            "select_spec" => self.m_select_spec(params),
            "create_spec" => self.m_create_spec(params),
            "copy_spec" => self.m_copy_spec(params),
            "rename_spec" => self.m_rename_spec(params),
            "delete_spec" => self.m_delete_spec(params),
            "jewel_radii" => Ok(self.m_jewel_radii()),
            "socket_nodes" => Ok(self.m_socket_nodes(params)),
            "node_info" => self.m_node_info(params),
            "node_hover" => self.m_node_hover(params),
            "node_path" => self.m_node_path(params),
            "node_compare" => self.m_node_compare(params),
            "search_tree" => self.m_search_tree(params),
            "alloc_node" => self.m_alloc_node(params),
            "alloc_cost" => self.m_alloc_cost(params),
            "dealloc_node" => self.m_dealloc_node(params),
            "tree_click" => self.m_tree_click(params),
            "alloc_trace" => self.m_alloc_trace(params),
            "switch_attribute" | "set_attribute_choice" => self.m_switch_attribute(params),
            "tree_undo" => self.m_tree_undo(),
            "tree_redo" => self.m_tree_redo(),
            "reset_tree" => self.m_reset_tree(),
            "export_tree_url" => Ok(json!({ "url": "" })),
            "import_tree_url" => self.m_get_tree_state(),

            // -- Node Power & Sweeps (Zero-LuaJIT, Multi-Threaded!) -----------
            "power_stats" => Ok(self.m_power_stats()),
            "power_stat_values" => self.m_power_stat_values(params),
            "tree_power" => self.m_tree_power(params),
            "tree_power_start" => {
                let res = self.m_tree_power(params)?;
                self.last_power = Some(res);
                Ok(json!({ "done": true, "progress": 100 }))
            }
            "tree_power_step" => Ok(json!({ "done": true, "progress": 100 })),
            "tree_power_result" => Ok(self.last_power.clone().unwrap_or_else(|| {
                json!({
                    "stat": Value::Null,
                    "label": "Offence / Defence",
                    "nodes": {},
                    "max": { "singleStat": 0, "offence": 0, "defence": 0, "offencePerPoint": 0, "defencePerPoint": 0 },
                    "report": [],
                    "ms": 0.0,
                    "rev": self.rev,
                })
            })),

            // -- Skills & Gems ------------------------------------------------
            "get_skills" => self.m_get_skills(),
            "set_main_skill" => self.m_set_main_skill(params),
            "set_main_skill_options" => self.m_set_main_skill_options(params),
            "set_socket_group" => self.m_set_socket_group(params),
            "set_gem" => self.m_set_gem(params),
            "add_socket_group" => self.m_add_socket_group(params),
            "remove_socket_group" => self.m_remove_socket_group(params),
            "add_gem" => self.m_add_gem(params),
            "remove_gem" => self.m_remove_gem(params),
            "gem_search" => self.m_gem_search(params),
            "gem_names" | "list_gems" => Ok(self.m_gem_names()),
            "list_valid_supports" => {
                let mut p = params.as_object().cloned().unwrap_or_default();
                p.insert("onlySupports".into(), json!(true));
                p.entry("limit".to_string()).or_insert_with(|| json!(200));
                self.m_gem_search(&Value::Object(p))
            }
            "get_skills_options" => Ok(self.skills_options.clone()),
            "set_skills_options" => {
                if let (Some(dst), Some(src)) = (self.skills_options.as_object_mut(), params.as_object()) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                Ok(self.skills_options.clone())
            }
            "gem_tooltip" => self.m_gem_tooltip(params),
            "gem_toggle_dps" => self.m_gem_toggle_dps(params),
            "gem_dps_candidates" => self.m_gem_dps_candidates(params),
            "copy_socket_group" => self.m_copy_socket_group(params),
            "paste_socket_group" => self.m_paste_socket_group(params),
            "move_socket_group" => self.m_move_socket_group(params),
            "move_gem" => self.m_move_gem(params),
            "select_skill_set" => self.m_select_skill_set(params),
            "create_skill_set" => self.m_create_skill_set(params),
            "copy_skill_set" => self.m_copy_skill_set(params),
            "rename_skill_set" => self.m_rename_skill_set(params),
            "delete_skill_set" => self.m_delete_skill_set(params),
            "set_imbued_support" | "optimise_sockets" => self.m_get_skills(),

            // -- Items & Slots ------------------------------------------------
            "list_slots" => Ok(self.m_list_slots()),
            "get_items" => Ok(self.m_get_items()),
            "list_item_sets" => Ok(self.m_list_item_sets()),
            "select_item_set" => self.m_select_item_set(params),
            "create_item_set" => self.m_create_item_set(params),
            "copy_item_set" => self.m_copy_item_set(params),
            "rename_item_set" => self.m_rename_item_set(params),
            "delete_item_set" => self.m_delete_item_set(params),
            "set_weapon_set" => {
                let set = params.get("set").and_then(Value::as_u64).unwrap_or(1);
                let second = set == 2;
                self.push_undo()?;
                self.doc.selection.use_second_weapon_set = second;
                if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
                    iset.use_second_weapon_set = second;
                }
                self.sync_doc_to_core()?;
                Ok(self.m_list_slots())
            }
            "item_raw" => self.m_item_raw(params),
            "item_detail" => self.m_item_detail(params),
            "preview_item" => self.m_preview_item(params),
            "item_tooltip" => self.m_item_tooltip(params),
            "item_prepare_preview" => self.m_item_prepare_preview(params),
            "item_preview" => self.m_item_preview(params),
            "item_edit" => self.m_item_edit(params),
            "equip_item" => self.m_equip_item(params),
            "unequip_item" => self.m_unequip_item(params),
            "equip_item_raw" => self.m_equip_item_raw(params),
            "delete_item" => self.m_delete_item(params),
            "set_slot_active" => self.m_set_slot_active(params),
            "stat_differences" => {
                if let Some(show) = params.get("show").and_then(Value::as_bool) {
                    self.show_stat_diffs = show;
                }
                Ok(json!({ "show": self.show_stat_diffs }))
            }
            // -- Standalone pack tree & keywords (zero POB_REDUX_POB_ROOT) ----
            "tree_json" => self.m_tree_json(params),
            "tree_keywords" => Ok(self.m_tree_keywords()),

            // -- Item DB, Parallel Unique Stat Ranking, Crafting & Shared -----
            "item_db_list" | "item_db_rank" => Ok(self.m_item_db_list_full(params)),
            "item_db_raw" => self.m_item_db_raw(params),
            "item_db_equip" => self.m_item_db_equip(params),
            "craft_bases" => Ok(self.m_craft_bases(params)),
            "item_regex_pool" => Ok(self.m_item_regex_pool(params)),
            "craft_item" => self.m_craft_item(params),
            "item_runes" => Ok(self.m_item_runes(params)),
            "set_item_rune" => self.m_set_item_rune(params),
            "set_item_props" => self.m_set_item_props(params),
            "item_anoints" => Ok(self.m_item_anoints(params)),
            "set_item_anoint" => self.m_set_item_anoint(params),
            "item_variants" => Ok(self.m_item_variants(params)),
            "set_item_variant" => self.m_set_item_variant(params),
            "item_affixes" => Ok(self.m_item_affixes(params)),
            "item_affix_rolls" => Ok(self.m_item_affix_rolls(params)),
            "item_corruptions" => Ok(self.m_item_corruptions(params)),
            "corrupt_item" => self.m_corrupt_item(params),
            "item_enchants" | "set_item_enchant" => Ok(self.m_item_enchants(params)),
            "item_shape" | "set_item_shape" => Ok(self.m_item_shape(params)),
            "item_crucible" | "set_item_crucible" => Ok(json!({ "available": false, "nodes": [], "selected": [], "count": 0 })),
            "catalyst_info" => Ok(self.m_catalyst_info(params)),
            "item_customization" => Ok(self.m_item_customization(params)),
            "item_customize" => self.m_item_customize(params),
            "item_modifier_options" => Ok(self.m_item_modifier_options(params)),
            "get_shared_items" => Ok(self.m_get_shared_items()),
            "add_shared_item" => self.m_add_shared_item(params),
            "remove_shared_item" => Ok(self.m_remove_shared_item(params)),
            "equip_shared_item" => self.m_equip_shared_item(params),
            "get_squire" | "set_squire_item" => Ok(json!({ "present": false, "group": Value::Null, "level": Value::Null, "grantedBy": Value::Null, "slots": [] })),
            "get_mercenary"
            | "add_mercenary"
            | "set_mercenary"
            | "set_mercenary_item"
            | "add_mercenary_skill"
            | "add_mercenary_support"
            | "remove_mercenary_support"
            | "remove_mercenary_skill"
            | "set_mercenary_group" => Ok(Self::m_mercenary_stub()),

            // -- Phase 10 PoE2-Native Methods (pob2-core direct pass-through) --
            "pob2_realism" => self.m_pob2_realism(params),
            "pob2_combo" => self.m_pob2_combo(params),
            "pob2_optimize" => self.m_pob2_optimize(params),
            "pob2_apply_edits" => self.m_pob2_apply_edits(params),
            "pob2_encyclopedia" => self.m_pob2_encyclopedia(params),

            // -- Config, Notes, Loadouts, Custom Mods -------------------------
            "list_config_options" => self.m_list_config_options(),
            "get_config" => Ok(self.m_get_config()),
            "set_config" => self.m_set_config(params),
            "select_config_set" => self.m_select_config_set(params),
            "create_config_set" => self.m_create_config_set(params),
            "copy_config_set" => self.m_copy_config_set(params),
            "rename_config_set" => self.m_rename_config_set(params),
            "delete_config_set" => self.m_delete_config_set(params),
            "get_notes" => Ok(json!({ "text": self.notes })),
            "set_notes" => {
                let text = params.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                self.notes = text.clone();
                set_notes_on_doc(&mut self.doc, &text);
                self.sync_doc_to_core()?;
                Ok(json!({ "ok": true }))
            }
            "get_custom_mods" => Ok(self.m_get_custom_mods()),
            "set_custom_mod_block" => self.m_set_custom_mod_block(params),
            "add_custom_mod_block" => self.m_add_custom_mod_block(params),
            "delete_custom_mod_block" => self.m_delete_custom_mod_block(params),
            "custom_mod_browser" => Ok(self.m_custom_mod_browser()),
            "get_loadouts" => Ok(self.m_get_loadouts()),
            "select_loadout" => self.m_select_loadout(params),
            "new_loadout" => self.m_new_loadout(params),
            "copy_loadout" => self.m_copy_loadout(params),
            "rename_loadout" => Ok(self.m_rename_loadout(params)),
            "delete_loadout" => self.m_delete_loadout(params),
            "get_app_options" => Ok(json!({ "options": self.app_options })),
            "set_app_options" => {
                let src = params
                    .get("options")
                    .and_then(Value::as_object)
                    .or_else(|| params.as_object());
                if let (Some(dst), Some(src)) = (self.app_options.as_object_mut(), src) {
                    for (k, v) in src {
                        if k != "options" {
                            dst.insert(k.clone(), v.clone());
                        }
                    }
                }
                Ok(json!({ "options": self.app_options }))
            }

            // -- Party, Compare, Gear Optimizer, Trade & PoE2-Honest Handlers -
            "get_party" | "party_rebuild" => Ok(self.m_get_party()),
            "set_party_text" => Ok(self.m_set_party_text(params)),
            "party_import" => self.m_party_import(params),
            "party_clear" | "party_disable" => {
                self.party_boxes.clear();
                Ok(self.m_get_party())
            }
            "party_set_export" => {
                self.party_export_buffs = params.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                Ok(self.m_get_party())
            }
            "compare_list" => Ok(self.m_compare_list()),
            "compare_add" => self.m_compare_add(params),
            "compare_select" => Ok(self.m_compare_select(params)),
            "compare_remove" => Ok(self.m_compare_remove(params)),
            "compare_clear" => Ok(self.m_compare_clear()),
            "compare_summary" => self.m_compare_summary(params),
            "compare_loadouts" => Ok(self.m_compare_loadouts()),
            "compare_set_loadout" => Ok(self.m_compare_set_loadout(params)),
            "compare_items" => Ok(self.m_compare_items(params)),
            "compare_item_text" => Ok(self.m_compare_item_text(params)),
            "compare_copy_item" => self.m_compare_copy_item(params),
            "compare_skills" => Ok(self.m_compare_skills(params)),
            "compare_config" => Ok(self.m_compare_config(params)),
            "compare_tree" => Ok(self.m_compare_tree()),
            "compare_copy_tree" => self.m_compare_copy_tree(),
            "gear_opt_start" => self.m_gear_opt_start(params),
            "gear_opt_step" => Ok(self.m_gear_opt_step()),
            "gear_opt_cancel" => Ok(self.m_gear_opt_cancel()),
            "gear_opt_result" => Ok(self.m_gear_opt_result()),
            "skill_opt_start" => self.m_skill_opt_start(params),
            "skill_opt_step" => Ok(self.m_skill_opt_step()),
            "skill_opt_cancel" => Ok(self.m_skill_opt_cancel()),
            "skill_opt_result" => Ok(self.m_skill_opt_result()),
            "optimise_skills" => self.m_optimise_skills(params),
            "apply_skill_swaps" => self.m_apply_skill_swaps(params),
            "minion_library" => Ok(self.m_minion_library(params)),
            "set_minion_library" => self.m_set_minion_library(params),
            "buy_similar_info" => Ok(self.m_buy_similar_info(params)),
            "buy_similar_url" => Ok(self.m_buy_similar_url(params)),
            "weighted_trade_link" => Ok(self.m_weighted_trade_link(params)),
            "trade_rows" => Ok(self.m_trade_rows()),
            "trade_mods" => Ok(self.m_trade_mods(params)),
            "trade_rates" => Ok(json!({ "rates": { "divine": 1.0, "exalted": 100.0, "chaos": 10.0 }, "notice": Value::Null })),
            "trade_options" => Ok(json!({
                "currencies": [{"id": "divine", "name": "Divine Orb"}, {"id": "exalted", "name": "Exalted Orb"}, {"id": "chaos", "name": "Chaos Orb"}],
                "realms": ["poe2"],
                "jewelTypes": ["Any", "Ruby", "Emerald", "Sapphire", "Time-Lost"],
                "sorts": ["StatValue", "StatValuePrice", "Price", "Weight"],
                "runeBehaviours": ["Keep", "Replace"],
                "anointBehaviours": ["Keep", "Replace"],
                "eldritch": Value::Null,
                "enchantModes": Value::Null,
                "links": false,
                "scourge": false,
                "talisman": false,
            })),
            "trade_weights_get" => Ok(json!({ "weights": self.trade_weights })),
            "trade_weights_set" => {
                if let Some(w) = params.get("weights") {
                    self.trade_weights = w.clone();
                }
                Ok(json!({ "weights": self.trade_weights }))
            }
            "trade_status_options" => Ok(json!({ "options": [
                { "id": "securable", "label": "Instant Buyout (Trade2)" },
                { "id": "online", "label": "In Person / Online" }
            ] })),
            "trade_leagues" => Ok(json!({ "leagues": [
                { "id": "Conquerors of Wraeclast", "text": "Conquerors of Wraeclast", "realm": "poe2" },
                { "id": "HC Conquerors of Wraeclast", "text": "HC Conquerors of Wraeclast", "realm": "poe2" },
                { "id": "SSF Conquerors of Wraeclast", "text": "SSF Conquerors of Wraeclast", "realm": "poe2" },
                { "id": "Standard", "text": "Standard", "realm": "poe2" },
                { "id": "Hardcore", "text": "Hardcore", "realm": "poe2" }
            ] })),
            "trade_search_start" => Ok(self.m_trade_search_start(params)),
            "trade_search_step" => Ok(json!({ "done": true })),
            "trade_search_result" => Ok(json!({ "query": self.last_trade_query })),
            "trade_results_start" | "trade_results_reply" => Ok(json!({ "done": true, "results": [], "unpriced": false })),
            "trade_results" => Ok(json!({ "results": [], "unpriced": false })),
            "trade_result_query" => Ok(json!({ "query": self.last_trade_query })),
            "get_allies" => self.m_get_allies(),
            "trade_slot_impacts" => self.m_trade_slot_impacts(),
            "trade_slot_affixes" => self.m_trade_slot_affixes(params),
            "checkpoint" => self.m_checkpoint(params),
            "rollback" => self.m_rollback(params),
            "list_checkpoints" => Ok(json!({
                "checkpoints": self.checkpoints.iter().map(|(l, _)| l.clone()).collect::<Vec<_>>()
            })),
            // PoE1-only tree mechanics (clean PoE2 responses, never crash)
            "select_mastery" => self.m_get_tree_state(),
            "timeless_info" => Ok(json!({
                "available": false, "jewelType": 0, "jewels": [], "sockets": [], "nodes": [], "radius": [], "radiusSize": 0, "devotion": []
            })),
            "timeless_search_start" | "timeless_search_step" => Ok(json!({ "done": true, "progress": 1.0, "checked": 0, "found": 0, "total": 0 })),
            "timeless_search_result" => Ok(json!({ "results": [], "found": 0, "checked": 0, "total": 0, "jewelType": 0, "jewelName": "", "socket": 0, "desired": [] })),
            "timeless_trade_url" => Ok(json!({ "url": "", "seeds": 0, "jewelType": 0 })),
            "timeless_setup" => Ok(json!({
                "jewelType": Value::Null,
                "conqueror": Value::Null,
                "socket": Value::Null,
                "socketFilter": false,
                "socketFilterDistance": 0,
                "socketAllocate": false,
                "wanted": []
            })),
            "timeless_setup_save" => Ok(json!({ "changed": false })),
            "timeless_add_seed" => Ok(json!({ "itemId": 0, "name": "", "added": false, "socketed": false, "allocated": false })),
            "node_tattoos" | "set_node_tattoo" => Ok(json!({
                "available": false, "options": [], "applied": Value::Null, "nodeName": "", "count": 0, "limit": 0
            })),
            "suggest_unique_jewels" => Ok(self.m_suggest_unique_jewels(params)),
            "suggest_cluster_jewels" => Ok(json!({
                "summary": "Cluster jewels are PoE1-only (PoE2 uses Time-Lost & standard jewels)",
                "suggestions": [], "sockets": [], "evaluations": 0, "ms": 0.0,
            })),
            "apply_cluster_jewel" => Ok(json!({ "ok": false, "itemId": 0, "slot": "" })),

            other => Err(Error::Other(format!(
                "method '{other}' is not yet wired in the pob2-core zero-LuaJIT backend"
            ))),
        }
    }

    // -------------------------------------------------------------------------
    // Core sync & caching helpers
    // -------------------------------------------------------------------------

    fn invalidate_calc(&mut self) {
        self.rev += 1;
        self.last_summary = None;
        self.last_power = None;
        self.support_dps_cache.clear();
        self.unique_rank_cache.clear();
    }

    pub(crate) fn push_undo(&mut self) -> Result<()> {
        let xml = pob2_model::export_xml(&self.doc);
        self.undo_stack.push(xml);
        if self.undo_stack.len() > 64 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        Ok(())
    }

    pub(crate) fn sync_doc_to_core(&mut self) -> Result<()> {
        let xml = pob2_model::export_xml(&self.doc);
        let loaded = self
            .core
            .call("load", json!({ "xml": xml }))
            .map_err(|e| Error::Other(format!("core reload failed: {e:?}")))?;
        self.build_id = loaded["build_id"].as_str().unwrap_or("b1").to_string();
        self.unsaved = true;
        self.invalidate_calc();
        Ok(())
    }

    fn load_raw_build(
        &mut self,
        raw: &str,
        forced: Option<SourceFormat>,
        name: Option<&str>,
        path: Option<&str>,
        unsaved: bool,
    ) -> Result<Value> {
        let opts = ImportOptions { format: forced, ignore_weapon_swap: false };
        let doc = pob2_model::import(raw, Some(&self.pack), &opts)
            .map_err(|e| Error::Other(format!("import failed: {e}")))?;
        let param = match doc.source {
            SourceFormat::GggJson => json!({ "json": raw }),
            SourceFormat::GggBuild => json!({ "build": raw }),
            SourceFormat::Code => json!({ "code": raw }),
            SourceFormat::Xml => json!({ "xml": raw }),
        };
        let loaded = self
            .core
            .call("load", param)
            .map_err(|e| Error::Other(format!("core load failed: {e:?}")))?;
        self.build_id = loaded["build_id"].as_str().unwrap_or("b1").to_string();
        self.build_name = name
            .map(str::to_string)
            .or_else(|| doc.character.name.clone())
            .unwrap_or_else(|| "Unnamed build".into());
        self.build_file = path.map(str::to_string);
        self.notes = extract_notes_from_doc(&doc);
        let initial_spec = doc.passives.clone();
        let initial_loadout = LoadoutEntry {
            name: "Default".into(),
            spec_idx: 0,
            skill_set_id: doc.selection.active_skill_set,
            item_set_id: doc.selection.active_item_set,
            config_set_id: doc.selection.active_config_set,
        };
        self.specs = vec![initial_spec];
        self.active_spec = 0;
        self.loadouts = vec![initial_loadout];
        self.active_loadout = "Default".into();
        self.doc = doc;
        // Restore linked character metadata from canonical `pob2_model::BuildDoc::import_link()`.
        let (imp_name, imp_realm) = self.doc.import_link();
        if forced == Some(SourceFormat::Xml) || (forced.is_none() && raw.trim_start().starts_with('<')) {
            self.linked_character_name = imp_name;
            self.linked_character_realm = imp_realm.or_else(|| self.linked_character_name.as_ref().map(|_| "pc".into()));
        } else if forced != Some(SourceFormat::GggJson) {
            self.linked_character_name = None;
            self.linked_character_realm = None;
        }
        self.generation += 1;
        self.unsaved = unsaved;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.invalidate_calc();
        self.m_get_build()
    }

    fn export_current_xml(&self) -> Result<String> {
        let res = self
            .core
            .call("export", json!({ "build": self.build_id, "format": "xml" }))
            .map_err(|e| Error::Other(format!("export xml failed: {e:?}")))?;
        Ok(res["xml"].as_str().unwrap_or("").to_string())
    }

    fn export_current_code(&self) -> Result<String> {
        let res = self
            .core
            .call("export", json!({ "build": self.build_id, "format": "code" }))
            .map_err(|e| Error::Other(format!("export code failed: {e:?}")))?;
        Ok(res["code"].as_str().unwrap_or("").to_string())
    }

    pub(crate) fn ensure_summary(&mut self) -> Result<Value> {
        if let Some(s) = &self.last_summary {
            return Ok(s.clone());
        }
        let mut req = json!({ "build": self.build_id });
        if let Some(fd) = self.default_fulldps_param() {
            req["fulldps"] = fd;
        }
        let s = self
            .core
            .call("summary", req)
            .map_err(|e| Error::Other(format!("summary failed: {e:?}")))?;
        self.last_summary = Some(s.clone());
        Ok(s)
    }

    pub(crate) fn active_tree(&self) -> Option<&pob2_data::model::Tree> {
        self.pack
            .tree(&self.doc.tree_version)
            .or_else(|| self.pack.latest_tree())
    }

    fn class_and_asc_ids(&self) -> (u32, u32) {
        let Some(tree) = self.active_tree() else {
            return (self.doc.passives.class_id.unwrap_or(1), self.doc.passives.ascend_class_id.unwrap_or(0));
        };
        let cls = tree
            .classes
            .iter()
            .find(|c| self.pack.str(c.name) == self.doc.character.class);
        let class_id = cls
            .map(|c| c.integer_id)
            .or(self.doc.passives.class_id)
            .unwrap_or(1);
        let asc_id = match (&cls, &self.doc.character.ascendancy) {
            (Some(c), Some(asc_name)) => c
                .ascendancies
                .iter()
                .find(|a| self.pack.str(a.name) == asc_name || self.pack.str(a.id) == asc_name)
                .map(|a| a.index)
                .or(self.doc.passives.ascend_class_id)
                .unwrap_or(0),
            _ => 0,
        };
        (class_id, asc_id)
    }

    fn compute_point_counts(&self) -> PointCounts {
        let tree = self.active_tree();
        let mut main_used = 0usize;
        let mut asc_used = 0usize;
        let mut ws1_used = 0usize;
        let mut ws2_used = 0usize;
        let mut sockets_used = 0usize;

        for (&nid, alloc) in &self.doc.passives.nodes {
            let Some(node) = tree.and_then(|t| t.node(nid)) else {
                main_used += 1;
                continue;
            };
            if matches!(node.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                || node.has(node_flags::FREE_ALLOCATE)
            {
                continue;
            }
            if node.ascendancy.is_some() {
                asc_used += 1;
            } else {
                match alloc.weapon_set {
                    1 => ws1_used += 1,
                    2 => ws2_used += 1,
                    _ => main_used += 1,
                }
            }
            if node.kind == NodeKind::JewelSocket || node.has(node_flags::CONTAIN_JEWEL_SOCKET) {
                sockets_used += 1;
            }
        }
        let spent = main_used + ws1_used.max(ws2_used);
        let lvl_pts = self.doc.character.level.saturating_sub(1) as usize;
        PointCounts {
            used: main_used + ws1_used + ws2_used,
            spent,
            main_used,
            asc_used,
            ws1_used,
            ws2_used,
            sockets_used,
            lvl_pts,
            max_pts: lvl_pts + 24,
        }
    }
}

fn append_whatif_lines(res: &Value, lines: &mut Vec<Value>, changes: &mut usize) {
    if let Some(delta) = res.get("delta").and_then(Value::as_object) {
        let pct = res.get("pct").and_then(Value::as_object);
        for (k, dv) in delta {
            let d = dv.as_f64().unwrap_or(0.0);
            if d.abs() < 1e-6 {
                continue;
            }
            *changes += 1;
            let p_str = pct
                .and_then(|m| m.get(k))
                .and_then(Value::as_f64)
                .map(|p| format!(" ({p:+.1}%)"))
                .unwrap_or_default();
            let sign = if d > 0.0 { "+" } else { "" };
            let colour = if d > 0.0 { "^x33FF77" } else { "^xDD0022" };
            lines.push(json!({
                "size": 14,
                "text": format!("{colour}{sign}{d:.1} {k}{p_str}"),
                "center": false,
                "sep": false,
                "font": Value::Null,
            }));
        }
    }
    if let Some(sc) = res.get("scorecard").and_then(Value::as_object) {
        let mut dims = Vec::new();
        for (k, label) in [
            ("offence", "Off"),
            ("defence", "Def"),
            ("recovery", "Rec"),
            ("mobility", "Mob"),
            ("utility", "Util"),
        ] {
            if let Some(v) = sc.get(k).and_then(|o| o.get("pct").or_else(|| o.get("delta"))).and_then(Value::as_f64) {
                if v.abs() >= 0.05 {
                    dims.push(format!("{label} {v:+.1}%"));
                }
            }
        }
        if !dims.is_empty() {
            lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
            lines.push(json!({
                "size": 13,
                "text": format!("^x88CCFFScorecard: {}", dims.join(" · ")),
                "center": false,
                "sep": false,
                "font": Value::Null,
            }));
        }
    }
    if let Some(flags) = res.get("red_flags").and_then(Value::as_array) {
        for f in flags {
            let code = f["code"].as_str().unwrap_or("flag");
            let msg = f["message"].as_str().unwrap_or(code);
            lines.push(json!({
                "size": 13,
                "text": format!("^xFF4444[RED FLAG] {msg}"),
                "center": false,
                "sep": false,
                "font": Value::Null,
            }));
        }
    }
}

pub(crate) fn format_unique_text(u: &pob2_data::model::Unique, pack: &Pack) -> String {
    let mut rolled_lines: Vec<String> = Vec::with_capacity(u.lines.len());
    let mut imp_count = 0usize;
    for (idx, &l) in u.lines.iter().enumerate() {
        let mut line = pack.str(l).trim();
        let mut keep = true;
        while line.starts_with('{') {
            if let Some(end) = line.find('}') {
                let tag = &line[1..end];
                if let Some(vlist) = tag.strip_prefix("variant:") {
                    keep = vlist.split(',').any(|v| v.trim() == "1");
                }
                line = line[end + 1..].trim_start();
            } else {
                break;
            }
        }
        if !keep || line.is_empty() {
            continue;
        }
        if idx < u.implicits as usize {
            imp_count += 1;
        }
        rolled_lines.push(crate::poe2_features::interpolate_affix_line(line, 0.5));
    }
    let mut s = format!(
        "Rarity: UNIQUE\n{}\n{}\nImplicits: {imp_count}\n",
        pack.str(u.name),
        pack.str(u.base),
    );
    for line in rolled_lines {
        s.push_str(&line);
        s.push('\n');
    }
    s
}

pub(crate) fn detect_poe2_slot_for_type(ty: &str) -> &'static str {
    match ty.to_ascii_lowercase().as_str() {
        "helmet" => "Helmet",
        "body armour" => "Body Armour",
        "gloves" => "Gloves",
        "boots" => "Boots",
        "amulet" => "Amulet",
        "ring" => "Ring 1",
        "belt" => "Belt",
        "shield" | "focus" | "buckler" | "quiver" => "Weapon 2",
        "jewel" => "Jewel 1",
        "flask" => "Flask 1",
        "charm" => "Charm 1",
        _ => "Weapon 1",
    }
}

fn detect_poe2_slot(raw: &str, pack: &Pack) -> Option<String> {
    let mut item_class = None;
    for l in raw.lines() {
        if let Some(c) = l.trim().strip_prefix("Item Class:") {
            item_class = Some(c.trim().to_ascii_lowercase());
            break;
        }
    }
    if let Some(cls) = item_class {
        let s = match cls.as_str() {
            c if c.contains("helmet") => Some("Helmet"),
            c if c.contains("body armour") => Some("Body Armour"),
            c if c.contains("glove") => Some("Gloves"),
            c if c.contains("boot") => Some("Boots"),
            c if c.contains("amulet") => Some("Amulet"),
            c if c.contains("ring") => Some("Ring 1"),
            c if c.contains("belt") => Some("Belt"),
            c if c.contains("shield") || c.contains("focus") || c.contains("buckler") || c.contains("quiver") => Some("Weapon 2"),
            c if c.contains("life flask") => Some("Flask 1"),
            c if c.contains("mana flask") => Some("Flask 2"),
            c if c.contains("charm") => Some("Charm 1"),
            c if c.contains("bow") || c.contains("crossbow") || c.contains("staff") || c.contains("wand") || c.contains("sceptre")
                || c.contains("mace") || c.contains("sword") || c.contains("axe") || c.contains("spear") || c.contains("flail")
                || c.contains("dagger") || c.contains("claw") || c.contains("talisman") => Some("Weapon 1"),
            _ => None,
        };
        if let Some(slot) = s {
            return Some(slot.to_string());
        }
    }
    let parsed = pob2_model::itemtext::parse(0, raw);
    let ty = pack.base(&parsed.base_name).map(|b| pack.str(b.item_type).to_ascii_lowercase())?;
    let slot = match ty.as_str() {
        "helmet" => "Helmet",
        "body armour" => "Body Armour",
        "gloves" => "Gloves",
        "boots" => "Boots",
        "amulet" => "Amulet",
        "ring" => "Ring 1",
        "belt" => "Belt",
        "shield" | "focus" | "quiver" => "Weapon 2",
        "flask" => if parsed.base_name.to_ascii_lowercase().contains("mana") { "Flask 2" } else { "Flask 1" },
        "charm" => "Charm 1",
        _ => "Weapon 1",
    };
    Some(slot.to_string())
}

struct PointCounts {
    used: usize,
    spent: usize,
    main_used: usize,
    asc_used: usize,
    ws1_used: usize,
    ws2_used: usize,
    sockets_used: usize,
    lvl_pts: usize,
    max_pts: usize,
}

fn extract_notes_from_doc(doc: &BuildDoc) -> String {
    doc.passthrough
        .children_of("")
        .find(|e| e.name == "Notes")
        .map(|e| e.text())
        .unwrap_or_default()
}

fn set_notes_on_doc(doc: &mut BuildDoc, text: &str) {
    doc.passthrough
        .elements
        .retain(|(parent, elem)| !(parent.is_empty() && elem.name == "Notes"));
    if !text.is_empty() {
        let mut elem = pob2_model::XmlElement::new("Notes");
        elem.children.push(pob2_model::XmlNode::Text(text.to_string()));
        doc.passthrough.elements.push((String::new(), elem));
    }
}

pub(crate) fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Other(format!("missing string param '{key}'")))
}

const SUPPORTED_METHODS: &[&str] = &[
    "ping", "mem", "gc", "idle_step", "take_clipboard", "set_paste", "version", "refresh",
    "tree_json", "tree_keywords",
    "new_build", "load_build_xml", "load_build_code", "load_build_file", "import_character",
    "import_character_into", "link_character", "file_mtime", "linked_character", "community_facets", "import_game_build", "import_game_builds", "planner_variants", "export_game_build", "merge_build",
    "code_game", "save_build_xml", "save_build_code", "save_build_file", "set_build_name",
    "get_build", "build_summary", "build_warnings", "sanity_check", "ignore_finding", "restore_finding",
    "get_stats", "get_overview_stats", "set_overview_stats", "overview_stat_catalog", "list_stat_keys", "get_sidebar", "stat_breakdown", "sidebar_breakdown",
    "calc_mode", "calc_skill", "calc_sections", "calc_report", "calc_effects", "calc_cell_breakdown", "config_visibility",
    "set_level", "set_level_auto", "list_classes", "select_class", "get_tree_state", "spec_alloc",
    "list_specs", "select_spec", "rename_spec", "create_spec", "copy_spec", "delete_spec", "convert_tree",
    "jewel_radii", "socket_nodes", "node_info", "node_hover", "node_path", "node_compare", "search_tree",
    "alloc_node", "alloc_cost", "dealloc_node", "tree_click", "alloc_trace", "switch_attribute", "set_attribute_choice",
    "select_mastery", "tree_undo", "tree_redo", "reset_tree", "export_tree_url", "import_tree_url",
    "power_stats", "power_stat_values", "tree_power", "tree_power_start", "tree_power_step", "tree_power_result",
    "get_skills", "set_main_skill", "set_main_skill_options", "set_socket_group", "set_gem",
    "add_socket_group", "remove_socket_group", "move_socket_group", "add_gem", "remove_gem", "move_gem",
    "gem_search", "gem_names", "list_gems", "list_valid_supports", "get_skills_options", "set_skills_options",
    "gem_tooltip", "gem_toggle_dps", "gem_dps_candidates", "copy_socket_group", "paste_socket_group",
    "optimise_sockets", "set_imbued_support",
    "select_skill_set", "create_skill_set", "copy_skill_set", "rename_skill_set", "delete_skill_set",
    "list_slots", "get_items", "list_item_sets", "select_item_set", "create_item_set", "copy_item_set",
    "rename_item_set", "delete_item_set", "set_weapon_set", "item_raw", "item_detail", "preview_item", "item_tooltip",
    "item_prepare_preview", "item_preview", "item_edit", "equip_item", "unequip_item", "equip_item_raw",
    "delete_item", "set_slot_active", "stat_differences", "item_db_list", "item_db_rank", "item_db_raw",
    "item_db_equip", "craft_bases", "item_regex_pool", "craft_item", "item_runes", "set_item_rune", "set_item_props",
    "item_anoints", "set_item_anoint", "item_variants", "set_item_variant", "item_affixes",
    "item_affix_rolls", "item_corruptions", "corrupt_item", "item_enchants", "set_item_enchant",
    "item_shape", "set_item_shape", "item_crucible", "set_item_crucible", "catalyst_info",
    "item_customization", "item_customize", "item_modifier_options", "get_shared_items", "add_shared_item",
    "remove_shared_item", "equip_shared_item", "get_squire", "set_squire_item",
    "get_mercenary", "add_mercenary", "set_mercenary", "set_mercenary_item",
    "add_mercenary_skill", "add_mercenary_support", "remove_mercenary_support", "remove_mercenary_skill", "set_mercenary_group",
    "list_config_options", "get_config", "set_config", "select_config_set", "create_config_set",
    "copy_config_set", "rename_config_set", "delete_config_set", "get_notes", "set_notes",
    "get_custom_mods", "set_custom_mod_block", "add_custom_mod_block", "delete_custom_mod_block",
    "custom_mod_browser", "get_loadouts", "select_loadout", "new_loadout", "copy_loadout",
    "rename_loadout", "delete_loadout", "get_app_options", "set_app_options",
    "get_party", "set_party_text", "party_import", "party_clear", "party_disable", "party_rebuild",
    "party_set_export",
    "compare_list", "compare_add", "compare_select", "compare_remove", "compare_clear", "compare_summary",
    "compare_loadouts", "compare_set_loadout", "compare_items", "compare_item_text", "compare_copy_item",
    "compare_skills", "compare_config", "compare_tree", "compare_copy_tree",
    "gear_opt_start", "gear_opt_step", "gear_opt_cancel", "gear_opt_result",
    "skill_opt_start", "skill_opt_step", "skill_opt_cancel", "skill_opt_result", "optimise_skills", "apply_skill_swaps",
    "minion_library", "set_minion_library",
    "buy_similar_info", "buy_similar_url", "weighted_trade_link",
    "trade_rows", "trade_mods", "trade_rates", "trade_options", "trade_weights_get", "trade_weights_set",
    "trade_status_options", "trade_leagues", "trade_search_start", "trade_search_step", "trade_search_result",
    "trade_results_start", "trade_results_reply", "trade_results", "trade_result_query",
    "checkpoint", "rollback", "list_checkpoints", "timeless_info", "timeless_search_start", "timeless_search_step",
    "timeless_search_result", "timeless_trade_url", "timeless_setup", "timeless_setup_save", "timeless_add_seed", "node_tattoos", "set_node_tattoo",
    "suggest_unique_jewels", "suggest_cluster_jewels", "apply_cluster_jewel",
    "pob2_realism", "pob2_combo", "pob2_optimize", "pob2_apply_edits", "pob2_encyclopedia",
    "get_allies", "trade_slot_impacts", "trade_slot_affixes",
];

fn file_mtime_secs(path: &str) -> Option<u64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}
