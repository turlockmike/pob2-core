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
                // Preserve open build name, local file path, and linked character metadata!
                let prev_name = self.build_name.clone();
                let prev_file = self.build_file.clone();
                let prev_char = self.linked_character_name.clone();
                let prev_realm = self.linked_character_realm.clone();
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
                self.linked_character_name = char_name.or(prev_char);
                self.linked_character_realm = realm.or(prev_realm).or_else(|| Some("pc".into()));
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
        // Restore or clear linked character metadata from XML <Import .../> tags
        if forced == Some(SourceFormat::Xml) || (forced.is_none() && raw.trim_start().starts_with('<')) {
            let (imp_name, imp_realm) = extract_import_link(raw);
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
        let mut xml = res["xml"].as_str().unwrap_or("").to_string();
        if let Some(ref char_name) = self.linked_character_name {
            let realm = self.linked_character_realm.as_deref().unwrap_or("pc");
            let tag = format!(
                "\t<Import lastRealm=\"{}\" lastCharacterName=\"{}\"/>\n",
                xml_escape_attr(realm),
                xml_escape_attr(char_name)
            );
            // Replace any existing <Import .../> or insert before closing root tag
            if let Some(start) = xml.find("<Import ") {
                if let Some(end_rel) = xml[start..].find("/>") {
                    xml.replace_range(start..start + end_rel + 2, tag.trim());
                }
            } else if let Some(close) = xml.rfind("</PathOfBuilding2>") {
                xml.insert_str(close, &tag);
            } else if let Some(close) = xml.rfind("</PathOfBuilding>") {
                xml.insert_str(close, &tag);
            }
        }
        Ok(xml)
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

    // -------------------------------------------------------------------------
    // Method implementations
    // -------------------------------------------------------------------------

    fn m_version(&self) -> Value {
        let versions: Vec<String> = self.pack.tree_versions().map(str::to_string).collect();
        let latest = self.pack.header().latest_tree_version.clone();
        let builds_dir = self.cfg.user_dir.join("Path of Building (PoE2)").join("Builds");
        json!({
            "game": "poe2",
            "pobVersion": format!("pob2-core {} (zero-LuaJIT)", env!("CARGO_PKG_VERSION")),
            "treeVersions": versions,
            "latestTreeVersion": latest,
            "userPath": self.cfg.user_dir.to_string_lossy(),
            "buildPath": builds_dir.to_string_lossy(),
        })
    }

    fn m_get_build(&self) -> Result<Value> {
        let (class_id, asc_id) = self.class_and_asc_ids();
        let pts = self.compute_point_counts();
        let asc_name = self.doc.character.ascendancy.clone();
        let title = match &asc_name {
            Some(a) if !a.is_empty() && a != "None" => {
                format!("Level {} {} - {}", self.doc.character.level, a, self.build_name)
            }
            _ => format!("Level {} {} - {}", self.doc.character.level, self.doc.character.class, self.build_name),
        };
        Ok(json!({
            "generation": self.generation,
            "name": self.build_name,
            "file": self.build_file,
            "level": self.doc.character.level,
            "levelAuto": self.doc.character.level_auto,
            "classId": class_id,
            "className": self.doc.character.class,
            "ascendClassId": asc_id,
            "ascendClassName": asc_name,
            "secondaryAscendClassId": 0,
            "secondaryAscendClassName": Value::Null,
            "mainSocketGroup": self.doc.selection.main_socket_group,
            "treeVersion": self.doc.tree_version,
            "rev": self.rev,
            "findingsRev": self.findings_rev,
            "unsaved": self.unsaved,
            "title": title,
            "targetVersion": self.doc.character.target_version.clone().unwrap_or_else(|| "0_1".into()),
            "characterLinked": self.linked_character_name.is_some(),
            "linkedCharacterName": self.linked_character_name,
            "fileModified": self.build_file.as_deref().and_then(file_mtime_secs),
            "points": {
                "used": pts.spent,
                "max": pts.max_pts,
                "ascUsed": pts.asc_used,
                "ascMax": 8,
                "weaponSet1Used": pts.ws1_used,
                "weaponSet2Used": pts.ws2_used,
                "weaponSetMax": 24,
                "socketsUsed": pts.sockets_used,
                "requiredLevelText": Value::Null,
                "act": Value::Null,
            },
        }))
    }

    fn m_get_stats(&mut self, params: &Value) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mut stats = Map::new();
        if let Some(fields) = params.get("fields").and_then(Value::as_array) {
            for f in fields {
                if let Some(k) = f.as_str() {
                    if let Some(v) = pl.and_then(|m| m.get(k)) {
                        stats.insert(k.to_string(), v.clone());
                    }
                }
            }
        } else if let Some(m) = pl {
            for (k, v) in m {
                stats.insert(k.clone(), v.clone());
            }
        }
        Ok(json!({ "stats": stats, "rev": self.rev }))
    }

    fn m_list_stat_keys(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let mut keys: Vec<String> = summary
            .get("player")
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        Ok(json!({ "keys": keys }))
    }

    fn m_get_sidebar(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mn = summary.get("minion").and_then(Value::as_object);
        let mut rows: Vec<Value> = Vec::new();

        let main_skill = summary
            .get("mainSkill")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !main_skill.is_empty() {
            rows.push(sidebar_row(16, Some("Main Skill"), Some(main_skill), None, false, None));
        }

        // Player sidebar rows matching sidebar-groups.ts canonical keys
        let specs: &[(&str, &str, StatFmt)] = &[
            ("FullDPS", "Full DPS", StatFmt::Num1),
            ("FullDotDPS", "Full DoT DPS", StatFmt::Num1),
            ("CombinedDPS", "Combined DPS", StatFmt::Num1),
            ("TotalDPS", "Total DPS", StatFmt::Num1),
            ("TotalDotDPS", "Total DoT DPS", StatFmt::Num1),
            ("IgniteDPS", "Ignite DPS", StatFmt::Num1),
            ("BleedDPS", "Bleed DPS", StatFmt::Num1),
            ("PoisonDPS", "Poison DPS", StatFmt::Num1),
            ("AverageHit", "Average Hit", StatFmt::Num1),
            ("Speed", "Cast / Attack Rate", StatFmt::Num2),
            ("CritChance", "Crit Chance", StatFmt::Pct2),
            ("CritMultiplier", "Crit Bonus", StatFmt::MovePct),
            ("HitChance", "Hit Chance", StatFmt::Pct0),
            ("ManaCost", "Mana Cost", StatFmt::Int),
            ("Str", "Strength", StatFmt::Int),
            ("Dex", "Dexterity", StatFmt::Int),
            ("Int", "Intelligence", StatFmt::Int),
            ("Life", "Total Life", StatFmt::Int),
            ("EnergyShield", "Energy Shield", StatFmt::Int),
            ("Mana", "Total Mana", StatFmt::Int),
            ("Spirit", "Spirit", StatFmt::Int),
            ("SpiritUnreserved", "Unreserved Spirit", StatFmt::Int),
            ("Ward", "Runic Ward", StatFmt::Int),
            ("TotalEHP", "Effective Hit Pool", StatFmt::Int),
            ("PhysicalMaximumHitTaken", "Phys Max Hit", StatFmt::Int),
            ("FireMaximumHitTaken", "Fire Max Hit", StatFmt::Int),
            ("ColdMaximumHitTaken", "Cold Max Hit", StatFmt::Int),
            ("LightningMaximumHitTaken", "Lightning Max Hit", StatFmt::Int),
            ("ChaosMaximumHitTaken", "Chaos Max Hit", StatFmt::Int),
            ("Armour", "Armour", StatFmt::Int),
            ("PhysicalDamageReduction", "Phys. Damage Reduction", StatFmt::Pct0),
            ("Evasion", "Evasion Rating", StatFmt::Int),
            ("EvadeChance", "Evade Chance", StatFmt::Pct0),
            ("DeflectionRating", "Deflection Rating", StatFmt::Int),
            ("DeflectChance", "Deflect Chance", StatFmt::Pct0),
            ("EffectiveBlockChance", "Block Chance", StatFmt::Pct0),
            ("FireResist", "Fire Res.", StatFmt::Pct0),
            ("ColdResist", "Cold Res.", StatFmt::Pct0),
            ("LightningResist", "Lightning Res.", StatFmt::Pct0),
            ("ChaosResist", "Chaos Res.", StatFmt::Pct0),
            ("EffectiveMovementSpeedMod", "Movement Speed", StatFmt::MovePct),
        ];

        let player_has_hit_dps = pl
            .map(|m| {
                m.get("CombinedDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    || m.get("TotalDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    || m.get("TotalDotDPS").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
            })
            .unwrap_or(false);
        let hide_zero_player_offence = mn.is_some() && !player_has_hit_dps;

        if let Some(m) = pl {
            for &(key, label, fmt) in specs {
                if hide_zero_player_offence
                    && matches!(
                        key,
                        "CombinedDPS"
                            | "TotalDPS"
                            | "TotalDotDPS"
                            | "IgniteDPS"
                            | "BleedDPS"
                            | "PoisonDPS"
                            | "AverageHit"
                            | "Speed"
                            | "CritChance"
                            | "CritMultiplier"
                            | "HitChance"
                    )
                {
                    continue;
                }
                let Some(val) = m.get(key).and_then(Value::as_f64) else { continue };
                if matches!(
                    key,
                    "Ward"
                        | "DeflectionRating"
                        | "DeflectChance"
                        | "EffectiveBlockChance"
                        | "TotalDotDPS"
                        | "FullDotDPS"
                        | "IgniteDPS"
                        | "BleedDPS"
                        | "PoisonDPS"
                ) && val == 0.0
                {
                    continue;
                }
                let formatted = fmt.format(val);
                rows.push(sidebar_row(16, Some(label), Some(&formatted), Some(key), true, Some("player")));
                if key == "FullDPS" {
                    for (ail_name, ail_src, ail_dps) in best_ailment_rows(&summary) {
                        let short = ail_name.strip_prefix("Best ").unwrap_or(&ail_name);
                        let lbl = format!("{short} ({ail_src})");
                        let val_s = StatFmt::Num1.format(ail_dps);
                        rows.push(sidebar_row(16, Some(&lbl), Some(&val_s), Some("SkillDPS"), true, Some("player")));
                    }
                }
            }
        }

        if let Some(m) = mn {
            let m_specs: &[(&str, &str, StatFmt)] = &[
                ("CombinedDPS", "Minion Combined DPS", StatFmt::Num1),
                ("TotalDPS", "Minion Total DPS", StatFmt::Num1),
                ("TotalDotDPS", "Minion DoT DPS", StatFmt::Num1),
                ("IgniteDPS", "Minion Ignite DPS", StatFmt::Num1),
                ("BleedDPS", "Minion Bleed DPS", StatFmt::Num1),
                ("PoisonDPS", "Minion Poison DPS", StatFmt::Num1),
                ("Speed", "Minion Attack / Cast Rate", StatFmt::Num2),
                ("CritChance", "Minion Crit Chance", StatFmt::Pct2),
                ("CritMultiplier", "Minion Crit Bonus", StatFmt::MovePct),
                ("HitChance", "Minion Hit Chance", StatFmt::Pct0),
                ("Life", "Minion Life", StatFmt::Int),
                ("LifeRegenRecovery", "Minion Life Regen", StatFmt::Num1),
            ];
            for &(key, label, fmt) in m_specs {
                if let Some(val) = m.get(key).and_then(Value::as_f64) {
                    if val > 0.0 || key == "Life" {
                        let formatted = fmt.format(val);
                        rows.push(sidebar_row(16, Some(label), Some(&formatted), Some(key), true, Some("minion")));
                    }
                }
            }
            if let Some(il_dps) = summary.get("infernalLegionIgniteDPS").and_then(Value::as_f64) {
                if il_dps > 0.0 {
                    let formatted = StatFmt::Num1.format(il_dps);
                    rows.push(sidebar_row(
                        16,
                        Some("Infernal Legion Ignite"),
                        Some(&formatted),
                        Some("IL"),
                        true,
                        Some("minion"),
                    ));
                }
            }
        }

        let mut warning_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut warning_order: Vec<String> = Vec::new();
        let mut debug_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut debug_order: Vec<String> = Vec::new();
        let mut push_warning = |line: String| {
            let entry = warning_counts.entry(line.clone()).or_insert(0);
            if *entry == 0 {
                warning_order.push(line);
            }
            *entry += 1;
        };
        let mut push_debug = |line: String| {
            let entry = debug_counts.entry(line.clone()).or_insert(0);
            if *entry == 0 {
                debug_order.push(line);
            }
            *entry += 1;
        };

        // Actionable resource & passive point checks (matches classic PoB2 sidebar warnings).
        if let Some(m) = pl {
            let spirit_unres = m.get("SpiritUnreserved").and_then(Value::as_f64).unwrap_or(0.0);
            if spirit_unres < 0.0 {
                push_warning(format!("Spirit is over-reserved ({spirit_unres:.0} unreserved)"));
            }
            let mana = m.get("Mana").and_then(Value::as_f64).unwrap_or(0.0);
            let mana_unres = m.get("ManaUnreserved").and_then(Value::as_f64).unwrap_or(0.0);
            if mana > 0.0 && mana_unres < 0.0 {
                push_warning(format!("Mana is over-reserved ({mana_unres:.0} unreserved)"));
            }
        }
        let pts = self.compute_point_counts();
        if pts.spent > pts.max_pts {
            push_warning(format!(
                "You have {} passive points allocated (max {} at level {})",
                pts.spent, pts.max_pts, self.doc.character.level
            ));
        }

        // Route user-actionable diagnostics into `warnings`, and internal parser / oracle-parity notes into `devDebug`.
        if let Some(ds) = summary.get("diagnostics").and_then(Value::as_array) {
            for d in ds {
                let sev = d["severity"].as_str().unwrap_or("");
                if !matches!(sev, "warning" | "error") {
                    continue;
                }
                let code = d["code"].as_str().unwrap_or("");
                let msg = d["message"].as_str().unwrap_or("");
                if msg.is_empty() {
                    continue;
                }
                let is_internal_noise = code.starts_with("parse.")
                    || matches!(
                        code,
                        "skill.trigger_unmodelled"
                            | "calc.unsupported_hook"
                            | "skill.unsupported_hook"
                            | "item.unsupported_hook"
                            | "config.unsupported_option"
                            | "config.unknown_option"
                            | "config.quest_unmatched"
                            | "calc.output_unavailable"
                            | "skill.invalid_stat_set"
                            | "minion.level_table_exhausted"
                    )
                    || msg.contains("no modifier form matched")
                    || msg.contains("oracle parity:");
                let raw_subj = d["subject"].as_str().unwrap_or("");
                let subj: String = if let Some(id_str) = raw_subj.strip_prefix("item:") {
                    id_str
                        .parse::<u32>()
                        .ok()
                        .and_then(|id| self.doc.items.get(&id))
                        .map(|it| it.display_name())
                        .unwrap_or_else(|| raw_subj.to_string())
                } else if let Some(rest) = raw_subj.strip_prefix("group ") {
                    let mut parts = rest.splitn(2, ' ');
                    match (parts.next(), parts.next()) {
                        (Some(num), Some(eff_id)) => {
                            let label = self
                                .pack
                                .skill(eff_id)
                                .map(|sk| self.pack.str(sk.name))
                                .filter(|n| !n.is_empty());
                            match label {
                                Some(name) => format!("Group {num} ({name})"),
                                None => format!("Group {num} ({eff_id})"),
                            }
                        }
                        _ => raw_subj.to_string(),
                    }
                } else {
                    raw_subj.to_string()
                };
                let loc = d["location"].as_str().unwrap_or("");
                let line = match (!subj.is_empty(), !loc.is_empty()) {
                    (true, true) => format!("{subj}: {loc} ({msg})"),
                    (false, true) => format!("{loc} ({msg})"),
                    (true, false) => format!("{subj}: {msg}"),
                    (false, false) => msg.to_string(),
                };
                if is_internal_noise && sev != "error" {
                    push_debug(line);
                } else {
                    push_warning(line);
                }
            }
        }
        let warnings: Vec<String> = warning_order
            .into_iter()
            .map(|w| {
                let n = warning_counts.get(&w).copied().unwrap_or(1);
                if n > 1 { format!("{w} (×{n})") } else { w }
            })
            .collect();
        let dev_debug: Vec<String> = debug_order
            .into_iter()
            .map(|w| {
                let n = debug_counts.get(&w).copied().unwrap_or(1);
                if n > 1 { format!("{w} (×{n})") } else { w }
            })
            .collect();

        Ok(json!({ "rows": rows, "warnings": warnings, "devDebug": dev_debug, "rev": self.rev }))
    }

    fn m_stat_breakdown(&mut self, params: &Value) -> Result<Value> {
        let stat = params.get("stat").and_then(Value::as_str).unwrap_or("Life");
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");

        if matches!(stat, "FullDPS" | "FullDotDPS" | "SkillDPS") {
            let summary = self.ensure_summary()?;
            if let Some(full_rows) = summary.get("fullDPS").and_then(Value::as_array) {
                if !full_rows.is_empty() {
                    let full_dps = summary
                        .get("player")
                        .and_then(|p| p.get("FullDPS"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let full_dot = summary
                        .get("player")
                        .and_then(|p| p.get("FullDotDPS"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let mut lines = vec![format!("^xD4AF37Full DPS^7 = {}", StatFmt::Num1.format(full_dps))];
                    if full_dot > 0.0 {
                        lines.push(format!("  Full DoT DPS: {}", StatFmt::Num1.format(full_dot)));
                    }
                    let mut table_rows = Vec::new();
                    for r in full_rows {
                        let dps = r.get("dps").and_then(Value::as_f64).unwrap_or(0.0);
                        if dps <= 0.0 {
                            continue;
                        }
                        let name = r.get("name").and_then(Value::as_str).unwrap_or("");
                        let src = r.get("source").and_then(Value::as_str).unwrap_or("");
                        let is_derived = r
                            .get("is_derived")
                            .or_else(|| r.get("isDerived"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let is_minion = r
                            .get("is_minion")
                            .or_else(|| r.get("isMinion"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let count = r.get("count").and_then(Value::as_f64).unwrap_or(1.0);
                        let kind = if is_derived {
                            "Ailment / DoT"
                        } else if is_minion {
                            "Minion"
                        } else {
                            "Skill"
                        };
                        let source_label = if !src.is_empty() {
                            src.to_string()
                        } else {
                            kind.to_string()
                        };
                        table_rows.push(json!({
                            "dps": StatFmt::Num1.format(dps),
                            "kind": kind,
                            "name": name,
                            "source": if count > 1.0 && !is_derived {
                                format!("{source_label} (x{count:.0})")
                            } else {
                                source_label
                            },
                        }));
                    }
                    let mut sections = vec![json!({ "type": "text", "size": 15, "lines": lines })];
                    if !table_rows.is_empty() {
                        sections.push(json!({
                            "type": "table",
                            "label": format!("Active DPS & Ailment Sources ({} rows)", table_rows.len()),
                            "footer": Value::Null,
                            "cols": [
                                { "label": "DPS", "key": "dps", "right": true },
                                { "label": "Kind", "key": "kind", "right": false },
                                { "label": "Skill / Ailment", "key": "name", "right": false },
                                { "label": "Source", "key": "source", "right": false },
                            ],
                            "rows": table_rows,
                        }));
                    }
                    return Ok(json!({ "sections": sections, "rev": self.rev }));
                }
            }
        }

        let bd = self
            .core
            .call("breakdown_tree", json!({ "build": self.build_id, "stat": stat, "actor": actor }))
            .map_err(|e| Error::Other(format!("breakdown_tree failed: {e:?}")))?;
        let val = bd.get("value").and_then(Value::as_f64).unwrap_or(0.0);
        let formula = bd.get("formula").and_then(Value::as_str).unwrap_or("output");
        let mut lines = vec![format!("^xD4AF37{stat}^7 = {val:.2}  ({formula})")];
        if let Some(inputs) = bd.get("inputs").and_then(Value::as_array) {
            for inp in inputs {
                let n = inp["name"].as_str().unwrap_or("");
                let v = &inp["value"];
                lines.push(format!("  {n}: {v}"));
            }
        }
        let mut sections = vec![json!({ "type": "text", "size": 15, "lines": lines })];

        // Render structured BASE / INC / MORE / OVERRIDE buckets from `breakdown_tree`
        let mut table_rows: Vec<Value> = Vec::new();
        fn collect_bd_rows(node: &Value, depth: usize, out: &mut Vec<Value>) {
            let prefix = "  ".repeat(depth);
            if let Some(buckets) = node.get("buckets").and_then(Value::as_array) {
                for b in buckets {
                    let kind = b["kind"].as_str().unwrap_or("");
                    let stat_name = b["stat"].as_str().unwrap_or(node["stat"].as_str().unwrap_or(""));
                    if let Some(rows) = b.get("rows").and_then(Value::as_array) {
                        for r in rows {
                            let val_str = r
                                .get("value")
                                .and_then(Value::as_f64)
                                .map(|v| format!("{v:+.2}"))
                                .unwrap_or_else(|| r["value"].to_string());
                            let src = r
                                .get("source")
                                .and_then(|s| s.get("label").and_then(Value::as_str).or_else(|| s.as_str()))
                                .unwrap_or("Built-in");
                            out.push(json!({
                                "value": val_str,
                                "kind": format!("{prefix}{kind}"),
                                "stat": stat_name,
                                "source": src,
                            }));
                        }
                    }
                }
            }
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for ch in children {
                    collect_bd_rows(ch, depth + 1, out);
                }
            }
        }
        collect_bd_rows(&bd, 0, &mut table_rows);
        if !table_rows.is_empty() {
            sections.push(json!({
                "type": "table",
                "label": format!("Modifier provenance ({} rows)", table_rows.len()),
                "footer": Value::Null,
                "cols": [
                    { "label": "Value", "key": "value", "right": true },
                    { "label": "Kind", "key": "kind", "right": false },
                    { "label": "Stat", "key": "stat", "right": false },
                    { "label": "Source", "key": "source", "right": false },
                ],
                "rows": table_rows,
            }));
        }
        Ok(json!({ "sections": sections, "rev": self.rev }))
    }

    fn m_sidebar_breakdown(&mut self, params: &Value) -> Result<Value> {
        let row_index = params.get("rowIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let sb = self.m_get_sidebar()?;
        // Sidebar.svelte passes 1-based rowIndex (`rowIndex + 1`).
        let row = sb["rows"]
            .as_array()
            .and_then(|r| r.get(row_index.saturating_sub(1)));
        let stat = row.and_then(|r| r["stat"].as_str()).unwrap_or("Life");
        let actor = row.and_then(|r| r["actor"].as_str()).unwrap_or("player");
        let lhs = row.and_then(|r| r["lhs"].as_str()).unwrap_or("");
        if stat == "SkillDPS" && lhs.contains("Infernal Legion") {
            return self.m_stat_breakdown(&json!({ "stat": "IL", "actor": "il" }));
        }
        self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }))
    }

    fn m_build_warnings(&mut self) -> Result<Value> {
        let sidebar = self.m_get_sidebar()?;
        let mut warnings: Vec<String> = sidebar
            .get("warnings")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let main_idx = self.doc.selection.main_socket_group.saturating_sub(1) as usize;
        let main_disabled = match self.doc.groups().get(main_idx) {
            Some(g) if !g.enabled => Some("Main socket group is disabled".to_string()),
            Some(g) if g.gems.iter().all(|x| !x.enabled) => Some("All gems in main socket group are disabled".to_string()),
            _ => None,
        };
        if let Some(ref reason) = main_disabled {
            if !warnings.iter().any(|w| w == reason) {
                warnings.push(reason.clone());
            }
        }
        Ok(json!({
            "warnings": warnings,
            "mainSkillDisabled": main_disabled,
        }))
    }

    fn m_calc_report(&mut self, params: &Value) -> Result<Value> {
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        let sec_q = params
            .get("section")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let row_q = params
            .get("row")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let summary = self.ensure_summary()?;
        let src = if actor == "minion" {
            summary.get("minion").and_then(Value::as_object)
        } else {
            summary.get("player").and_then(Value::as_object)
        };

        if sec_q.is_none() {
            let mut list = Vec::new();
            for &(id, title, _, _, keys) in CALC_LAYOUT {
                let count = src
                    .map(|m| keys.iter().filter(|(k, _, _)| m.get(*k).and_then(Value::as_f64).is_some()).count())
                    .unwrap_or(0);
                if count > 0 {
                    list.push(json!({ "id": id, "label": title, "rows": count }));
                }
            }
            return Ok(json!({ "actor": actor, "sections": list }));
        }

        let needle = sec_q.unwrap();
        let mut matched = Vec::new();
        for &(id, title, _, _, keys) in CALC_LAYOUT {
            let matches_sec = id.to_ascii_lowercase().contains(&needle)
                || title.to_ascii_lowercase().contains(&needle);
            if !matches_sec {
                continue;
            }
            let mut rows = Vec::new();
            if let Some(m) = src {
                for &(key, label, _) in keys {
                    if let Some(v) = m.get(key).and_then(Value::as_f64) {
                        let mut row_obj = json!({
                            "stat": key,
                            "label": label,
                            "value": format!("{v:.2}"),
                        });
                        if let Some(ref rq) = row_q {
                            if label.to_ascii_lowercase().contains(rq) || key.to_ascii_lowercase().contains(rq) {
                                if let Ok(bd) = self.m_stat_breakdown(&json!({ "stat": key, "actor": actor })) {
                                    row_obj["breakdown"] = bd["sections"].clone();
                                }
                            }
                        }
                        rows.push(row_obj);
                    }
                }
            }
            matched.push(json!({
                "id": id,
                "label": title,
                "rows": rows,
            }));
        }
        Ok(json!({ "actor": actor, "sections": matched }))
    }

    fn m_alloc_cost(&mut self, params: &Value) -> Result<Value> {
        let mut main = 0usize;
        let mut ascendancy = 0usize;
        let mut blocked: Option<String> = None;

        if let Some(ids) = params.get("ids").and_then(Value::as_array) {
            let tree = self.active_tree();
            for v in ids {
                let Some(nid) = v.as_u64().map(|x| x as u32) else {
                    continue;
                };
                if self.doc.passives.nodes.contains_key(&nid) {
                    continue;
                }
                if let Some(node) = tree.and_then(|t| t.node(nid)) {
                    if matches!(node.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                        || node.has(node_flags::FREE_ALLOCATE)
                    {
                        continue;
                    }
                    if node.ascendancy.is_some() {
                        ascendancy += 1;
                    } else {
                        main += 1;
                    }
                } else {
                    main += 1;
                }
            }
        } else if let Some(id) = params.get("id").and_then(Value::as_u64).map(|x| x as u32) {
            if !self.doc.passives.nodes.contains_key(&id) {
                match self.m_node_hover(&json!({ "id": id })) {
                    Ok(hover) => {
                        if let Some(b) = hover.get("blocked").and_then(Value::as_str) {
                            blocked = Some(b.to_string());
                        }
                        let tree = self.active_tree();
                        if let Some(path) = hover.get("path").and_then(Value::as_array) {
                            for p in path {
                                let Some(nid) = p.as_u64().map(|x| x as u32) else {
                                    continue;
                                };
                                if self.doc.passives.nodes.contains_key(&nid) {
                                    continue;
                                }
                                if let Some(node) = tree.and_then(|t| t.node(nid)) {
                                    if matches!(node.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                                        || node.has(node_flags::FREE_ALLOCATE)
                                    {
                                        continue;
                                    }
                                    if node.ascendancy.is_some() {
                                        ascendancy += 1;
                                    } else {
                                        main += 1;
                                    }
                                } else {
                                    main += 1;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        blocked = Some(e.to_string());
                    }
                }
            }
        }

        Ok(json!({
            "main": main,
            "ascendancy": ascendancy,
            "blocked": blocked,
        }))
    }

    fn m_item_detail(&self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?;
        let item_id = if let Some(rest) = slot.strip_prefix("Jewel ") {
            rest.trim()
                .parse::<u32>()
                .ok()
                .and_then(|nid| self.doc.passives.jewel_sockets.get(&nid).copied())
                .unwrap_or(0)
        } else {
            self.doc
                .active_item_set()
                .and_then(|s| s.slot(slot))
                .unwrap_or(0)
        };
        if item_id == 0 {
            return Ok(json!({ "slot": slot, "empty": true }));
        }
        let Some(item) = self.doc.items.get(&item_id) else {
            return Ok(json!({ "slot": slot, "empty": true }));
        };
        let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
        let item_type = self
            .pack
            .base(&item.base_name)
            .map(|b| self.pack.str(b.item_type).to_string());
        let implicits: Vec<&str> = item
            .mods
            .iter()
            .filter(|m| m.section == pob2_model::ModSection::Implicit)
            .map(|m| m.text.as_str())
            .collect();
        let explicits: Vec<&str> = item
            .mods
            .iter()
            .filter(|m| m.section != pob2_model::ModSection::Implicit)
            .map(|m| m.text.as_str())
            .collect();
        let runes: Vec<&str> = item.runes.iter().map(|r| r.name.as_str()).collect();
        Ok(json!({
            "slot": slot,
            "itemId": item.id,
            "name": item.display_name(),
            "title": item.title,
            "baseName": item.base_name,
            "type": item_type,
            "rarity": item.rarity.as_str(),
            "itemLevel": item.item_level,
            "quality": item.quality,
            "corrupted": item.flags.corrupted,
            "implicits": implicits,
            "explicits": explicits,
            "runes": runes,
            "raw": raw,
        }))
    }

    fn m_preview_item(&mut self, params: &Value) -> Result<Value> {
        let raw = if let Some(text) = params.get("text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            pob2_model::clipboard::to_pob(text)
        } else if let Some(name) = params.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            let u = self
                .pack
                .items()
                .uniques
                .iter()
                .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
                .ok_or_else(|| Error::Other(format!("unique item '{name}' not found")))?;
            format_unique_text(u, &self.pack)
        } else {
            return Err(Error::Other("preview_item requires 'text' or 'name'".into()));
        };

        let parsed = pob2_model::itemtext::parse(0, &raw);
        let slot = params
            .get("slot")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| detect_poe2_slot(&raw, &self.pack))
            .unwrap_or_else(|| "Weapon 1".into());
        let replaces = self
            .doc
            .active_item_set()
            .and_then(|s| s.slot(&slot))
            .and_then(|iid| self.doc.items.get(&iid))
            .map(|i| i.display_name());

        let res = self
            .core
            .call(
                "whatif",
                json!({
                    "build": self.build_id,
                    "edits": [{ "kind": "replace_item", "slot": slot, "item": raw }],
                    "stats": [
                        "FullDPS", "CombinedDPS", "AllDPS", "TotalEHP", "Life",
                        "EnergyShield", "Armour", "Evasion", "Spirit",
                        "FireResist", "ColdResist", "LightningResist", "ChaosResist"
                    ],
                    "fulldps": true,
                    "scorecard": true,
                }),
            )
            .map_err(|e| Error::Other(format!("preview_item whatif failed: {e:?}")))?;

        Ok(json!({
            "slot": slot,
            "item": parsed.display_name(),
            "baseName": parsed.base_name,
            "rarity": parsed.rarity.as_str(),
            "replaces": replaces,
            "delta": res.get("delta").cloned().unwrap_or_else(|| json!({})),
            "pct": res.get("pct").cloned().unwrap_or_else(|| json!({})),
            "scorecard": res.get("scorecard").cloned().unwrap_or(Value::Null),
            "redFlags": res.get("red_flags").cloned().unwrap_or_else(|| json!([])),
            "unparsed": [],
        }))
    }

    fn m_checkpoint(&mut self, params: &Value) -> Result<Value> {
        let label = params
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("checkpoint-{}", self.checkpoints.len() + 1));
        let xml = self.export_current_xml()?;
        if let Some(existing) = self.checkpoints.iter_mut().find(|(l, _)| l == &label) {
            existing.1 = xml;
        } else {
            self.checkpoints.push((label.clone(), xml));
            if self.checkpoints.len() > 32 {
                self.checkpoints.remove(0);
            }
        }
        let labels: Vec<String> = self.checkpoints.iter().map(|(l, _)| l.clone()).collect();
        Ok(json!({ "label": label, "checkpoints": labels }))
    }

    fn m_rollback(&mut self, params: &Value) -> Result<Value> {
        let req_label = params
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let entry = match req_label {
            Some(lbl) => self.checkpoints.iter().rev().find(|(l, _)| l == lbl).cloned(),
            None => self.checkpoints.last().cloned(),
        };
        let Some((restored, xml)) = entry else {
            return Err(Error::Other("no matching checkpoint to restore".into()));
        };
        self.push_undo()?;
        self.doc = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("rollback import failed: {e}")))?;
        self.sync_doc_to_core()?;
        let labels: Vec<String> = self.checkpoints.iter().map(|(l, _)| l.clone()).collect();
        Ok(json!({ "restored": restored, "checkpoints": labels }))
    }

    fn m_linked_character(&self, params: &Value) -> Value {
        let Some(ref linked_name) = self.linked_character_name else {
            return json!({ "linked": false, "realm": Value::Null, "name": Value::Null });
        };
        let realm = self.linked_character_realm.as_deref().unwrap_or("pc");
        if let Some(names) = params.get("names").and_then(Value::as_array) {
            let matched = names
                .iter()
                .filter_map(Value::as_str)
                .find(|n| n.eq_ignore_ascii_case(linked_name))
                .map(str::to_string);
            return json!({ "linked": true, "realm": realm, "name": matched });
        }
        json!({ "linked": true, "realm": realm, "name": linked_name })
    }

    fn m_calc_skill(&mut self, params: &Value) -> Result<Value> {
        let mut changed = false;
        if let Some(g) = params.get("group").and_then(Value::as_u64) {
            self.doc.selection.main_socket_group = g as u32;
            changed = true;
        }
        if let Some(act) = params.get("activeSkill").and_then(Value::as_u64) {
            let gi = self.doc.selection.main_socket_group.saturating_sub(1) as usize;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(grp) = ss.groups.get_mut(gi) {
                    grp.main_active_skill = act.max(1) as u32;
                    grp.main_active_skill_calcs = act.max(1) as u32;
                    changed = true;
                }
            }
        }
        if changed {
            self.sync_doc_to_core()?;
        }
        let summary = self.ensure_summary()?;
        let groups: Vec<Value> = self
            .doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let label = if !g.label.is_empty() {
                    g.label.clone()
                } else {
                    g.gems
                        .iter()
                        .find(|x| !x.support)
                        .or_else(|| g.gems.first())
                        .map(|x| x.name_spec.clone())
                        .unwrap_or_else(|| format!("Group {}", i + 1))
                };
                json!({ "index": i + 1, "label": label })
            })
            .collect();
        let active_group = self.doc.groups().get(self.doc.selection.main_socket_group.saturating_sub(1) as usize);
        let mut active_skills: Vec<Value> = active_group
            .map(|g| {
                g.gems
                    .iter()
                    .filter(|x| !x.support)
                    .enumerate()
                    .map(|(i, x)| json!({ "index": i + 1, "label": x.name_spec }))
                    .collect()
            })
            .unwrap_or_default();
        if active_skills.is_empty() {
            let fallback = summary.get("mainSkill").and_then(Value::as_str).unwrap_or("Default");
            active_skills.push(json!({ "index": 1, "label": fallback }));
        }
        let cur_active = active_group
            .map(|g| g.main_active_skill.max(1).min(active_skills.len() as u32))
            .unwrap_or(1);
        Ok(json!({
            "group": self.doc.selection.main_socket_group,
            "groups": groups,
            "activeSkill": cur_active,
            "activeSkills": active_skills,
            "hasMinion": summary.get("minion").map(|v| !v.is_null()).unwrap_or(false),
        }))
    }

    fn m_calc_sections(&mut self, params: &Value) -> Result<Value> {
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        let summary = self.ensure_summary()?;
        let src = if actor == "minion" {
            summary.get("minion").and_then(Value::as_object)
        } else {
            summary.get("player").and_then(Value::as_object)
        };
        let mut sections = Vec::new();
        for (si, &(id, title, group, colour, keys)) in CALC_LAYOUT.iter().enumerate() {
            let mut rows = Vec::new();
            if id == "Ailments" {
                for (ri, (label, text, _, _)) in build_ailment_calc_rows(&summary, actor).into_iter().enumerate() {
                    rows.push(json!({
                        "index": ri + 1,
                        "label": label,
                        "textSize": Value::Null,
                        "cells": [{ "index": 1, "text": text, "hasBreakdown": true }],
                    }));
                }
            } else if let Some(m) = src {
                for (ri, &(key, label, fmt)) in keys.iter().enumerate() {
                    if let Some(v) = m.get(key).and_then(Value::as_f64) {
                        rows.push(json!({
                            "index": ri + 1,
                            "label": label,
                            "textSize": Value::Null,
                            "cells": [{ "index": 1, "text": fmt.format(v), "hasBreakdown": true }],
                        }));
                    }
                }
            }
            if !rows.is_empty() {
                sections.push(json!({
                    "index": si + 1,
                    "id": id,
                    "group": group,
                    "colour": colour,
                    "enabled": true,
                    "subSections": [{
                        "index": 1,
                        "label": title,
                        "extra": Value::Null,
                        "colWidth": Value::Null,
                        "rows": rows,
                    }],
                }));
            }
        }
        Ok(json!({ "sections": sections, "rev": self.rev }))
    }

    fn m_calc_effects(&mut self, _params: &Value) -> Result<Value> {
        let mut effects: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::<String>::new();
        // Enabled persistent/aura/curse/buff skills in the build
        for g in self.doc.groups() {
            if !g.enabled {
                continue;
            }
            for gem in &g.gems {
                if !gem.enabled || gem.support {
                    continue;
                }
                let pack_gem = gem.resolved_gem.as_deref().and_then(|id| self.pack.gem(id));
                let tags = pack_gem
                    .and_then(|pg| self.pack.opt_str(pg.tag_string))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let is_curse = tags.contains("curse") || tags.contains("mark");
                let is_buff = tags.contains("persistent") || tags.contains("aura") || tags.contains("buff") || tags.contains("herald");
                if is_curse || is_buff {
                    let name = gem.name_spec.clone();
                    if seen.insert(name.to_ascii_lowercase()) {
                        effects.push(json!({
                            "name": name,
                            "artName": gem.name_spec,
                            "kind": if is_curse { "debuff" } else { "buff" },
                            "count": if gem.count > 1 { json!(gem.count) } else { Value::Null },
                        }));
                    }
                }
            }
        }
        // Active flasks & charms
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id != 0
                    && (sl.name.starts_with("Flask") || sl.name.starts_with("Charm"))
                    && sl.xml_extra.get("active").is_some_and(|v| v == "true")
                {
                    if let Some(it) = self.doc.items.get(&sl.item_id) {
                        let name = it.display_name();
                        if seen.insert(name.to_ascii_lowercase()) {
                            effects.push(json!({
                                "name": name,
                                "artName": it.base_name,
                                "kind": "buff",
                                "count": Value::Null,
                            }));
                        }
                    }
                }
            }
        }
        // Active combat charges & conditions from config
        if let Some(cset) = self.doc.active_config_set() {
            for (var, label, kind) in [
                ("usePowerCharges", "Power Charge", "buff"),
                ("useFrenzyCharges", "Frenzy Charge", "buff"),
                ("useEnduranceCharges", "Endurance Charge", "buff"),
                ("buffOnslaught", "Onslaught", "buff"),
                ("buffUnholyMight", "Unholy Might", "buff"),
                ("conditionEnemyShocked", "Shock", "debuff"),
                ("conditionEnemyChilled", "Chill", "debuff"),
                ("conditionEnemyIgnited", "Ignite", "debuff"),
                ("conditionEnemyPoisoned", "Poison", "debuff"),
                ("conditionEnemyBleeding", "Bleed", "debuff"),
            ] {
                if matches!(cset.inputs.get(var), Some(ConfigValue::Bool(true)))
                    && seen.insert(label.to_ascii_lowercase())
                {
                    effects.push(json!({
                        "name": label,
                        "artName": label,
                        "kind": kind,
                        "count": Value::Null,
                    }));
                }
            }
        }
        Ok(json!({ "effects": effects, "rev": self.rev }))
    }

    fn m_calc_cell_breakdown(&mut self, params: &Value) -> Result<Value> {
        let sec = params.get("section").and_then(Value::as_u64).unwrap_or(1) as usize;
        let row = params.get("row").and_then(Value::as_u64).unwrap_or(1) as usize;
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        if let Some(&(id, _, _, _, keys)) = CALC_LAYOUT.get(sec.saturating_sub(1)) {
            if id == "Ailments" {
                let summary = self.ensure_summary()?;
                let ailment_rows = build_ailment_calc_rows(&summary, actor);
                if let Some((_, _, stat, bd_actor)) = ailment_rows.get(row.saturating_sub(1)) {
                    return self.m_stat_breakdown(&json!({ "stat": stat, "actor": bd_actor }));
                }
            }
            let stat = keys
                .get(row.saturating_sub(1))
                .map(|(k, _, _)| *k)
                .unwrap_or("Life");
            return self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }));
        }
        self.m_stat_breakdown(&json!({ "stat": "Life", "actor": actor }))
    }

    pub(crate) fn m_import_game_build(&mut self, params: &Value) -> Result<Value> {
        let raw = req_str(params, "json")?;
        let name = params.get("name").and_then(Value::as_str);
        let info = self.load_raw_build(raw, Some(SourceFormat::GggBuild), name, None, true)?;
        let allocated = self.doc.passives.nodes.len();
        let mut missing_passives = Vec::new();
        let mut missing_skills = Vec::new();
        let mut warnings = Vec::new();
        for d in &self.doc.diagnostics {
            if d.code.contains("passive") || d.code.contains("node") {
                missing_passives.push(d.subject.clone());
            } else if d.code.contains("gem") || d.code.contains("skill") {
                missing_skills.push(d.subject.clone());
            } else {
                warnings.push(d.message.clone());
            }
        }
        let requested = allocated + missing_passives.len();
        Ok(json!({
            "info": info,
            "allocated": allocated,
            "requested": requested,
            "missingPassives": missing_passives,
            "skillGroups": self.doc.groups().len(),
            "missingSkills": missing_skills,
            "gearItems": self.doc.items.len(),
            "gearHints": 0,
            "warnings": warnings,
        }))
    }

    fn m_export_game_build(&self, _params: &Value) -> Result<Value> {
        let json_text = pob2_model::export_ggg_build(&self.doc, &self.pack);
        Ok(json!({
            "files": [{
                "name": self.build_name,
                "json": json_text,
                "passives": self.doc.passives.nodes.len(),
                "skills": self.doc.groups().len(),
                "gear": self.doc.items.len(),
            }]
        }))
    }

    fn m_build_summary(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let get = |k: &str| pl.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
        let pts = self.compute_point_counts();
        let mut persistent_skills = 0usize;
        let mut trigger_skills = 0usize;
        let mut meta_skills = 0usize;
        let mut active_skills = 0usize;
        let skills: Vec<Value> = self
            .doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let active = g.gems.iter().find(|x| !x.support).or_else(|| g.gems.first());
                let supports = g.gems.iter().filter(|x| x.support && x.enabled).count();
                let tags_low = active
                    .and_then(|a| a.resolved_gem.as_deref())
                    .and_then(|id| self.pack.gem(id))
                    .and_then(|pg| self.pack.opt_str(pg.tag_string))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let press = if matches!(g.origin, pob2_model::GroupOrigin::Item { .. }) {
                    "granted"
                } else if tags_low.contains("meta") {
                    if g.enabled { meta_skills += 1; }
                    "meta"
                } else if tags_low.contains("trigger") {
                    if g.enabled { trigger_skills += 1; }
                    "trigger"
                } else if tags_low.contains("persistent") || tags_low.contains("aura") || tags_low.contains("buff") || tags_low.contains("herald") {
                    if g.enabled { persistent_skills += 1; }
                    "persistent"
                } else {
                    if g.enabled { active_skills += 1; }
                    "active"
                };
                json!({
                    "group": i + 1,
                    "skill": active.map(|x| x.name_spec.as_str()).unwrap_or(&g.label),
                    "press": press,
                    "supports": supports,
                    "enabled": g.enabled,
                    "main": (i + 1) as u32 == self.doc.selection.main_socket_group,
                })
            })
            .collect();
        let tree = self.active_tree();
        let keystones: Vec<String> = self
            .doc
            .passives
            .nodes
            .keys()
            .filter_map(|&nid| {
                let n = tree?.node(nid)?;
                (n.kind == NodeKind::Keystone).then(|| self.pack.str(n.name).to_string())
            })
            .collect();
        let (charms_equipped, charms_active) = self
            .doc
            .active_item_set()
            .map(|iset| {
                let mut eq = 0usize;
                let mut act = 0usize;
                for name in ["Charm 1", "Charm 2", "Charm 3"] {
                    if let Some(sl) = iset.slots.iter().find(|s| s.name == name && s.item_id != 0) {
                        eq += 1;
                        if sl.xml_extra.get("active").is_some_and(|v| v == "true") {
                            act += 1;
                        }
                    }
                }
                (eq, act)
            })
            .unwrap_or((0, 0));
        let charm_limit = 3usize;
        Ok(json!({
            "characterLevel": self.doc.character.level,
            "className": self.doc.character.class,
            "ascendancyName": self.doc.character.ascendancy,
            "mainSkill": summary.get("mainSkill").cloned().unwrap_or(Value::Null),
            "mainSkillGroup": self.doc.selection.main_socket_group,
            "mainSkillSupports": self.doc.groups().get(self.doc.selection.main_socket_group.saturating_sub(1) as usize)
                .map(|g| g.gems.iter().filter(|x| x.support && x.enabled).count())
                .unwrap_or(0),
            "activeSkills": active_skills,
            "persistentSkills": persistent_skills,
            "triggerSkills": trigger_skills,
            "metaSkills": meta_skills,
            "skills": skills,
            "pointsUsed": pts.used,
            "passivePointsSpent": pts.spent,
            "extraPoints": 0,
            "pointsAvailableMin": pts.lvl_pts,
            "pointsAvailableMax": pts.max_pts,
            "ascendancyPointsUsed": pts.asc_used,
            "jewelSocketsUsed": pts.sockets_used,
            "weaponSetPointsUsed": pts.ws1_used + pts.ws2_used,
            "life": get("Life"),
            "energyShield": get("EnergyShield"),
            "mana": get("Mana"),
            "spirit": get("Spirit"),
            "spiritReserved": get("SpiritReserved"),
            "spiritUnreserved": get("SpiritUnreserved"),
            "charmLimit": charm_limit,
            "emptyCharms": charm_limit.saturating_sub(charms_equipped),
            "charmsEquipped": charms_equipped,
            "charmsActive": charms_active,
            "fireResist": get("FireResist"),
            "coldResist": get("ColdResist"),
            "lightningResist": get("LightningResist"),
            "chaosResist": get("ChaosResist"),
            "str": get("Str"),
            "dex": get("Dex"),
            "int": get("Int"),
            "movementSpeedMod": get("EffectiveMovementSpeedMod"),
            "totalDPS": get("CombinedDPS").max(get("FullDPS")),
            "keystones": keystones,
            "keystoneRules": [],
        }))
    }

    fn m_sanity_check(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let get = |k: &str| pl.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
        let pts = self.compute_point_counts();
        let mut findings: Vec<Value> = Vec::new();
        let mut high = 0usize;
        let mut medium = 0usize;
        let mut low = 0usize;
        let mut ignored_count = 0usize;
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let ignored_set = &self.ignored_findings;
        let mut push = |sev: &str, area: &str, message: String, fix: Option<&str>| {
            let mut id = format!("{area}:{sev}:{}", message.to_ascii_lowercase().chars().take(48).collect::<String>());
            if !seen_ids.insert(id.clone()) {
                id = format!("{id}:{}", seen_ids.len());
            }
            let ignored = ignored_set.contains(&id);
            if ignored {
                ignored_count += 1;
            } else {
                match sev {
                    "high" => high += 1,
                    "medium" => medium += 1,
                    _ => low += 1,
                }
            }
            findings.push(json!({
                "id": id,
                "severity": sev,
                "area": area,
                "message": message,
                "fix": fix,
                "ignored": ignored,
            }));
        };
        if self.doc.character.level >= 50 {
            for (k, label) in [
                ("FireResist", "Fire Resistance"),
                ("ColdResist", "Cold Resistance"),
                ("LightningResist", "Lightning Resistance"),
            ] {
                let r = get(k);
                if r < 75.0 {
                    push(
                        if r < 50.0 { "high" } else { "medium" },
                        "resistances",
                        format!("{label} is {r:.0}% (cap is 75%)"),
                        Some("Add resistances on gear, runes, or passive tree"),
                    );
                }
            }
            let chaos = get("ChaosResist");
            if chaos < 0.0 {
                push(
                    "low",
                    "resistances",
                    format!("Chaos Resistance is negative ({chaos:.0}%)"),
                    Some("Add Chaos Resistance on rings, belt, or jewels"),
                );
            }
        }
        let spirit_unres = get("SpiritUnreserved");
        if spirit_unres < 0.0 {
            push(
                "high",
                "spirit",
                format!("Spirit is over-reserved ({spirit_unres:.0} unreserved)"),
                Some("Disable a persistent buff/minion or gain more Spirit"),
            );
        }
        let mana_unres = get("ManaUnreserved");
        if get("Mana") > 0.0 && mana_unres < 0.0 {
            push(
                "high",
                "reservation",
                format!("Mana is over-reserved ({mana_unres:.0} unreserved)"),
                Some("Reduce Mana reservations"),
            );
        }
        if pts.spent > pts.max_pts {
            push(
                "high",
                "passive points",
                format!("Allocated {} passive points (max {} at level {})", pts.spent, pts.max_pts, self.doc.character.level),
                Some("Refund excess passive nodes or raise character level"),
            );
        }
        if let Some(diags) = summary.get("diagnostics").and_then(Value::as_array) {
            for d in diags {
                let code = d.get("code").and_then(Value::as_str).unwrap_or("");
                let msg = d.get("message").and_then(Value::as_str).unwrap_or("");
                if code.contains("requirement") || code.contains("unmet") {
                    push("high", "requirements", msg.to_string(), None);
                } else if d.get("severity").and_then(Value::as_str) == Some("error") && !msg.is_empty() {
                    push("medium", "gear", msg.to_string(), None);
                }
            }
        }
        Ok(json!({
            "findings": findings,
            "high": high,
            "medium": medium,
            "low": low,
            "ignored": ignored_count,
        }))
    }

    fn m_list_classes(&self) -> Value {
        let Some(tree) = self.active_tree() else {
            return json!({ "classes": [], "secondaryAscendancies": [] });
        };
        let classes: Vec<Value> = tree
            .classes
            .iter()
            .map(|c| {
                let asc: Vec<Value> = c
                    .ascendancies
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.index,
                            "name": self.pack.str(a.name),
                            "internalId": self.pack.opt_str(a.internal_id),
                        })
                    })
                    .collect();
                json!({
                    "id": c.integer_id,
                    "name": self.pack.str(c.name),
                    "ascendancies": asc,
                    "str": c.base_str,
                    "dex": c.base_dex,
                    "int": c.base_int,
                })
            })
            .collect();
        json!({ "classes": classes, "secondaryAscendancies": [] })
    }

    fn m_select_class(&mut self, params: &Value) -> Result<Value> {
        let Some(tree) = self.active_tree().cloned() else {
            return self.m_get_build();
        };
        self.push_undo()?;
        if let Some(cid) = params.get("classId").and_then(Value::as_u64) {
            if let Some(c) = tree.classes.iter().find(|c| c.integer_id == cid as u32) {
                self.doc.character.class = self.pack.str(c.name).to_string();
                self.doc.passives.class_id = Some(c.integer_id);
                self.doc.character.ascendancy = None;
                self.doc.passives.ascend_class_id = Some(0);
            }
        }
        if let Some(aid) = params.get("ascendClassId").and_then(Value::as_u64) {
            let cid = self.class_and_asc_ids().0;
            if aid == 0 {
                self.doc.character.ascendancy = None;
                self.doc.passives.ascend_class_id = Some(0);
            } else if let Some(c) = tree.classes.iter().find(|c| c.integer_id == cid) {
                if let Some(a) = c.ascendancies.iter().find(|a| a.index == aid as u32) {
                    self.doc.character.ascendancy = Some(self.pack.str(a.name).to_string());
                    self.doc.passives.ascend_class_id = Some(a.index);
                    self.doc.passives.ascendancy_internal_id = self.pack.opt_str(a.internal_id).map(str::to_string);
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_build()
    }

    fn sync_active_spec_from_doc(&mut self) {
        if self.specs.is_empty() {
            self.specs.push(self.doc.passives.clone());
            self.active_spec = 0;
        } else {
            let idx = self.active_spec.min(self.specs.len() - 1);
            self.active_spec = idx;
            self.specs[idx] = self.doc.passives.clone();
        }
    }

    fn m_list_specs(&self) -> Value {
        let specs: Vec<Value> = if self.specs.is_empty() {
            let pts = self.compute_point_counts();
            vec![json!({
                "index": 1,
                "title": self.doc.passives.title.clone().unwrap_or_else(|| "Default".into()),
                "className": self.doc.character.class,
                "ascendClassName": self.doc.character.ascendancy,
                "allocatedNodeCount": pts.used,
                "treeVersion": self.doc.tree_version,
                "active": true,
            })]
        } else {
            self.specs
                .iter()
                .enumerate()
                .map(|(i, sp)| {
                    let is_active = i == self.active_spec;
                    let nodes_src = if is_active { &self.doc.passives } else { sp };
                    json!({
                        "index": i + 1,
                        "title": nodes_src.title.clone().unwrap_or_else(|| if i == 0 { "Default".into() } else { format!("Tree {}", i + 1) }),
                        "className": self.doc.character.class,
                        "ascendClassName": self.doc.character.ascendancy,
                        "allocatedNodeCount": nodes_src.nodes.len(),
                        "treeVersion": self.doc.tree_version,
                        "active": is_active,
                    })
                })
                .collect()
        };
        json!({
            "specs": specs,
            "activeSpec": self.active_spec + 1,
        })
    }

    fn m_spec_alloc(&self, params: &Value) -> Value {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or((self.active_spec + 1) as u64) as usize;
        let sp = if idx >= 1 && idx <= self.specs.len() {
            if idx - 1 == self.active_spec { &self.doc.passives } else { &self.specs[idx - 1] }
        } else {
            &self.doc.passives
        };
        let mut nodes: Vec<u32> = sp.nodes.keys().copied().collect();
        nodes.sort_unstable();
        json!({ "index": idx, "allocatedNodes": nodes, "masteries": [] })
    }

    fn m_select_spec(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.sync_active_spec_from_doc();
        if idx >= 1 && idx <= self.specs.len() && idx - 1 != self.active_spec {
            self.push_undo()?;
            self.active_spec = idx - 1;
            self.doc.passives = self.specs[self.active_spec].clone();
            self.doc.selection.active_spec = idx as u32;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_specs())
    }

    fn m_create_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        self.push_undo()?;
        let mut fresh = pob2_model::Passives::default();
        let next_n = self.specs.len() + 1;
        fresh.title = Some(
            params
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Tree {next_n}")),
        );
        fresh.class_id = self.doc.passives.class_id;
        fresh.ascend_class_id = self.doc.passives.ascend_class_id;
        fresh.ascendancy_internal_id = self.doc.passives.ascendancy_internal_id.clone();
        self.specs.push(fresh.clone());
        self.active_spec = self.specs.len() - 1;
        self.doc.passives = fresh;
        self.doc.selection.active_spec = (self.active_spec + 1) as u32;
        self.sync_doc_to_core()?;
        Ok(self.m_list_specs())
    }

    fn m_copy_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let src_idx = params
            .get("index")
            .and_then(Value::as_u64)
            .map(|i| (i as usize).saturating_sub(1))
            .unwrap_or(self.active_spec)
            .min(self.specs.len().saturating_sub(1));
        self.push_undo()?;
        let mut copy = self.specs[src_idx].clone();
        let base_title = copy.title.clone().unwrap_or_else(|| "Default".into());
        copy.title = Some(
            params
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{base_title} (Copy)")),
        );
        self.specs.push(copy.clone());
        self.active_spec = self.specs.len() - 1;
        self.doc.passives = copy;
        self.doc.selection.active_spec = (self.active_spec + 1) as u32;
        self.sync_doc_to_core()?;
        Ok(self.m_list_specs())
    }

    fn m_rename_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or((self.active_spec + 1) as u64) as usize;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if idx >= 1 && idx <= self.specs.len() && !title.is_empty() {
            self.specs[idx - 1].title = Some(title.clone());
            if idx - 1 == self.active_spec {
                self.doc.passives.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_specs())
    }

    fn m_delete_spec(&mut self, params: &Value) -> Result<Value> {
        self.sync_active_spec_from_doc();
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if self.specs.len() > 1 && idx >= 1 && idx <= self.specs.len() {
            self.push_undo()?;
            self.specs.remove(idx - 1);
            if self.active_spec >= self.specs.len() {
                self.active_spec = self.specs.len() - 1;
            }
            self.doc.passives = self.specs[self.active_spec].clone();
            self.doc.selection.active_spec = (self.active_spec + 1) as u32;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_specs())
    }

    fn jewel_distance_mult(&self) -> f64 {
        let syms = self.pack.symbols();
        self.pack
            .constants()
            .ok()
            .and_then(|c| c.get(syms, "misc_data"))
            .and_then(|m| m.get(syms, "gameConstants"))
            .and_then(|g| g.get(syms, "PassiveTreeJewelDistanceMultiplier"))
            .and_then(pob2_data::Value::as_f64)
            .unwrap_or(1.0)
    }

    fn m_socket_nodes(&self, params: &Value) -> Value {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let radius_index = params.get("radiusIndex").and_then(Value::as_u64).map(|x| x as usize);
        let mult = self.jewel_distance_mult();
        let mut nodes: Vec<u32> = Vec::new();
        if let (Some(tree), Some(ri)) = (self.active_tree(), radius_index.filter(|&i| i >= 1)) {
            if let (Some(socket), Some(rad)) = (tree.node(id), tree.radii.get(ri - 1)) {
                // Collect centers: if a keystone-radius jewel (e.g. From Nothing) is socketed here,
                // measure from the named keystone(s); otherwise measure from the socket itself.
                let mut centers: Vec<(f64, f64)> = Vec::new();
                if let Some(item) = self.doc.passives.jewel_sockets.get(&id).and_then(|iid| self.doc.items.get(iid)) {
                    for ks in extract_radius_keystones(item) {
                        if let Some(kn) = tree.nodes.iter().find(|n| {
                            n.kind == NodeKind::Keystone && self.pack.str(n.name).eq_ignore_ascii_case(&ks)
                        }) {
                            centers.push((kn.x, kn.y));
                        }
                    }
                }
                if centers.is_empty() {
                    centers.push((socket.x, socket.y));
                }
                let r_in = rad.inner * mult;
                let r_out = rad.outer * mult;
                let r_in2 = r_in * r_in;
                let r_out2 = r_out * r_out;
                for n in &tree.nodes {
                    if n.hash == id
                        || n.ascendancy.is_some()
                        || matches!(n.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)
                    {
                        continue;
                    }
                    let in_rad = centers.iter().any(|&(cx, cy)| {
                        let dx = n.x - cx;
                        let dy = n.y - cy;
                        let d2 = dx * dx + dy * dy;
                        d2 >= r_in2 && d2 <= r_out2
                    });
                    if in_rad {
                        nodes.push(n.hash);
                    }
                }
            }
        }
        json!({
            "id": id,
            "radiusIndex": radius_index,
            "nodes": nodes,
        })
    }

    fn m_jewel_radii(&self) -> Value {
        const RADIUS_COLORS: &[&str] = &[
            "^xD08040", // Small
            "^x4EA1FF", // Medium
            "^xB060FF", // Large
            "^x50C878", // Very Large
            "^xE05050", // Massive
        ];
        let mult = self.jewel_distance_mult();
        let radii: Vec<Value> = self
            .active_tree()
            .map(|t| {
                t.radii
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let color = RADIUS_COLORS.get(i).copied().unwrap_or("^x4EA1FF");
                        json!({
                            "inner": r.inner * mult,
                            "outer": r.outer * mult,
                            "color": color,
                            "label": self.pack.str(r.label),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({ "radii": radii })
    }

    fn m_get_tree_state(&mut self) -> Result<Value> {
        let (class_id, asc_id) = self.class_and_asc_ids();
        let pts = self.compute_point_counts();
        let mut allocated: Vec<u32> = self.doc.passives.nodes.keys().copied().collect();
        allocated.sort_unstable();
        let ws1: Vec<u32> = self
            .doc
            .passives
            .nodes
            .iter()
            .filter(|(_, a)| a.weapon_set == 1)
            .map(|(&id, _)| id)
            .collect();
        let ws2: Vec<u32> = self
            .doc
            .passives
            .nodes
            .iter()
            .filter(|(_, a)| a.weapon_set == 2)
            .map(|(&id, _)| id)
            .collect();

        // Granted nodes (anoints on equipped items)
        let mut granted: Vec<Value> = Vec::new();
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id == 0 {
                    continue;
                }
                if let Some(item) = self.doc.items.get(&sl.item_id) {
                    for an in &item.anoints {
                        if let Some(hash) = an.hash {
                            granted.push(json!({
                                "id": hash,
                                "source": item.display_name(),
                                "rarity": item.rarity.as_str(),
                                "slot": sl.name,
                            }));
                        }
                    }
                }
            }
        }

        // Class-switchable and attribute node overrides
        let active_tree = self.active_tree();
        let mut overrides = Map::new();
        if let Some(tree) = active_tree {
            let class_name = self.doc.character.class.as_str();
            let asc_name = self
                .doc
                .character
                .ascendancy
                .as_deref()
                .filter(|a| !a.is_empty() && *a != "None");
            for n in &tree.nodes {
                if !n.has(node_flags::SWITCHABLE) || n.options.is_empty() {
                    continue;
                }
                let picked = n
                    .options
                    .iter()
                    .find(|o| self.pack.opt_str(o.class_name) == Some(class_name))
                    .or_else(|| {
                        asc_name.and_then(|a| {
                            n.options
                                .iter()
                                .find(|o| self.pack.opt_str(o.class_name) == Some(a))
                        })
                    });
                if let Some(opt) = picked {
                    let stats: Vec<&str> = opt.stats.iter().map(|&s| self.pack.str(s)).collect();
                    let icon_val = self
                        .pack
                        .opt_str(opt.icon)
                        .filter(|s| !s.is_empty())
                        .map(|s| json!(crate::poe2_features::normalize_tree_icon(s).as_ref()))
                        .unwrap_or(Value::Null);
                    overrides.insert(
                        n.hash.to_string(),
                        json!({
                            "name": self.pack.str(opt.name),
                            "icon": icon_val,
                            "effect": Value::Null,
                            "stats": stats,
                            "overlay": Value::Null,
                        }),
                    );
                }
            }
        }
        for (&nid, &attr) in &self.doc.passives.attribute_choices {
            let label = attr.name();
            let attr_opt = active_tree
                .and_then(|t| t.node(nid))
                .and_then(|n| {
                    n.options
                        .iter()
                        .find(|o| o.class_name.is_none() && self.pack.str(o.name) == label)
                });
            let icon_val = attr_opt
                .and_then(|o| self.pack.opt_str(o.icon))
                .filter(|s| !s.is_empty())
                .map(|s| json!(crate::poe2_features::normalize_tree_icon(s).as_ref()))
                .unwrap_or(Value::Null);
            let stats: Vec<String> = attr_opt
                .map(|o| o.stats.iter().map(|&s| self.pack.str(s).to_string()).collect::<Vec<_>>())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![format!("+5 to {label}")]);
            overrides.insert(
                nid.to_string(),
                json!({
                    "name": label,
                    "icon": icon_val,
                    "effect": Value::Null,
                    "stats": stats,
                    "overlay": Value::Null,
                }),
            );
        }

        // Socketed jewels (with resolved 1-based radiusIndex & keystone-radius centers)
        let sockets: Vec<Value> = self
            .doc
            .passives
            .jewel_sockets
            .iter()
            .filter_map(|(&node_id, &item_id)| {
                let item = self.doc.items.get(&item_id)?;
                let keystones = extract_radius_keystones(item);
                let keystone_ids: Vec<u32> = keystones
                    .iter()
                    .filter_map(|ks| {
                        active_tree.and_then(|t| {
                            t.nodes
                                .iter()
                                .find(|n| n.kind == NodeKind::Keystone && self.pack.str(n.name).eq_ignore_ascii_case(ks))
                                .map(|n| n.hash)
                        })
                    })
                    .collect();
                let radius_label = item.radius.clone().or_else(|| {
                    if !keystones.is_empty() {
                        Some("Small".into())
                    } else {
                        None
                    }
                });
                let radius_index = radius_label.as_deref().and_then(|lbl| {
                    active_tree.and_then(|t| {
                        t.radii
                            .iter()
                            .position(|r| self.pack.str(r.label).eq_ignore_ascii_case(lbl))
                            .map(|i| i + 1)
                    })
                });
                Some(json!({
                    "nodeId": node_id,
                    "itemId": item_id,
                    "name": item.display_name(),
                    "title": item.title,
                    "baseName": item.base_name,
                    "rarity": item.rarity.as_str(),
                    "radiusIndex": radius_index,
                    "radiusLabel": radius_label,
                    "conqueror": Value::Null,
                    "radiusKeystones": if keystone_ids.is_empty() { Value::Null } else { json!(keystone_ids) },
                }))
            })
            .collect();

        Ok(json!({
            "treeVersion": self.doc.tree_version,
            "classId": class_id,
            "className": self.doc.character.class,
            "ascendClassId": asc_id,
            "ascendClassName": self.doc.character.ascendancy,
            "allocatedNodes": allocated,
            "allocatedNodeCount": allocated.len(),
            "grantedNodes": granted,
            "weaponSet1Nodes": ws1,
            "weaponSet2Nodes": ws2,
            "pointsUsed": pts.used,
            "passivePointsSpent": pts.spent,
            "mainTreePointsUsed": pts.main_used,
            "ascendancyPointsUsed": pts.asc_used,
            "secondaryAscendancyPointsUsed": 0,
            "jewelSocketsUsed": pts.sockets_used,
            "weaponSet1PointsUsed": pts.ws1_used,
            "weaponSet2PointsUsed": pts.ws2_used,
            "weaponSetPointsAvailablePerSet": 24,
            "characterLevel": self.doc.character.level,
            "pointsFromLevels": pts.lvl_pts,
            "questPointsMin": 0,
            "questPointsMax": 24,
            "extraPoints": 0,
            "pointsAvailableMin": pts.lvl_pts,
            "pointsAvailableMax": pts.max_pts,
            "ascendancyPointsAvailable": 8,
            "overrides": overrides,
            "sockets": sockets,
            "dynamicNodes": [],
            "dynamicGroups": [],
            "rev": self.rev,
        }))
    }

    fn m_node_info(&self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let node = self.active_tree().and_then(|t| t.node(id));
        let (name, stats) = match node {
            Some(n) => (
                Value::String(self.pack.str(n.name).to_string()),
                n.stats.iter().map(|&s| Value::String(self.pack.str(s).to_string())).collect(),
            ),
            None => (Value::Null, Vec::new()),
        };
        Ok(json!({
            "id": id,
            "name": name,
            "stats": stats,
            "masteryEffects": [],
            "masterySelected": Value::Null,
        }))
    }

    fn default_class_attribute(&self) -> pob2_model::Attribute {
        match self.doc.character.class.as_str() {
            "Warrior" | "Marauder" | "Duelist" | "Mercenary" => pob2_model::Attribute::Str,
            "Ranger" | "Huntress" | "Monk" | "Shadow" => pob2_model::Attribute::Dex,
            _ => pob2_model::Attribute::Int,
        }
    }

    fn unlock_block_reason(&self, id: u32) -> Option<String> {
        let tree = self.active_tree()?;
        let n = tree.node(id)?;
        let syms = self.pack.symbols();
        let req_nodes = n
            .extra
            .get(syms, "unlockConstraint")
            .and_then(|u| u.get(syms, "nodes"))?;
        let missing: Vec<String> = req_nodes
            .as_arr()
            .iter()
            .filter_map(|v| v.as_f64().map(|x| x as u32))
            .filter(|h| !self.doc.passives.nodes.contains_key(h))
            .map(|h| {
                if let Some(rn) = tree.node(h) {
                    let rname = self.pack.str(rn.name);
                    if let Some(asc) = self.pack.opt_str(rn.ascendancy).filter(|s| !s.is_empty()) {
                        format!("{asc}: {rname}")
                    } else {
                        rname.to_string()
                    }
                } else {
                    format!("#{h}")
                }
            })
            .collect();
        if missing.is_empty() {
            None
        } else {
            Some(format!("Requires {}", missing.join(", ")))
        }
    }

    fn m_node_hover(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({
                "id": id,
                "allocated": false,
                "path": [],
                "depends": [],
                "cost": Value::Null,
                "blocked": reason,
            }));
        }
        let res = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": ws, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) => v,
            Err(_) => {
                return Ok(json!({
                    "id": id,
                    "allocated": false,
                    "path": [],
                    "depends": [],
                    "cost": Value::Null,
                    "blocked": "Unreachable",
                }));
            }
        };
        let action = res["action"].as_str().unwrap_or("");
        let allocated = action == "remove";
        let unreachable = action == "unreachable";
        let path = res.get("path").cloned().unwrap_or_else(|| json!([]));
        let depends = res.get("orphans").cloned().unwrap_or_else(|| json!([]));
        let cost = if unreachable {
            Value::Null
        } else {
            json!(path.as_array().map(|a| a.len()).unwrap_or(0))
        };
        Ok(json!({
            "id": id,
            "allocated": allocated,
            "path": path,
            "depends": depends,
            "cost": cost,
            "blocked": if unreachable { Value::String("Unreachable".into()) } else { Value::Null },
        }))
    }

    fn m_node_path(&mut self, params: &Value) -> Result<Value> {
        let hover = self.m_node_hover(params)?;
        Ok(json!({
            "id": hover["id"],
            "path": hover["path"],
            "cost": hover["cost"],
            "allocated": hover["allocated"],
        }))
    }

    fn m_node_compare(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        let mut req = json!({
            "build": self.build_id,
            "node": id,
            "mode": ws,
            "fulldps": true,
            "scorecard": true,
            "stats": ["AllDPS", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
        });
        if let Some(fd) = self.default_fulldps_param() {
            req["fulldps_groups"] = fd;
        }
        let Ok(res) = self.core.call("hover_delta", req) else {
            return Ok(json!({
                "id": id,
                "allocated": self.doc.passives.nodes.contains_key(&id),
                "granted": false,
                "pathCount": 0,
                "changes": 0,
                "lines": [],
                "scorecard": Value::Null,
                "redFlags": [],
                "rev": self.rev,
            }));
        };
        let allocated = res["action"].as_str() == Some("remove");
        let path_count = res.get("path").and_then(Value::as_array).map(|a| a.len()).unwrap_or(1);
        let mut lines = Vec::new();
        let mut changes = 0usize;
        append_whatif_lines(&res, &mut lines, &mut changes);
        Ok(json!({
            "id": id,
            "allocated": allocated,
            "granted": false,
            "pathCount": path_count,
            "changes": changes,
            "lines": lines,
            "scorecard": res.get("scorecard").cloned().unwrap_or(Value::Null),
            "redFlags": res.get("red_flags").cloned().unwrap_or_else(|| json!([])),
            "rev": self.rev,
        }))
    }

    fn m_search_tree(&self, params: &Value) -> Result<Value> {
        let query = params.get("query").and_then(Value::as_str).unwrap_or("");
        let res = self
            .core
            .call("search", json!({ "build": self.build_id, "query": query, "in": "nodes", "limit": 200 }))
            .map_err(|e| Error::Other(format!("search failed: {e:?}")))?;
        let ids: Vec<u64> = res["results"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        r["id"].as_u64().or_else(|| {
                            r["id"]
                                .as_str()
                                .and_then(|s| s.rsplit(':').next()?.parse::<u64>().ok())
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({ "ids": ids, "count": ids.len() }))
    }

    fn fill_default_attribute_choices(&mut self, ids: &[u32]) -> bool {
        let default_attr = self.default_class_attribute();
        let to_fill: Vec<u32> = {
            let Some(tree) = self.active_tree() else {
                return false;
            };
            ids.iter()
                .copied()
                .filter(|&nid| {
                    tree.node(nid).is_some_and(|n| n.has(node_flags::ATTRIBUTE))
                        && !self.doc.passives.attribute_choices.contains_key(&nid)
                })
                .collect()
        };
        if to_fill.is_empty() {
            return false;
        }
        for nid in to_fill {
            self.doc.passives.attribute_choices.insert(nid, default_attr);
        }
        true
    }

    fn m_alloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({ "blocked": reason }));
        }
        let path_ids: Vec<u32> = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": ws, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) if v["action"].as_str() == Some("unreachable") => {
                return Ok(json!({ "blocked": "Unreachable" }));
            }
            Ok(v) => {
                let pts: Vec<u32> = v
                    .get("path")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
                    .unwrap_or_default();
                if pts.is_empty() { vec![id] } else { pts }
            }
            Err(_) => vec![id],
        };
        self.push_undo()?;
        let _ = self
            .core
            .call("allocate", json!({ "build": self.build_id, "ids": path_ids, "mode": ws }))
            .map_err(|e| Error::Other(format!("allocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        if let Some(attr_idx) = params.get("attribute").and_then(Value::as_u64) {
            let attr = match attr_idx {
                1 => pob2_model::Attribute::Str,
                2 => pob2_model::Attribute::Dex,
                _ => pob2_model::Attribute::Int,
            };
            self.doc.passives.attribute_choices.insert(id, attr);
            self.fill_default_attribute_choices(&path_ids);
            self.sync_doc_to_core()?;
        } else if self.fill_default_attribute_choices(&path_ids) {
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    fn m_dealloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let remove_ids: Vec<u32> = match self.core.call(
            "hover_delta",
            json!({ "build": self.build_id, "node": id, "mode": 0, "fulldps": false, "stats": ["Life"] }),
        ) {
            Ok(v) => {
                let orphans: Vec<u32> = v
                    .get("orphans")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
                    .unwrap_or_default();
                if orphans.is_empty() { vec![id] } else { orphans }
            }
            Err(_) => vec![id],
        };
        self.push_undo()?;
        let _ = self
            .core
            .call("deallocate", json!({ "build": self.build_id, "ids": remove_ids }))
            .map_err(|e| Error::Other(format!("deallocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_tree_state()
    }

    fn m_tree_click(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.passives.nodes.contains_key(&id) {
            if let Some(attr) = params.get("attribute").and_then(Value::as_u64) {
                return self.m_switch_attribute(&json!({ "id": id, "attribute": attr }));
            }
            return self.m_dealloc_node(&json!({ "id": id }));
        }
        if let Some(reason) = self.unlock_block_reason(id) {
            return Ok(json!({ "blocked": reason }));
        }
        if params.get("attribute").is_none()
            && self
                .active_tree()
                .and_then(|t| t.node(id))
                .is_some_and(|n| n.has(node_flags::ATTRIBUTE))
        {
            return Ok(json!({ "needsAttribute": true }));
        }
        self.m_alloc_node(params)
    }

    fn m_alloc_trace(&mut self, params: &Value) -> Result<Value> {
        let ids: Vec<u32> = params
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as u32)).collect())
            .unwrap_or_default();
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if !ids.is_empty() {
            self.push_undo()?;
            let _ = self
                .core
                .call("allocate", json!({ "build": self.build_id, "ids": ids, "mode": ws }))
                .map_err(|e| Error::Other(format!("alloc_trace failed: {e:?}")))?;
            self.refresh_doc_from_core()?;
            if self.fill_default_attribute_choices(&ids) {
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_tree_state()
    }

    fn m_switch_attribute(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let attr_idx = params.get("attribute").and_then(Value::as_u64).unwrap_or(1);
        let attr = match attr_idx {
            1 => pob2_model::Attribute::Str,
            2 => pob2_model::Attribute::Dex,
            _ => pob2_model::Attribute::Int,
        };
        self.push_undo()?;
        self.doc.passives.attribute_choices.insert(id, attr);
        self.sync_doc_to_core()?;
        self.m_get_tree_state()
    }

    fn m_tree_undo(&mut self) -> Result<Value> {
        if let Some(prev_xml) = self.undo_stack.pop() {
            let cur_xml = pob2_model::export_xml(&self.doc);
            self.redo_stack.push(cur_xml);
            self.doc = pob2_model::import(&prev_xml, Some(&self.pack), &ImportOptions::default())
                .map_err(|e| Error::Other(format!("undo import failed: {e}")))?;
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    fn m_tree_redo(&mut self) -> Result<Value> {
        if let Some(next_xml) = self.redo_stack.pop() {
            let cur_xml = pob2_model::export_xml(&self.doc);
            self.undo_stack.push(cur_xml);
            self.doc = pob2_model::import(&next_xml, Some(&self.pack), &ImportOptions::default())
                .map_err(|e| Error::Other(format!("redo import failed: {e}")))?;
            self.sync_doc_to_core()?;
        }
        self.m_get_tree_state()
    }

    fn m_reset_tree(&mut self) -> Result<Value> {
        self.push_undo()?;
        self.doc.passives.nodes.clear();
        self.doc.passives.attribute_choices.clear();
        self.sync_doc_to_core()?;
        self.m_get_tree_state()
    }

    fn refresh_doc_from_core(&mut self) -> Result<()> {
        let xml = self.export_current_xml()?;
        self.doc = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("re-parse after mutation failed: {e}")))?;
        self.unsaved = true;
        self.invalidate_calc();
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Node Power (CAP-09 native multi-threaded Rust sweep -> PoB Redux TreePower)
    // -------------------------------------------------------------------------

    fn m_power_stats(&self) -> Value {
        json!({
            "stats": [
                { "stat": Value::Null, "label": "Offence / Defence" },
                { "stat": "FullDPS", "label": "Full DPS" },
                { "stat": "CombinedDPS", "label": "Combined DPS" },
                { "stat": "TotalEHP", "label": "Effective Hit Pool" },
                { "stat": "Life", "label": "Total Life" },
                { "stat": "EnergyShield", "label": "Energy Shield" },
                { "stat": "Mana", "label": "Total Mana" },
                { "stat": "Spirit", "label": "Spirit" },
                { "stat": "Armour", "label": "Armour" },
                { "stat": "Evasion", "label": "Evasion" },
                { "stat": "Ward", "label": "Runic Ward" },
            ]
        })
    }

    fn m_power_stat_values(&mut self, params: &Value) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mut values = Map::new();
        if let Some(stats) = params.get("stats").and_then(Value::as_array) {
            for s in stats {
                if let Some(k) = s.as_str() {
                    let v = pl.and_then(|m| m.get(k)).cloned().unwrap_or(Value::Null);
                    values.insert(k.to_string(), v);
                }
            }
        }
        Ok(json!({ "values": values }))
    }

    fn m_tree_power(&mut self, params: &Value) -> Result<Value> {
        let t0 = Instant::now();
        let stat = params.get("stat").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let max_depth = params
            .get("maxDepth")
            .and_then(Value::as_f64)
            .map(|d| d.max(1.0) as u32);
        let threads = params
            .get("threads")
            .and_then(Value::as_u64)
            .map(|t| t as usize)
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4));

        let mut req = json!({
            "build": self.build_id,
            "threads": threads,
            "path": true,
            "allocated": true,
            "limit": 5000,
        });
        if let Some(s) = stat {
            req["stat"] = json!(s);
            if s.eq_ignore_ascii_case("FullDPS")
                || s.eq_ignore_ascii_case("FullDotDPS")
                || s.eq_ignore_ascii_case("AllDPS")
            {
                req["fulldps"] = json!(true);
                if let Some(fd) = self.default_fulldps_param() {
                    req["fulldps_groups"] = fd;
                }
            }
        } else {
            // Default Offence / Defence mode: enable FullDPS so minion / multi-skill builds light up!
            req["fulldps"] = json!(true);
            if let Some(fd) = self.default_fulldps_param() {
                req["fulldps_groups"] = fd;
            }
        }
        if let Some(d) = max_depth {
            req["max_depth"] = json!(d);
        }

        // Base stat value for percentage formatting on single-stat Power Report rows.
        let base_stat = if let Some(s) = stat {
            self.ensure_summary()
                .ok()
                .and_then(|sum| {
                    sum["player"]
                        .get(s)
                        .and_then(Value::as_f64)
                        .or_else(|| sum["minion"].get(s).and_then(Value::as_f64))
                })
                .filter(|v| v.is_finite() && *v > 0.0)
        } else {
            None
        };

        // Native multi-threaded CAP-09 Power Report sweep in `pob2-core` (ZERO LuaJIT!)
        let res = self
            .core
            .call("nodepower", req)
            .map_err(|e| Error::Other(format!("pob2-core nodepower failed: {e:?}")))?;

        let mut nodes_map = Map::new();
        let mut report = Vec::new();
        let mut max_single = 0.0f64;
        let mut max_off = 0.0f64;
        let mut max_def = 0.0f64;
        let mut max_off_pp = 0.0f64;
        let mut max_def_pp = 0.0f64;

        let fmt_delta = |val: f64| -> String {
            if stat.is_none() {
                format!("{:+.2}%", val * 100.0)
            } else {
                let raw = if val.abs() >= 1000.0 || (val - val.round()).abs() < 0.05 {
                    format!("{val:+.0}")
                } else {
                    format!("{val:+.1}")
                };
                match base_stat {
                    Some(b) => format!("{raw} ({:+.1}%)", (val / b) * 100.0),
                    None => raw,
                }
            }
        };

        let rows = res.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        for row in &rows {
            let id = row["id"].as_u64().unwrap_or(0);
            let name = row["name"].as_str().unwrap_or("").to_string();
            let dist = row
                .get("path_dist")
                .and_then(Value::as_u64)
                .or_else(|| row.get("dist").and_then(Value::as_u64));
            let allocated = row
                .get("alloc")
                .or_else(|| row.get("allocated"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let ty = row
                .get("type")
                .or_else(|| row.get("kind"))
                .and_then(Value::as_str)
                .map(str::to_string);

            let single = row.get("value").or_else(|| row.get("delta")).and_then(Value::as_f64);
            let off = row.get("offence").and_then(Value::as_f64).or(single);
            let def = row.get("defence").and_then(Value::as_f64);
            let path_total = row
                .get("pathValue")
                .or_else(|| row.get("path_value"))
                .and_then(Value::as_f64)
                .or(single)
                .unwrap_or(0.0);
            let path_power = match dist {
                Some(d) if d > 0 => path_total / d as f64,
                _ => path_total,
            };
            let power = single.or(off).or(def).unwrap_or(0.0);

            if !allocated {
                if let Some(s) = single {
                    max_single = max_single.max(s.max(0.0));
                }
                if let Some(o) = off {
                    max_off = max_off.max(o.max(0.0));
                    if let Some(d) = dist.filter(|&d| d > 0) {
                        max_off_pp = max_off_pp.max(o.max(0.0) / d as f64);
                    }
                }
                if let Some(d_val) = def {
                    max_def = max_def.max(d_val.max(0.0));
                    if let Some(d) = dist.filter(|&d| d > 0) {
                        max_def_pp = max_def_pp.max(d_val.max(0.0) / d as f64);
                    }
                }
            }

            nodes_map.insert(
                id.to_string(),
                json!({
                    "s": single,
                    "o": off,
                    "d": def,
                    "p": path_power,
                    "dist": dist,
                }),
            );

            report.push(json!({
                "id": id,
                "name": name,
                "power": power,
                "powerStr": fmt_delta(power),
                "pathPower": path_power,
                "pathPowerStr": fmt_delta(path_power),
                "allocated": allocated,
                "pathDist": dist,
                "type": ty,
            }));
        }

        let out = json!({
            "stat": stat,
            "label": stat.unwrap_or("Offence / Defence"),
            "nodes": nodes_map,
            "max": {
                "singleStat": max_single,
                "offence": max_off,
                "defence": max_def,
                "offencePerPoint": max_off_pp,
                "defencePerPoint": max_def_pp,
            },
            "report": report,
            "ms": t0.elapsed().as_secs_f64() * 1000.0,
            "rev": self.rev,
        });
        self.last_power = Some(out.clone());
        Ok(out)
    }

    // -------------------------------------------------------------------------
    // Skills & Gems
    // -------------------------------------------------------------------------

    fn gem_pob_color(&self, pack_gem: Option<&pob2_data::model::Gem>, pack_skill: Option<&pob2_data::model::Skill>) -> (&'static str, &'static str) {
        let color_num = pack_skill
            .and_then(|sk| sk.color.map(|c| c.round() as u32))
            .or_else(|| {
                pack_gem.map(|pg| {
                    if pg.req_str >= pg.req_dex && pg.req_str >= pg.req_int && pg.req_str > 0.0 {
                        1
                    } else if pg.req_dex >= pg.req_str && pg.req_dex >= pg.req_int && pg.req_dex > 0.0 {
                        2
                    } else if pg.req_int > 0.0 {
                        3
                    } else {
                        4
                    }
                })
            })
            .unwrap_or(4);
        match color_num {
            1 => ("^xE05050", "R"),
            2 => ("^x46B846", "G"),
            3 => ("^x5A96E8", "B"),
            _ => ("^7", "W"),
        }
    }

    pub(crate) fn m_get_skills(&self) -> Result<Value> {
        let mut socket_groups = Vec::new();
        for (gi, g) in self.doc.groups().iter().enumerate() {
            let group_index = (gi + 1) as u32;
            let mut gems = Vec::new();
            let mut skills = Vec::new();
            for (mi, gem) in g.gems.iter().enumerate() {
                let pack_gem = gem.resolved_gem.as_deref().and_then(|id| self.pack.gem(id));
                let pack_skill = pack_gem
                    .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
                    .or_else(|| gem.skill_id.as_deref().and_then(|sid| self.pack.skill(sid)));
                let (pob_color, socket_colour) = self.gem_pob_color(pack_gem, pack_skill);
                let max_level = pack_gem
                    .map(|pg| pg.natural_max_level.round().max(1.0) as u32)
                    .unwrap_or(if gem.support { 1 } else { 20 });
                gems.push(json!({
                    "index": mi + 1,
                    "nameSpec": gem.name_spec,
                    "name": gem.name_spec,
                    "gemId": gem.gem_id.clone().or_else(|| gem.resolved_gem.clone()),
                    "skillId": gem.skill_id,
                    "level": gem.level,
                    "maxLevel": max_level,
                    "quality": gem.quality,
                    "enabled": gem.enabled,
                    "support": gem.support,
                    "color": pob_color,
                    "socketColour": socket_colour,
                    "count": gem.count,
                    "countable": !gem.support,
                    "corrupted": gem.corrupted,
                    "corruptLevel": gem.corrupt_level.unwrap_or(0),
                    "corruptible": !gem.support,
                    "errMsg": Value::Null,
                    "granted": if matches!(g.origin, pob2_model::GroupOrigin::Item { .. }) { Some("Item") } else { None },
                }));
                if !gem.support {
                    let name_low = gem.name_spec.to_ascii_lowercase();
                    let is_spectre = name_low.contains("spectre")
                        || pack_skill.is_some_and(|sk| self.pack.str(sk.id).to_ascii_lowercase().contains("spectre"));
                    let is_beast = name_low.contains("tame beast") || name_low.contains("companion");
                    let minion_library: Option<&str> = if is_spectre {
                        Some("spectre")
                    } else if is_beast {
                        Some("beast")
                    } else {
                        None
                    };
                    let mut minions_list: Vec<Value> = Vec::new();
                    if is_spectre {
                        for sid in &self.doc.spectres {
                            let label = self
                                .pack
                                .monsters()
                                .spectres
                                .iter()
                                .find(|m| self.pack.str(m.id) == sid)
                                .map(|m| self.pack.str(m.name).to_string())
                                .unwrap_or_else(|| sid.rsplit('/').next().unwrap_or(sid).to_string());
                            minions_list.push(json!({ "id": sid, "name": label }));
                        }
                        if let Some(cur) = &gem.skill_minion {
                            if !self.doc.spectres.iter().any(|s| s == cur) {
                                let label = self
                                    .pack
                                    .monsters()
                                    .spectres
                                    .iter()
                                    .find(|m| self.pack.str(m.id) == cur)
                                    .map(|m| self.pack.str(m.name).to_string())
                                    .unwrap_or_else(|| cur.rsplit('/').next().unwrap_or(cur).to_string());
                                minions_list.push(json!({ "id": cur, "name": label }));
                            }
                        }
                    } else if let Some(sk) = pack_skill {
                        for &mid in &sk.minion_list {
                            let mid_str = self.pack.str(mid);
                            let label = self
                                .pack
                                .monsters()
                                .minions
                                .iter()
                                .find(|m| self.pack.str(m.id) == mid_str)
                                .map(|m| self.pack.str(m.name).to_string())
                                .unwrap_or_else(|| mid_str.to_string());
                            minions_list.push(json!({ "id": mid_str, "name": label }));
                        }
                    }
                    let mut sk_entry = json!({
                        "index": skills.len() + 1,
                        "name": gem.name_spec,
                        "minion": gem.skill_minion,
                    });
                    if let Some(lib) = minion_library {
                        sk_entry["minionLibrary"] = json!(lib);
                    }
                    if !minions_list.is_empty() {
                        sk_entry["minions"] = json!(minions_list);
                    }
                    skills.push(sk_entry);
                }
            }
            let display_label = if !g.label.is_empty() {
                g.label.clone()
            } else {
                g.gems
                    .iter()
                    .find(|x| !x.support)
                    .or_else(|| g.gems.first())
                    .map(|x| x.name_spec.clone())
                    .unwrap_or_else(|| format!("Group {group_index}"))
            };
            let granted_by = match &g.origin {
                pob2_model::GroupOrigin::Item { slot } => json!({
                    "kind": "item",
                    "item": g.source,
                    "node": Value::Null,
                    "slot": slot,
                    "source": g.source.clone().unwrap_or_else(|| slot.clone()),
                }),
                pob2_model::GroupOrigin::Gem => Value::Null,
            };
            socket_groups.push(json!({
                "index": group_index,
                "label": if g.label.is_empty() { Value::Null } else { Value::String(g.label.clone()) },
                "displayLabel": display_label,
                "enabled": g.enabled,
                "includeInFullDPS": g.include_in_full_dps,
                "slot": g.slot,
                "slotEnabled": true,
                "itemSockets": Value::Null,
                "imbued": Value::Null,
                "source": g.source,
                "groupCount": g.group_count,
                "grantedBy": granted_by,
                "mainActiveSkill": g.main_active_skill,
                "gems": gems,
                "skills": skills,
                "isMainSkill": group_index == self.doc.selection.main_socket_group,
            }));
        }

        let skill_sets: Vec<Value> = self
            .doc
            .skill_sets
            .iter()
            .map(|ss| {
                json!({
                    "id": ss.id,
                    "title": ss.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": ss.id == self.doc.selection.active_skill_set,
                })
            })
            .collect();

        Ok(json!({
            "socketGroups": socket_groups,
            "mainSocketGroup": self.doc.selection.main_socket_group,
            "skillSets": skill_sets,
            "activeSkillSet": self.doc.selection.active_skill_set,
            "socketSlots": Value::Null,
        }))
    }

    fn m_select_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.skill_sets.iter().any(|s| s.id == id) && self.doc.selection.active_skill_set != id {
            self.push_undo()?;
            self.doc.selection.active_skill_set = id;
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    fn m_create_skill_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.skill_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Skill Set {next_id}"));
        self.doc.skill_sets.push(pob2_model::SkillSet {
            id: next_id,
            title: Some(title),
            groups: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_skill_set = next_id;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_copy_skill_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_skill_set);
        let Some(src) = self.doc.skill_sets.iter().find(|s| s.id == src_id).cloned() else {
            return self.m_get_skills();
        };
        self.push_undo()?;
        let next_id = self.doc.skill_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let base_title = src.title.clone().unwrap_or_else(|| "Default".into());
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{base_title} (Copy)"));
        let mut copy = src;
        copy.id = next_id;
        copy.title = Some(title);
        self.doc.skill_sets.push(copy);
        self.doc.selection.active_skill_set = next_id;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_rename_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == id) {
                ss.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_skills()
    }

    fn m_delete_skill_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.skill_sets.len() > 1 {
            if let Some(pos) = self.doc.skill_sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.skill_sets.remove(pos);
                if self.doc.selection.active_skill_set == id {
                    self.doc.selection.active_skill_set = self.doc.skill_sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        self.m_get_skills()
    }

    fn m_set_main_skill(&mut self, params: &Value) -> Result<Value> {
        let idx = if let Some(i) = params.get("index").and_then(Value::as_u64) {
            i as u32
        } else if let Some(name) = params.get("skill").and_then(Value::as_str) {
            let needle = name.to_ascii_lowercase();
            self.doc
                .groups()
                .iter()
                .position(|g| {
                    g.label.to_ascii_lowercase().contains(&needle)
                        || g.gems.iter().any(|x| x.name_spec.to_ascii_lowercase().contains(&needle))
                })
                .map(|i| (i + 1) as u32)
                .unwrap_or(1)
        } else {
            1
        };
        self.doc.selection.main_socket_group = idx;
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_set_main_skill_options(&mut self, params: &Value) -> Result<Value> {
        let gidx = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(gidx.saturating_sub(1)) {
                if let Some(m) = params.get("mainActiveSkill").and_then(Value::as_u64) {
                    g.main_active_skill = m as u32;
                }
                if let Some(minion) = params.get("minionId").and_then(Value::as_str) {
                    if let Some(gem) = g.gems.iter_mut().find(|x| !x.support) {
                        gem.skill_minion = Some(minion.to_string());
                    }
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_set_socket_group(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(idx.saturating_sub(1)) {
                if let Some(v) = params.get("enabled").and_then(Value::as_bool) {
                    g.enabled = v;
                }
                if let Some(v) = params.get("includeInFullDPS").and_then(Value::as_bool) {
                    g.include_in_full_dps = v;
                }
                if let Some(v) = params.get("label").and_then(Value::as_str) {
                    g.label = v.to_string();
                }
                if let Some(v) = params.get("mainActiveSkill").and_then(Value::as_u64) {
                    g.main_active_skill = v as u32;
                }
                if let Some(v) = params.get("groupCount").and_then(Value::as_u64) {
                    g.group_count = Some(v.max(1) as u32);
                }
                if let Some(v) = params.get("slot").and_then(Value::as_str) {
                    g.slot = if v.is_empty() { None } else { Some(v.to_string()) };
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_set_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mi = params.get("gemIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(gem) = ss.groups.get_mut(gi.saturating_sub(1)).and_then(|g| g.gems.get_mut(mi.saturating_sub(1))) {
                if let Some(v) = params.get("level").and_then(Value::as_u64) {
                    gem.level = v as u32;
                }
                if let Some(v) = params.get("quality").and_then(Value::as_u64) {
                    gem.quality = v as u32;
                }
                if let Some(v) = params.get("enabled").and_then(Value::as_bool) {
                    gem.enabled = v;
                }
                if let Some(v) = params.get("count").and_then(Value::as_u64) {
                    gem.count = v.max(1) as u32;
                }
                if let Some(v) = params.get("corrupted").and_then(Value::as_bool) {
                    gem.corrupted = v;
                }
                if let Some(v) = params.get("corruptLevel").and_then(Value::as_i64) {
                    gem.corrupt_level = Some(v as i32);
                }
                if let Some(v) = params.get("enableGlobal1").and_then(Value::as_bool) {
                    gem.enable_global1 = v;
                }
                if let Some(v) = params.get("enableGlobal2").and_then(Value::as_bool) {
                    gem.enable_global2 = v;
                }
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_move_socket_group(&mut self, params: &Value) -> Result<Value> {
        let from = params.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
        let to = params.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
        if from >= 1 && to >= 1 && from != to {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if from <= ss.groups.len() && to <= ss.groups.len() {
                    let item = ss.groups.remove(from - 1);
                    ss.groups.insert(to - 1, item);
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    fn m_move_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let from = params.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
        let to = params.get("to").and_then(Value::as_u64).unwrap_or(0) as usize;
        if from >= 1 && to >= 1 && from != to {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                    if from <= g.gems.len() && to <= g.gems.len() {
                        let item = g.gems.remove(from - 1);
                        g.gems.insert(to - 1, item);
                    }
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    /// Map a UI Skills sort/optimize field (`FullDPS`, `CombinedDPS`, `TotalDot`, `TotalEHP`, …)
    /// to the exact `pob2-calc` `StatSelector` string for `group_index`.
    fn skill_stat_selector(&self, field: &str, group_index: u32) -> String {
        let is_minion_group = self
            .doc
            .groups()
            .get(group_index.saturating_sub(1) as usize)
            .is_some_and(|g| {
                g.gems.iter().any(|x| {
                    if x.support {
                        return false;
                    }
                    let nl = x.name_spec.to_ascii_lowercase();
                    if nl.contains("spectre") || nl.contains("skeleton") || nl.contains("zombie") || nl.contains("minion") {
                        return true;
                    }
                    x.resolved_gem
                        .as_deref()
                        .and_then(|id| self.pack.gem(id))
                        .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
                        .is_some_and(|sk| !sk.minion_list.is_empty())
                })
            });
        match field {
            "FullDPS" => "FullDPS".into(),
            "CombinedDPS" | "AllDPS" => "AllDPS".into(),
            "TotalDot" | "TotalDotDPS" => {
                if is_minion_group {
                    "FullDotDPS".into()
                } else {
                    "TotalDotDPS".into()
                }
            }
            "TotalEHP" | "Life" | "EnergyShield" | "IL" | "FullDotDPS" => field.into(),
            "TotalDPS" | "AverageDamage" | "AverageHit" | "IgniteDPS" | "BleedDPS" | "TotalPoisonDPS" => {
                let key = if field == "AverageDamage" { "AverageHit" } else { field };
                if is_minion_group {
                    format!("Minion.{key}")
                } else {
                    key.into()
                }
            }
            other => other.into(),
        }
    }

    fn current_skills_sort_field(&self) -> String {
        self.skills_options
            .get("sortGemsByDPSField")
            .and_then(Value::as_str)
            .unwrap_or("FullDPS")
            .to_string()
    }

    fn ensure_support_dps(&mut self, group_index: u32, field: &str) -> Result<SupportDpsCache> {
        let cache_key = (self.rev, group_index, field.to_string());
        if let Some(cached) = self.support_dps_cache.get(&cache_key) {
            return Ok(cached.clone());
        }
        let selector = self.skill_stat_selector(field, group_index);
        let mut req = json!({
            "build": self.build_id,
            "kind": "support",
            "group": group_index,
            "main": group_index,
            "stat": selector,
            "stats": [selector],
            "limit": 2000,
            "scorecard": false,
            "fulldps": true,
        });
        if let Some(fd) = self.default_fulldps_param() {
            req["fulldps_groups"] = fd;
        }
        let res = self.core.call("upgrade", req);
        let mut base_dps = 0.0_f64;
        let mut scores = HashMap::new();
        let mut valid_names = std::collections::HashSet::new();
        // Already-socketed supports in this group are valid too
        if let Some(g) = self.doc.groups().get(group_index.saturating_sub(1) as usize) {
            for gem in &g.gems {
                if gem.support {
                    valid_names.insert(gem.name_spec.to_ascii_lowercase());
                }
            }
        }
        if let Ok(r) = res {
            if let Some(rows) = r.get("rows").and_then(Value::as_array) {
                for row in rows {
                    let name = row
                        .get("label")
                        .and_then(Value::as_str)
                        .or_else(|| row.get("id").and_then(Value::as_str))
                        .unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let low = name.to_ascii_lowercase();
                    valid_names.insert(low.clone());
                    if base_dps == 0.0 {
                        if let Some(b) = row.get("before").and_then(|o| o.get(&selector)).and_then(Value::as_f64) {
                            base_dps = b;
                        }
                    }
                    let delta = row
                        .get("delta")
                        .and_then(|o| o.get(&selector))
                        .and_then(Value::as_f64)
                        .or_else(|| row.get("value").and_then(Value::as_f64))
                        .unwrap_or(0.0);
                    let after = row
                        .get("after")
                        .and_then(|o| o.get(&selector))
                        .and_then(Value::as_f64)
                        .unwrap_or(base_dps + delta);
                    scores.insert(low, (after, delta));
                }
            }
        }
        let entry = SupportDpsCache { base_dps, scores, valid_names };
        self.support_dps_cache.insert(cache_key, entry.clone());
        Ok(entry)
    }

    fn m_gem_dps_candidates(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as u32;
        let field = self.current_skills_sort_field();
        let cache = self.ensure_support_dps(gi, &field)?;
        let gem_ids: Vec<&str> = self
            .pack
            .skills()
            .gems
            .iter()
            .filter(|g| g.support && cache.valid_names.contains(&self.pack.str(g.name).to_ascii_lowercase()))
            .map(|g| self.pack.str(g.id))
            .collect();
        Ok(json!({
            "cached": true,
            "field": field,
            "baseDps": cache.base_dps,
            "scored": cache.scores.len(),
            "gemIds": gem_ids,
        }))
    }

    fn m_gem_toggle_dps(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as u32;
        let field = self.current_skills_sort_field();
        let selector = self.skill_stat_selector(&field, gi);
        let fulldps_groups = self.default_fulldps_param();
        let summary = self.ensure_summary()?;
        let group_opt = self.doc.groups().get(gi.saturating_sub(1) as usize);
        let gem_count = group_opt.map(|g| g.gems.len()).unwrap_or(0);

        let mut query_stats = vec![
            selector.clone(),
            "FullDPS".to_string(),
            "FullDotDPS".to_string(),
            "AllDPS".to_string(),
            "IL".to_string(),
            "TotalEHP".to_string(),
        ];
        query_stats.sort();
        query_stats.dedup();

        let base = if selector == "FullDPS" {
            summary["player"].get("FullDPS").and_then(Value::as_f64).unwrap_or(0.0)
        } else if let Some(mk) = selector.strip_prefix("Minion.") {
            summary["minion"].get(mk).and_then(Value::as_f64).unwrap_or(0.0)
        } else {
            let p = summary["player"].get(&selector).and_then(Value::as_f64).unwrap_or(0.0);
            let m = summary["minion"].get(&selector).and_then(Value::as_f64).unwrap_or(0.0);
            if p > 0.0 { p } else { m }
        };

        let mut gems = Vec::new();
        for idx in 1..=gem_count {
            let enabled = self
                .doc
                .groups()
                .get(gi.saturating_sub(1) as usize)
                .and_then(|g| g.gems.get(idx - 1))
                .map(|g| g.enabled)
                .unwrap_or(false);
            let toggled = !enabled;
            let edit = json!({ "kind": "set_gem", "group": gi, "index": idx, "enabled": toggled });
            let mut wreq = json!({
                "build": self.build_id,
                "main": gi,
                "edits": [edit],
                "stats": query_stats,
                "fulldps": true,
                "scorecard": false,
            });
            if let Some(ref fd) = fulldps_groups {
                wreq["fulldps_groups"] = fd.clone();
            }
            let worth = self
                .core
                .call("whatif", wreq)
                .ok()
                .and_then(|r| {
                    let delta = r.get("delta")?;
                    let pick = |k: &str| delta.get(k).and_then(Value::as_f64).filter(|v| v.abs() > 1e-6);
                    let d = pick(&selector).or_else(|| {
                        if field == "CombinedDPS" {
                            let sum = delta.get("AllDPS").and_then(Value::as_f64).unwrap_or(0.0)
                                + delta.get("IL").and_then(Value::as_f64).unwrap_or(0.0);
                            (sum.abs() > 1e-6).then_some(sum)
                        } else if field == "TotalDot" || field == "TotalDotDPS" {
                            pick("FullDotDPS").or_else(|| pick("IL"))
                        } else {
                            None
                        }
                    });
                    d.map(|v| if enabled { -v } else { v })
                })
                .unwrap_or(0.0);
            gems.push(json!({ "index": idx, "worth": worth }));
        }
        Ok(json!({ "field": field, "base": base, "gems": gems, "rev": self.rev }))
    }

    fn m_copy_socket_group(&self, params: &Value) -> Result<Value> {
        let gi = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mut lines = Vec::new();
        if let Some(g) = self.doc.groups().get(gi.saturating_sub(1)) {
            if !g.label.is_empty() {
                lines.push(format!("# {}", g.label));
            }
            for gem in &g.gems {
                lines.push(format!("{} {}/{}", gem.name_spec, gem.level, gem.quality));
            }
        }
        Ok(json!({ "text": lines.join("\n") }))
    }

    fn m_paste_socket_group(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let mut label = String::new();
        let mut gems = Vec::new();
        for raw_line in text.lines() {
            let l = raw_line.trim();
            if l.is_empty() {
                continue;
            }
            if let Some(lbl) = l.strip_prefix('#') {
                label = lbl.trim().to_string();
                continue;
            }
            let (name_part, level, quality) = if let Some((n, lq)) = l.rsplit_once(' ') {
                if let Some((lv, q)) = lq.split_once('/') {
                    if let (Ok(lv), Ok(q)) = (lv.parse::<u32>(), q.parse::<u32>()) {
                        (n.trim(), lv, q)
                    } else {
                        (l, 20, 0)
                    }
                } else {
                    (l, 20, 0)
                }
            } else {
                (l, 20, 0)
            };
            let pack_gem = self.pack.skills().gems.iter().find(|g| self.pack.str(g.name).eq_ignore_ascii_case(name_part));
            let support = pack_gem.map(|g| g.support).unwrap_or(false);
            gems.push(pob2_model::GemInstance {
                name_spec: pack_gem.map(|g| self.pack.str(g.name).to_string()).unwrap_or_else(|| name_part.to_string()),
                gem_id: pack_gem.map(|g| self.pack.str(g.id).to_string()),
                variant_id: pack_gem.map(|g| self.pack.str(g.variant_id).to_string()),
                skill_id: pack_gem.map(|g| self.pack.str(g.granted_effect_id).to_string()),
                resolved_gem: pack_gem.map(|g| self.pack.str(g.id).to_string()),
                res: pob2_model::Res::from_bool(pack_gem.is_some()),
                support,
                level: if support { 1 } else { level },
                quality,
                enabled: true,
                enable_global1: true,
                enable_global2: true,
                count: 1,
                corrupted: false,
                corrupt_level: None,
                skill_minion: None,
                minion_res: pob2_model::Res::Unchecked,
                reservation: None,
                xml_extra: BTreeMap::new(),
            });
        }
        if !gems.is_empty() {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                ss.groups.push(pob2_model::SocketGroup {
                    label,
                    enabled: true,
                    include_in_full_dps: false,
                    group_count: None,
                    slot: None,
                    source: None,
                    origin: pob2_model::GroupOrigin::Gem,
                    innate_slot: None,
                    set1: true,
                    set2: true,
                    main_active_skill: 1,
                    main_active_skill_calcs: 1,
                    gems,
                    xml_extra: BTreeMap::new(),
                });
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    fn m_add_socket_group(&mut self, params: &Value) -> Result<Value> {
        let label = params.get("label").and_then(Value::as_str).unwrap_or("").to_string();
        self.push_undo()?;
        let new_idx = if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            ss.groups.push(pob2_model::SocketGroup {
                label,
                enabled: true,
                include_in_full_dps: false,
                group_count: None,
                slot: None,
                source: None,
                origin: pob2_model::GroupOrigin::Gem,
                innate_slot: None,
                set1: true,
                set2: true,
                main_active_skill: 1,
                main_active_skill_calcs: 1,
                gems: Vec::new(),
                xml_extra: BTreeMap::new(),
            });
            ss.groups.len()
        } else {
            1
        };
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "groupIndex": new_idx }))
    }

    fn m_remove_socket_group(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if idx <= ss.groups.len() {
                    ss.groups.remove(idx - 1);
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    fn m_add_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let gem_id = req_str(params, "gemId")?;
        let pack = self.pack.clone();
        let pack_gem = pack.gem(gem_id);
        let name_spec = pack_gem.map(|g| pack.str(g.name).to_string()).unwrap_or_else(|| gem_id.to_string());
        let support = pack_gem.map(|g| g.support).unwrap_or(false);
        let level = params.get("level").and_then(Value::as_u64).unwrap_or(if support { 1 } else { 20 }) as u32;
        let quality = params.get("quality").and_then(Value::as_u64).unwrap_or(0) as u32;
        let variant_id = pack_gem.map(|x| pack.str(x.variant_id).to_string());
        let skill_id = pack_gem.map(|x| pack.str(x.granted_effect_id).to_string());
        let resolved_gem = pack_gem.map(|x| pack.str(x.id).to_string());
        let found = pack_gem.is_some();
        self.push_undo()?;
        if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
            if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                g.gems.push(pob2_model::GemInstance {
                    name_spec,
                    gem_id: Some(gem_id.to_string()),
                    variant_id,
                    skill_id,
                    resolved_gem,
                    res: pob2_model::Res::from_bool(found),
                    support,
                    level,
                    quality,
                    enabled: true,
                    enable_global1: true,
                    enable_global2: true,
                    count: 1,
                    corrupted: false,
                    corrupt_level: None,
                    skill_minion: None,
                    minion_res: pob2_model::Res::Unchecked,
                    reservation: None,
                    xml_extra: BTreeMap::new(),
                });
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    fn m_remove_gem(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
        let mi = params.get("gemIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
        if mi >= 1 {
            self.push_undo()?;
            if let Some(ss) = self.doc.skill_sets.iter_mut().find(|s| s.id == self.doc.selection.active_skill_set) {
                if let Some(g) = ss.groups.get_mut(gi.saturating_sub(1)) {
                    if mi <= g.gems.len() {
                        g.gems.remove(mi - 1);
                    }
                }
            }
            self.sync_doc_to_core()?;
        }
        self.m_get_skills()
    }

    fn m_gem_search(&mut self, params: &Value) -> Result<Value> {
        let q = params.get("query").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let group_index = params.get("groupIndex").and_then(Value::as_u64).map(|x| x as u32);
        let only_supports = params.get("onlySupports").and_then(Value::as_bool).unwrap_or(false);
        let sort_by_dps = params.get("sortByDps").and_then(Value::as_bool).unwrap_or(false);
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;

        let show_support_types = self
            .skills_options
            .get("showSupportGemTypes")
            .and_then(Value::as_str)
            .unwrap_or("ALL")
            .to_string();
        let show_legacy = self
            .skills_options
            .get("showLegacyGems")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sort_field = self.current_skills_sort_field();

        // Check if the target group already has an active skill (so support eligibility & DPS scoring apply).
        let group_has_active = group_index.is_some_and(|gi| {
            self.doc
                .groups()
                .get(gi.saturating_sub(1) as usize)
                .is_some_and(|g| g.gems.iter().any(|x| !x.support))
        });

        let dps_cache = if let Some(gi) = group_index {
            if group_has_active && (sort_by_dps || only_supports) {
                self.ensure_support_dps(gi, &sort_field).ok()
            } else {
                self.support_dps_cache
                    .get(&(self.rev, gi, sort_field.clone()))
                    .cloned()
            }
        } else {
            None
        };

        // Already-socketed gem names in this group so we don't suggest duplicates at the top.
        let already_socketed: std::collections::HashSet<String> = group_index
            .and_then(|gi| self.doc.groups().get(gi.saturating_sub(1) as usize))
            .map(|g| g.gems.iter().map(|x| x.name_spec.to_ascii_lowercase()).collect())
            .unwrap_or_default();

        let mut scored_rows: Vec<(u8, f64, String, Value)> = Vec::new();
        for g in &self.pack.skills().gems {
            if only_supports && !g.support {
                continue;
            }
            let name = self.pack.str(g.name);
            let pack_skill = self.pack.skill(self.pack.str(g.granted_effect_id));
            let legacy = pack_skill.is_some_and(|sk| sk.hidden)
                || g.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("legacy"));
            if legacy && !show_legacy {
                continue;
            }
            let gem_type = self.pack.opt_str(g.gem_type);
            let tags_str = self.pack.opt_str(g.tag_string).map(str::to_string).or_else(|| {
                if g.tags.is_empty() {
                    None
                } else {
                    Some(g.tags.iter().map(|&t| self.pack.str(t)).collect::<Vec<_>>().join(", "))
                }
            });
            let family = if g.gem_family.is_empty() {
                None
            } else {
                Some(g.gem_family.iter().map(|&f| self.pack.str(f)).collect::<Vec<_>>().join(", "))
            };
            let is_lineage = g.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("lineage"))
                || tags_str.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("lineage"))
                || gem_type.is_some_and(|s| s.to_ascii_lowercase().contains("lineage"));
            if g.support {
                match show_support_types.as_str() {
                    "LINEAGE" if !is_lineage => continue,
                    "NORMAL" if is_lineage => continue,
                    _ => {}
                }
            }
            if !q.is_empty() {
                let hay_name = name.to_ascii_lowercase();
                let hay_tags = tags_str.as_deref().unwrap_or("").to_ascii_lowercase();
                let hay_fam = family.as_deref().unwrap_or("").to_ascii_lowercase();
                let hay_type = gem_type.unwrap_or("").to_ascii_lowercase();
                if !hay_name.contains(&q)
                    && !hay_tags.contains(&q)
                    && !hay_fam.contains(&q)
                    && !hay_type.contains(&q)
                {
                    continue;
                }
            }

            let name_low = name.to_ascii_lowercase();
            let valid = if g.support {
                if let Some(ref cache) = dps_cache {
                    cache.valid_names.contains(&name_low)
                } else {
                    true
                }
            } else {
                true
            };
            let (dps, dps_diff) = if g.support {
                dps_cache
                    .as_ref()
                    .and_then(|c| c.scores.get(&name_low).copied())
                    .map(|(after, delta)| (Some(after), Some(delta)))
                    .unwrap_or((None, None))
            } else {
                (None, None)
            };

            let (pob_color, _) = self.gem_pob_color(Some(g), pack_skill);
            let max_level = g.natural_max_level.round().max(1.0) as u32;
            let tier = (g.tier > 0.0).then_some(g.tier.round() as u32);
            let mut row = json!({
                "gemId": self.pack.str(g.id),
                "name": name,
                "support": g.support,
                "valid": valid,
                "color": pob_color,
                "tags": tags_str,
                "family": family,
                "gemType": gem_type,
                "maxLevel": max_level,
                "tier": tier,
                "legacy": legacy,
            });
            if let Some(d) = dps {
                row["dps"] = json!(d);
            }
            if let Some(dd) = dps_diff {
                row["dpsDiff"] = json!(dd);
            }

            // Sort bucket:
            // 0 = valid unsocketed support with DPS score (when sort_by_dps & group has active skill)
            // 1 = valid support / active gem
            // 2 = already socketed in group
            // 3 = incompatible support
            let bucket = if sort_by_dps && group_has_active {
                if !valid {
                    3
                } else if already_socketed.contains(&name_low) {
                    2
                } else if g.support && dps_diff.is_some() {
                    0
                } else {
                    1
                }
            } else if !valid {
                3
            } else if group_has_active && !g.support && q.is_empty() {
                // When adding to a group that already has an active skill, show supports first
                2
            } else {
                1
            };
            let sort_score = dps_diff.unwrap_or(f64::NEG_INFINITY);
            scored_rows.push((bucket, sort_score, name.to_string(), row));
        }

        scored_rows.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| {
                    if a.0 == 0 {
                        b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.2.cmp(&b.2))
        });

        let total = scored_rows.len();
        let truncated = total > limit;
        let rows: Vec<Value> = scored_rows.into_iter().take(limit).map(|(_, _, _, r)| r).collect();
        let base_dps = dps_cache.map(|c| json!(c.base_dps)).unwrap_or(Value::Null);
        Ok(json!({
            "gems": rows,
            "total": total,
            "truncated": truncated,
            "baseDps": base_dps,
            "field": sort_field,
        }))
    }

    fn m_gem_names(&self) -> Value {
        let gems: Vec<Value> = self
            .pack
            .skills()
            .gems
            .iter()
            .map(|g| {
                json!({
                    "name": self.pack.str(g.name),
                    "gemId": self.pack.str(g.id),
                    "kind": if g.support { "support" } else { "skill" },
                })
            })
            .collect();
        json!({ "gems": gems })
    }

    fn m_gem_tooltip(&mut self, params: &Value) -> Result<Value> {
        let group_index = params.get("groupIndex").and_then(Value::as_u64).map(|x| x as u32);
        let gem_index = params.get("gemIndex").and_then(Value::as_u64).map(|x| x as usize);
        let compare = params.get("compare").and_then(Value::as_bool).unwrap_or(false);

        let (name, gem_id_opt, skill_id_opt, level, quality, enabled_opt, is_socketed) =
            if let Some(gid) = params.get("gemId").and_then(Value::as_str) {
                let pg = self.pack.gem(gid);
                let nm = pg.map(|g| self.pack.str(g.name).to_string()).unwrap_or_else(|| gid.to_string());
                let sup = pg.map(|g| g.support).unwrap_or(false);
                let lvl = params
                    .get("level")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .unwrap_or(if sup { 1 } else { 20 });
                let qual = self
                    .skills_options
                    .get("defaultGemQuality")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                (
                    nm,
                    Some(gid.to_string()),
                    pg.map(|g| self.pack.str(g.granted_effect_id).to_string()),
                    lvl,
                    qual,
                    None,
                    false,
                )
            } else {
                let gi = group_index.unwrap_or(1) as usize;
                let mi = gem_index.unwrap_or(1);
                if let Some(gem) = self
                    .doc
                    .groups()
                    .get(gi.saturating_sub(1))
                    .and_then(|g| g.gems.get(mi.saturating_sub(1)))
                {
                    (
                        gem.name_spec.clone(),
                        gem.resolved_gem.clone().or_else(|| gem.gem_id.clone()),
                        gem.skill_id.clone(),
                        gem.level,
                        gem.quality,
                        Some(gem.enabled),
                        true,
                    )
                } else {
                    ("Gem".into(), None, None, 1, 0, None, false)
                }
            };

        let pack_gem = gem_id_opt.as_deref().and_then(|id| self.pack.gem(id));
        let pack_skill = pack_gem
            .and_then(|pg| self.pack.skill(self.pack.str(pg.granted_effect_id)))
            .or_else(|| skill_id_opt.as_deref().and_then(|sid| self.pack.skill(sid)));
        let (pob_color, _) = self.gem_pob_color(pack_gem, pack_skill);

        let mut lines: Vec<Value> = Vec::new();
        // Title block (before first sep: true)
        lines.push(json!({
            "size": 20,
            "text": format!("{pob_color}{name}"),
            "center": true,
            "sep": false,
            "font": "FONTIN SC",
        }));
        lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));

        // Tags & Kind
        if let Some(pg) = pack_gem {
            if let Some(ts) = self.pack.opt_str(pg.tag_string) {
                lines.push(json!({ "size": 14, "text": format!("^8{ts}"), "center": true, "sep": false, "font": "FONTIN" }));
            }
            let max_lvl = pg.natural_max_level.round().max(1.0) as u32;
            let tier_txt = if pg.tier > 0.0 { format!("  ·  Tier {}", pg.tier.round() as u32) } else { String::new() };
            lines.push(json!({
                "size": 14,
                "text": format!("^8Level: ^7{level} (Max {max_lvl})  ·  ^8Quality: ^7+{quality}%{tier_txt}"),
                "center": true,
                "sep": false,
                "font": "FONTIN",
            }));
            // Requirements
            let mut reqs = Vec::new();
            if pg.req_str > 0.0 {
                reqs.push(format!("^xE05050Str {:.0}", pg.req_str));
            }
            if pg.req_dex > 0.0 {
                reqs.push(format!("^x46B846Dex {:.0}", pg.req_dex));
            }
            if pg.req_int > 0.0 {
                reqs.push(format!("^x5A96E8Int {:.0}", pg.req_int));
            }
            if !reqs.is_empty() {
                lines.push(json!({
                    "size": 14,
                    "text": format!("^8Requirements: {}", reqs.join("^8, ")),
                    "center": true,
                    "sep": false,
                    "font": "FONTIN",
                }));
            }
        } else {
            lines.push(json!({
                "size": 14,
                "text": format!("^8Level: ^7{level}  ·  ^8Quality: ^7+{quality}%"),
                "center": true,
                "sep": false,
                "font": "FONTIN",
            }));
        }

        // Skill detail info (cast time, multipliers, description)
        if let Some(sk) = pack_skill {
            let sid = self.pack.str(sk.id);
            if let Some(ct) = sk.cast_time.filter(|&c| c > 0.0) {
                lines.push(json!({
                    "size": 14,
                    "text": format!("^8Cast Time: ^7{ct:.2} sec"),
                    "center": true,
                    "sep": false,
                    "font": "FONTIN",
                }));
            }
            if let Ok(Some(det)) = self.pack.skill_detail(sid) {
                let syms = self.pack.symbols();
                let det_json = det.to_json(syms);
                // Cost / Reservation / Mana multiplier from level row (levels can be an Array or Object in the pack)
                let lvl_row = match det_json.get("levels") {
                    Some(Value::Object(lvls)) => lvls.get(&level.to_string()).or_else(|| lvls.get("1")),
                    Some(Value::Array(arr)) => arr.get(level.saturating_sub(1) as usize).or_else(|| arr.first()),
                    _ => None,
                };
                if let Some(r) = lvl_row.and_then(Value::as_object) {
                    if let Some(mm) = r.get("manaMultiplier").and_then(Value::as_f64).filter(|&v| v.abs() > 1e-6) {
                        let pct = 100.0 + mm;
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Cost & Reservation Multiplier: ^7{pct:.0}%"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                    if let Some(sp) = r.get("spiritReservationFlat").and_then(Value::as_f64).filter(|&v| v > 0.0) {
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Spirit Reservation: ^xF5D076{sp:.0}"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                    if let Some(cd) = r.get("cooldown").and_then(Value::as_f64).filter(|&v| v > 0.0) {
                        lines.push(json!({
                            "size": 14,
                            "text": format!("^8Cooldown Time: ^7{cd:.2} sec"),
                            "center": true,
                            "sep": false,
                            "font": "FONTIN",
                        }));
                    }
                }
                if let Some(desc) = det_json.get("description").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
                    lines.push(json!({
                        "size": 14,
                        "text": format!("^x1AA29B{desc}"),
                        "center": true,
                        "sep": false,
                        "font": "FONTIN",
                    }));
                }
                if let Some(stats) = det_json
                    .get("statSets")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|ss| ss.get("statDescriptionScope").or_else(|| ss.get("label")))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != name)
                {
                    lines.push(json!({
                        "size": 13,
                        "text": format!("^8{stats}"),
                        "center": true,
                        "sep": false,
                        "font": Value::Null,
                    }));
                }
            }
        }

        // Live stat diff when hovering a socketed gem (`compare: true`) OR a candidate support gem in the picker
        if compare {
            if let Some(gi) = group_index {
                let fulldps_groups = self.default_fulldps_param();
                let edit_and_label: Option<(Value, String)> = if is_socketed {
                    let mi = gem_index.unwrap_or(1);
                    let enabled = enabled_opt.unwrap_or(true);
                    let lbl = if enabled { "Disabling this gem:" } else { "Enabling this gem:" };
                    Some((
                        json!({ "kind": "set_gem", "group": gi, "index": mi, "enabled": !enabled }),
                        lbl.to_string(),
                    ))
                } else if pack_gem.is_some_and(|pg| pg.support) {
                    Some((
                        json!({ "kind": "add_support", "group": gi, "gem": name }),
                        "Adding this support:".to_string(),
                    ))
                } else {
                    None
                };
                if let Some((edit, header_lbl)) = edit_and_label {
                    let mut wreq = json!({
                        "build": self.build_id,
                        "main": gi,
                        "edits": [edit],
                        "stats": ["FullDPS", "FullDotDPS", "AllDPS", "IL", "TotalEHP", "SpiritUnreserved", "ManaCost"],
                        "fulldps": true,
                        "scorecard": true,
                    });
                    if let Some(fd) = fulldps_groups {
                        wreq["fulldps_groups"] = fd;
                    }
                    if let Ok(res) = self.core.call("whatif", wreq) {
                        let mut diff_lines = Vec::new();
                        let mut changes = 0usize;
                        append_whatif_lines(&res, &mut diff_lines, &mut changes);
                        if !diff_lines.is_empty() {
                            lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
                            lines.push(json!({
                                "size": 13,
                                "text": format!("^8{header_lbl}"),
                                "center": false,
                                "sep": false,
                                "font": Value::Null,
                            }));
                            lines.extend(diff_lines);
                        }
                    }
                }
            }
        }

        Ok(json!({
            "lines": lines,
            "header": "GEM",
            "runic": false,
            "uniqueGem": false,
        }))
    }

    // -------------------------------------------------------------------------
    // Items & Equipment
    // -------------------------------------------------------------------------

    fn equipped_map(&self) -> HashMap<u32, String> {
        let mut out = HashMap::new();
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id != 0 {
                    out.insert(sl.item_id, sl.name.clone());
                }
            }
        }
        for (&nid, &iid) in &self.doc.passives.jewel_sockets {
            out.insert(iid, format!("Jewel {nid}"));
        }
        out
    }

    fn m_list_slots(&self) -> Value {
        let active_set = self.doc.active_item_set();
        let use_second = self.doc.selection.use_second_weapon_set;
        let mut slots = Vec::new();
        for &(slot_name, label, ws) in POE2_SLOT_ORDER {
            let item_id = active_set.and_then(|s| s.slot(slot_name)).unwrap_or(0);
            let item = (item_id != 0).then(|| self.doc.items.get(&item_id)).flatten();
            let inactive = match ws {
                Some(1) => use_second,
                Some(2) => !use_second,
                _ => false,
            };
            let is_active_slot = slot_name.starts_with("Flask") || slot_name.starts_with("Charm");
            let slot_active = active_set
                .and_then(|s| s.slots.iter().find(|sl| sl.name == slot_name))
                .and_then(|sl| sl.xml_extra.get("active"))
                .map(|v| v == "true")
                .unwrap_or(false);
            slots.push(json!({
                "slot": slot_name,
                "label": label,
                "itemId": item_id,
                "itemName": item.map(|i| i.display_name()),
                "itemRarity": item.map(|i| i.rarity.as_str()),
                "nodeId": Value::Null,
                "weaponSet": ws,
                "shown": true,
                "inactive": inactive,
                "active": if is_active_slot { Value::Bool(slot_active) } else { Value::Null },
            }));
        }
        // Emit ALL allocated jewel sockets (both occupied and empty) so users can socket jewels in ItemsView,
        // including ascendancy notables containing a jewel socket (e.g. Lich's Crystalline Phylactery).
        let mut jewel_nodes: Vec<u32> = self.doc.passives.jewel_sockets.keys().copied().collect();
        let active_tree = self.active_tree();
        if let Some(tree) = active_tree {
            for &nid in self.doc.passives.nodes.keys() {
                if tree
                    .node(nid)
                    .is_some_and(|n| n.kind == NodeKind::JewelSocket || n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                    && !jewel_nodes.contains(&nid)
                {
                    jewel_nodes.push(nid);
                }
            }
        }
        jewel_nodes.sort_unstable();
        for nid in jewel_nodes {
            let iid = self.doc.passives.jewel_sockets.get(&nid).copied().unwrap_or(0);
            let item = (iid != 0).then(|| self.doc.items.get(&iid)).flatten();
            let label = active_tree
                .and_then(|t| t.node(nid))
                .filter(|n| n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                .map(|n| format!("Jewel ({})", self.pack.str(n.name)))
                .unwrap_or_else(|| format!("Jewel Socket ({nid})"));
            slots.push(json!({
                "slot": format!("Jewel {nid}"),
                "label": label,
                "itemId": iid,
                "itemName": item.map(|i| i.display_name()),
                "itemRarity": item.map(|i| i.rarity.as_str()),
                "nodeId": nid,
                "weaponSet": Value::Null,
                "shown": true,
                "inactive": false,
                "active": Value::Null,
            }));
        }
        json!({
            "slots": slots,
            "activeItemSet": self.doc.selection.active_item_set,
            "useSecondWeaponSet": use_second,
        })
    }

    fn compatible_slots_for_item(&self, item: &pob2_model::Item, equipped_slot: Option<&str>) -> Vec<String> {
        let ty = self
            .pack
            .base(&item.base_name)
            .map(|b| self.pack.str(b.item_type).to_ascii_lowercase())
            .unwrap_or_default();
        let mut out: Vec<String> = match ty.as_str() {
            "helmet" => vec!["Helmet".into()],
            "body armour" => vec!["Body Armour".into()],
            "gloves" => vec!["Gloves".into()],
            "boots" => vec!["Boots".into()],
            "amulet" => vec!["Amulet".into()],
            "ring" => vec!["Ring 1".into(), "Ring 2".into()],
            "belt" => vec!["Belt".into()],
            "shield" | "tower shield" | "targe" | "crest shield" | "focus" | "buckler" | "quiver" => {
                vec!["Weapon 2".into(), "Weapon 2 Swap".into()]
            }
            "flask" => {
                if item.base_name.to_ascii_lowercase().contains("mana") {
                    vec!["Flask 2".into(), "Flask 1".into()]
                } else {
                    vec!["Flask 1".into(), "Flask 2".into()]
                }
            }
            "charm" => vec!["Charm 1".into(), "Charm 2".into(), "Charm 3".into()],
            "jewel" => {
                let mut js: Vec<u32> = self.doc.passives.jewel_sockets.keys().copied().collect();
                if let Some(tree) = self.active_tree() {
                    for &nid in self.doc.passives.nodes.keys() {
                        if tree
                            .node(nid)
                            .is_some_and(|n| n.kind == NodeKind::JewelSocket || n.has(node_flags::CONTAIN_JEWEL_SOCKET))
                            && !js.contains(&nid)
                        {
                            js.push(nid);
                        }
                    }
                }
                js.sort_unstable();
                js.into_iter().map(|nid| format!("Jewel {nid}")).collect()
            }
            "" => Vec::new(),
            _ => {
                // Weapons: 2H -> Weapon 1 / Weapon 1 Swap; 1H -> Weapon 1 / Weapon 2 / Swaps
                let is_two_handed = self
                    .pack
                    .base(&item.base_name)
                    .is_some_and(|b| b.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("two_hand_weapon")));
                if is_two_handed {
                    vec!["Weapon 1".into(), "Weapon 1 Swap".into()]
                } else {
                    vec!["Weapon 1".into(), "Weapon 2".into(), "Weapon 1 Swap".into(), "Weapon 2 Swap".into()]
                }
            }
        };
        if let Some(eq) = equipped_slot {
            if !out.iter().any(|s| s == eq) {
                out.insert(0, eq.to_string());
            }
        }
        out
    }

    fn m_get_items(&self) -> Value {
        let eq = self.equipped_map();
        let items: Vec<Value> = self
            .doc
            .items
            .values()
            .map(|item| {
                let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
                let item_type = self.pack.base(&item.base_name).map(|b| self.pack.str(b.item_type).to_string());
                let equipped_slot = eq.get(&item.id).cloned();
                let compat = self.compatible_slots_for_item(item, equipped_slot.as_deref());
                let primary_slot = equipped_slot.clone().or_else(|| compat.first().cloned());
                let mut runes: Vec<String> = item.runes.iter().map(|r| r.name.clone()).collect();
                while runes.len() < item.rune_sockets as usize {
                    runes.push("None".into());
                }
                json!({
                    "id": item.id,
                    "name": item.display_name(),
                    "title": item.title,
                    "baseName": item.base_name,
                    "type": item_type,
                    "rarity": item.rarity.as_str(),
                    "raw": raw,
                    "corrupted": item.flags.corrupted,
                    "quality": item.quality,
                    "itemLevel": item.item_level,
                    "primarySlot": primary_slot,
                    "compatibleSlots": compat,
                    "equippedSlot": equipped_slot,
                    "runes": runes,
                })
            })
            .collect();
        json!({ "items": items })
    }

    fn m_list_item_sets(&self) -> Value {
        let sets: Vec<Value> = self
            .doc
            .item_sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": s.id == self.doc.selection.active_item_set,
                })
            })
            .collect();
        json!({ "itemSets": sets, "activeItemSet": self.doc.selection.active_item_set })
    }

    fn m_set_slot_active(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?.to_string();
        let active = params.get("active").and_then(Value::as_bool).unwrap_or(false);
        self.push_undo()?;
        if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.xml_extra
                    .insert("active".into(), if active { "true".into() } else { "false".into() });
            } else {
                let mut xml_extra = BTreeMap::new();
                xml_extra.insert("active".into(), if active { "true".into() } else { "false".into() });
                iset.slots.push(pob2_model::ItemSlot { name: slot, item_id: 0, xml_extra });
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_list_slots())
    }

    fn m_select_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.item_sets.iter().any(|s| s.id == id) && self.doc.selection.active_item_set != id {
            self.push_undo()?;
            self.doc.selection.active_item_set = id;
            if let Some(iset) = self.doc.item_sets.iter().find(|s| s.id == id) {
                self.doc.selection.use_second_weapon_set = iset.use_second_weapon_set;
            }
            self.sync_doc_to_core()?;
        }
        Ok(self.m_list_item_sets())
    }

    fn m_create_item_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Item Set {next_id}"));
        self.doc.item_sets.push(pob2_model::ItemSet {
            id: next_id,
            title: Some(title),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_item_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_list_item_sets())
    }

    fn m_copy_item_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_item_set);
        let Some(src) = self.doc.item_sets.iter().find(|s| s.id == src_id).cloned() else {
            return Ok(self.m_list_item_sets());
        };
        self.push_undo()?;
        let next_id = self.doc.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let base_title = src.title.clone().unwrap_or_else(|| "Default".into());
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{base_title} (Copy)"));
        let mut copy = src;
        copy.id = next_id;
        copy.title = Some(title);
        self.doc.item_sets.push(copy);
        self.doc.selection.active_item_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_list_item_sets())
    }

    fn m_rename_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == id) {
                iset.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_item_sets())
    }

    fn m_delete_item_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.item_sets.len() > 1 {
            if let Some(pos) = self.doc.item_sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.item_sets.remove(pos);
                if self.doc.selection.active_item_set == id {
                    self.doc.selection.active_item_set = self.doc.item_sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_list_item_sets())
    }

    fn m_item_raw(&self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let item = self.doc.items.get(&id).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
        let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
        Ok(json!({ "raw": raw }))
    }

    fn m_item_tooltip(&mut self, params: &Value) -> Result<Value> {
        let mut is_already_equipped_in_slot = false;
        let (title, base_line, rarity, raw, detected_slot) = if let Some(id) = params.get("itemId").and_then(Value::as_u64) {
            let item = self.doc.items.get(&(id as u32)).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
            let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
            let eq_slot = self.equipped_map().get(&(id as u32)).cloned();
            let sl = eq_slot.clone().or_else(|| detect_poe2_slot(&raw, &self.pack));
            if let Some(ref es) = eq_slot {
                let req_slot = params.get("slotName").and_then(Value::as_str);
                if req_slot.is_none() || req_slot == Some(es.as_str()) {
                    is_already_equipped_in_slot = true;
                }
            }
            let (t, base_sub) = match item.title.as_deref().filter(|t| !t.is_empty() && *t != item.base_name) {
                Some(t) => (t.to_string(), Some(item.base_name.clone())),
                None => (item.base_name.clone(), None),
            };
            (t, base_sub, item.rarity.as_str().to_string(), raw, sl)
        } else if let Some(craft) = params.get("craft").and_then(Value::as_object) {
            let base_name = craft.get("baseName").and_then(Value::as_str).unwrap_or("");
            let rarity = craft.get("rarity").and_then(Value::as_str).unwrap_or("RARE").to_ascii_uppercase();
            let ctitle = craft.get("title").and_then(Value::as_str).unwrap_or("New Item");
            let raw = if rarity == "RARE" || rarity == "UNIQUE" {
                format!("Rarity: {rarity}\n{ctitle}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
            } else {
                format!("Rarity: {rarity}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
            };
            let sl = detect_poe2_slot(&raw, &self.pack);
            let (t, b) = if rarity == "RARE" || rarity == "UNIQUE" {
                (ctitle.to_string(), Some(base_name.to_string()))
            } else {
                (base_name.to_string(), None)
            };
            (t, b, rarity, raw, sl)
        } else if let Some(name) = params.get("name").and_then(Value::as_str) {
            if let Some(u) = self.pack.items().uniques.iter().find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name)) {
                let raw = format_unique_text(u, &self.pack);
                let sl = detect_poe2_slot(&raw, &self.pack);
                (self.pack.str(u.name).to_string(), Some(self.pack.str(u.base).to_string()), "UNIQUE".into(), raw, sl)
            } else {
                (name.to_string(), None, "UNIQUE".into(), String::new(), None)
            }
        } else {
            let raw_in = params.get("raw").and_then(Value::as_str).unwrap_or("");
            let raw = pob2_model::clipboard::to_pob(raw_in);
            let parsed = pob2_model::itemtext::parse(0, &raw);
            let sl = detect_poe2_slot(raw_in, &self.pack).or_else(|| detect_poe2_slot(&raw, &self.pack));
            let (t, base_sub) = match parsed.title.as_deref().filter(|t| !t.is_empty() && *t != parsed.base_name) {
                Some(t) => (t.to_string(), Some(parsed.base_name.clone())),
                None => (parsed.base_name.clone(), None),
            };
            (t, base_sub, parsed.rarity.as_str().to_string(), raw, sl)
        };

        let title_color = match rarity.as_str() {
            "UNIQUE" => "^xAF6025",
            "RARE" => "^xFFFF77",
            "MAGIC" => "^x8888FF",
            _ => "^xC8C8C8",
        };
        let mut lines = vec![json!({
            "size": 20,
            "text": format!("{title_color}{title}"),
            "center": true,
            "sep": false,
            "font": "FONTIN SC",
        })];
        if let Some(ref b) = base_line {
            lines.push(json!({
                "size": 16,
                "text": format!("{title_color}{b}"),
                "center": true,
                "sep": false,
                "font": "FONTIN SC",
            }));
        }
        // Standalone separator after header block (ItemFrame splits title vs body at the first sep: true!)
        lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));

        let mut skipped_title = false;
        let mut skipped_base = false;
        for l in raw.lines() {
            let t = l.trim();
            if t.is_empty()
                || t.starts_with("Rarity:")
                || t.starts_with("Implicits:")
                || t.starts_with("Unique ID:")
                || t.starts_with("Selected Variant:")
            {
                continue;
            }
            if !skipped_title && t == title {
                skipped_title = true;
                continue;
            }
            if !skipped_base && base_line.as_deref() == Some(t) {
                skipped_base = true;
                continue;
            }
            let text_line = if t == "Corrupted" {
                "^xDD0022Corrupted".to_string()
            } else if t == "Sanctified" || t == "Mirrored" {
                format!("^xD4AF37{t}")
            } else if t.starts_with("Item Level:")
                || t.starts_with("Quality:")
                || t.starts_with("Sockets:")
                || t.starts_with("LevelReq:")
                || t.starts_with("Armour:")
                || t.starts_with("Energy Shield:")
                || t.starts_with("Evasion:")
                || t.starts_with("Spirit:")
                || t.starts_with("Physical Damage:")
                || t.starts_with("Critical Strike Chance:")
                || t.starts_with("Attacks per Second:")
            {
                format!("^8{t}")
            } else if t.starts_with("Rune:") {
                format!("^x7EC8E3{t}")
            } else {
                // Strip leading PoB mod tags ({rune}, {crafted}, {fractured}, {desecrated}, {enchant}, {variant:...}, {range:...})
                let mut rest = t;
                let mut colour = "^x8888FF";
                while rest.starts_with('{') {
                    let Some(end) = rest.find('}') else { break };
                    let tag = &rest[1..end];
                    let tag_low = tag.to_ascii_lowercase();
                    if tag_low == "rune" {
                        colour = "^x7EC8E3";
                    } else if tag_low == "crafted" || tag_low == "enchant" {
                        colour = "^xB4B4FF";
                    } else if tag_low == "fractured" {
                        colour = "^xA29162";
                    } else if tag_low == "desecrated" || tag_low == "mutated" || tag_low == "scourge" {
                        colour = "^xB57EDC";
                    }
                    rest = rest[end + 1..].trim_start();
                }
                if rest.is_empty() {
                    continue;
                }
                format!("{colour}{rest}")
            };
            lines.push(json!({ "size": 15, "text": text_line, "center": true, "sep": false, "font": "FONTIN" }));
        }

        // Append real what-if diff + 5-Dimension Scorecard + Red Flags.
        let compare_slot = match params.get("slotName") {
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => detected_slot,
        };
        if self.show_stat_diffs {
            if let Some(slot) = compare_slot {
                if !raw.trim().is_empty() && !slot.starts_with("Jewel ") {
                    let (edit, heading) = if is_already_equipped_in_slot {
                        // A blank zero-stat normal base (Gold Ring with Implicits: 0) accurately models unequipping the slot.
                        (
                            json!({ "kind": "replace_item", "slot": slot, "item": "Rarity: NORMAL\nGold Ring\nImplicits: 0\n" }),
                            format!("^8Removing from {slot}:"),
                        )
                    } else {
                        (
                            json!({ "kind": "replace_item", "slot": slot, "item": raw }),
                            format!("^8Equipping in {slot}:"),
                        )
                    };
                    let fulldps_groups = self.default_fulldps_param();
                    let mut wreq = json!({
                        "build": self.build_id,
                        "edits": [edit],
                        "stats": ["FullDPS", "AllDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
                        "fulldps": true,
                        "scorecard": true,
                    });
                    if let Some(fd) = fulldps_groups {
                        wreq["fulldps_groups"] = fd;
                    }
                    if let Ok(res) = self.core.call("whatif", wreq) {
                        let mut diff_lines = Vec::new();
                        let mut changes = 0usize;
                        append_whatif_lines(&res, &mut diff_lines, &mut changes);
                        if !diff_lines.is_empty() {
                            lines.push(json!({ "size": 14, "text": "", "center": false, "sep": true, "font": Value::Null }));
                            lines.push(json!({ "size": 13, "text": heading, "center": false, "sep": false, "font": Value::Null }));
                            lines.extend(diff_lines);
                        }
                    }
                }
            }
        }
        Ok(json!({ "lines": lines, "header": rarity, "rarity": rarity, "runic": false, "uniqueGem": false }))
    }

    fn m_item_prepare_preview(&self, params: &Value) -> Result<Value> {
        let raw = req_str(params, "raw")?;
        let norm = pob2_model::clipboard::to_pob(raw);
        Ok(json!({ "raw": norm }))
    }

    fn m_item_preview(&mut self, params: &Value) -> Result<Value> {
        let raw_in = req_str(params, "raw")?;
        let gen = params.get("generation").and_then(Value::as_u64).unwrap_or(self.generation);
        let norm = pob2_model::clipboard::to_pob(raw_in);
        let detected = detect_poe2_slot(raw_in, &self.pack).or_else(|| detect_poe2_slot(&norm, &self.pack));
        let mut slots = Vec::new();
        if let Some(ref s) = detected {
            slots.push(json!({ "slot": s, "label": s }));
            if s == "Ring 1" {
                slots.push(json!({ "slot": "Ring 2", "label": "Ring 2" }));
            } else if s == "Weapon 1" {
                slots.push(json!({ "slot": "Weapon 1 Swap", "label": "Weapon 1 (Set II)" }));
            } else if s == "Weapon 2" {
                slots.push(json!({ "slot": "Weapon 2 Swap", "label": "Weapon 2 (Set II)" }));
            }
        }
        for &(slot_name, label, _) in POE2_SLOT_ORDER {
            if !slots.iter().any(|x| x["slot"].as_str() == Some(slot_name)) {
                slots.push(json!({ "slot": slot_name, "label": label }));
            }
        }
        let tooltip = self.m_item_tooltip(&json!({ "raw": norm, "slotName": detected }))?;
        Ok(json!({ "tooltip": tooltip, "slots": slots, "generation": gen, "rev": self.rev }))
    }

    fn m_item_edit(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let norm = pob2_model::clipboard::to_pob(text);
        let id = params
            .get("itemId")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or_else(|| self.doc.items.keys().copied().max().unwrap_or(0) + 1);
        let item = pob2_model::itemtext::parse(id, &norm);
        let name = item.display_name();
        self.push_undo()?;
        self.doc.items.insert(id, item);
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "itemId": id, "name": name }))
    }

    fn m_equip_item(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?.to_string();
        let item_id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        if let Some(nid_str) = slot.strip_prefix("Jewel ") {
            if let Ok(nid) = nid_str.trim().parse::<u32>() {
                if item_id == 0 {
                    self.doc.passives.jewel_sockets.remove(&nid);
                } else {
                    self.doc.passives.jewel_sockets.insert(nid, item_id);
                }
                self.sync_active_spec_from_doc();
            }
        } else if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.item_id = item_id;
            } else {
                iset.slots.push(pob2_model::ItemSlot { name: slot, item_id, xml_extra: BTreeMap::new() });
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_list_slots())
    }

    fn m_unequip_item(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?;
        self.m_equip_item(&json!({ "slot": slot, "itemId": 0 }))
    }

    pub(crate) fn m_equip_item_raw(&mut self, params: &Value) -> Result<Value> {
        let text = req_str(params, "text")?;
        let norm = pob2_model::clipboard::to_pob(text);
        let slot = params
            .get("slot")
            .or_else(|| params.get("slotName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| detect_poe2_slot(text, &self.pack))
            .or_else(|| detect_poe2_slot(&norm, &self.pack))
            .unwrap_or_else(|| "Body Armour".into());
        let new_id = self.doc.items.keys().copied().max().unwrap_or(0) + 1;
        let item = pob2_model::itemtext::parse(new_id, &norm);
        let item_name = item.display_name();
        self.push_undo()?;
        self.doc.items.insert(new_id, item);
        if let Some(nid_str) = slot.strip_prefix("Jewel ") {
            if let Ok(nid) = nid_str.trim().parse::<u32>() {
                self.doc.passives.jewel_sockets.insert(nid, new_id);
                self.sync_active_spec_from_doc();
            }
        } else if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
            if let Some(sl) = iset.slots.iter_mut().find(|s| s.name == slot) {
                sl.item_id = new_id;
            } else {
                iset.slots.push(pob2_model::ItemSlot { name: slot.clone(), item_id: new_id, xml_extra: BTreeMap::new() });
            }
        }
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "itemId": new_id, "slot": slot, "itemName": item_name }))
    }

    fn m_item_db_raw(&self, params: &Value) -> Result<Value> {
        let name = req_str(params, "name")?;
        let u = self
            .pack
            .items()
            .uniques
            .iter()
            .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::Other(format!("unique '{name}' not found")))?;
        Ok(json!({ "raw": format_unique_text(u, &self.pack) }))
    }

    fn m_item_db_equip(&mut self, params: &Value) -> Result<Value> {
        let name = req_str(params, "name")?;
        let u = self
            .pack
            .items()
            .uniques
            .iter()
            .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name))
            .ok_or_else(|| Error::Other(format!("unique '{name}' not found")))?;
        let raw = format_unique_text(u, &self.pack);
        let mods: Vec<String> = u.lines.iter().map(|&s| self.pack.str(s).to_string()).collect();
        let slot_opt = params.get("slotName").and_then(Value::as_str);
        let eq = self.m_equip_item_raw(&json!({ "text": raw, "slot": slot_opt }))?;
        Ok(json!({
            "ok": true,
            "itemId": eq["itemId"],
            "slot": eq["slot"],
            "itemName": eq["itemName"],
            "variants": [],
            "mods": mods,
        }))
    }

    fn m_craft_item(&mut self, params: &Value) -> Result<Value> {
        let base_name = req_str(params, "baseName")?;
        let rarity = params.get("rarity").and_then(Value::as_str).unwrap_or("RARE").to_ascii_uppercase();
        let title = params.get("title").and_then(Value::as_str).unwrap_or("Crafted Item");
        let raw = if rarity == "RARE" || rarity == "UNIQUE" {
            format!("Rarity: {rarity}\n{title}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
        } else {
            format!("Rarity: {rarity}\n{base_name}\nItem Level: 82\nImplicits: 0\n")
        };
        let equip = params.get("equip").and_then(Value::as_bool).unwrap_or(false);
        let slot_opt = params.get("slotName").and_then(Value::as_str);
        if equip {
            let eq = self.m_equip_item_raw(&json!({ "text": raw, "slot": slot_opt }))?;
            Ok(json!({ "ok": true, "itemId": eq["itemId"], "name": eq["itemName"], "crafted": true }))
        } else {
            let ed = self.m_item_edit(&json!({ "text": raw }))?;
            Ok(json!({ "ok": true, "itemId": ed["itemId"], "name": ed["name"], "crafted": true }))
        }
    }

    pub(crate) fn m_set_item_rune(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            let pos = idx.saturating_sub(1);
            if name.is_empty() {
                if pos < item.runes.len() {
                    item.runes.remove(pos);
                }
            } else {
                let rune = pob2_model::RuneRef { name, res: pob2_model::Res::from_bool(true) };
                if pos < item.runes.len() {
                    item.runes[pos] = rune;
                } else {
                    item.runes.push(rune);
                }
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(self.m_item_runes(params))
    }

    pub(crate) fn m_set_item_props(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            if let Some(q) = params.get("quality").and_then(Value::as_u64) {
                item.quality = Some(q as u32);
            }
            if let Some(ilvl) = params.get("itemLevel").and_then(Value::as_u64) {
                item.item_level = Some(ilvl as u32);
            }
            if let Some(corr) = params.get("corrupted").and_then(Value::as_bool) {
                item.flags.corrupted = corr;
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true }))
    }

    pub(crate) fn m_item_anoints(&self, params: &Value) -> Value {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let with_nodes = params.get("withNodes").and_then(Value::as_bool).unwrap_or(false);
        let item_opt = self.doc.items.get(&id);
        let is_amulet = item_opt
            .and_then(|it| self.pack.base(&it.base_name))
            .is_some_and(|b| self.pack.str(b.item_type).eq_ignore_ascii_case("Amulet"));
        let current: Vec<String> = item_opt
            .map(|item| item.anoints.iter().map(|a| a.name.clone()).collect())
            .unwrap_or_default();
        let nodes: Vec<Value> = if with_nodes {
            self.active_tree()
                .map(|t| {
                    t.nodes
                        .iter()
                        .filter(|n| n.kind == NodeKind::Notable && n.ascendancy.is_none() && !n.recipe.is_empty())
                        .map(|n| {
                            let stats: Vec<&str> = n.stats.iter().map(|&s| self.pack.str(s)).collect();
                            let recipe: Vec<&str> = n.recipe.iter().map(|&s| self.pack.str(s)).collect();
                            let allocated = self.doc.passives.nodes.contains_key(&n.hash);
                            json!({
                                "id": n.hash,
                                "name": self.pack.str(n.name),
                                "stats": stats,
                                "recipe": recipe,
                                "allocated": allocated,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        json!({
            "anointable": is_amulet,
            "slots": if is_amulet { 1 } else { 0 },
            "current": current,
            "nodes": nodes,
        })
    }

    pub(crate) fn m_set_item_anoint(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let node_id = params.get("nodeId").and_then(Value::as_u64).map(|x| x as u32);
        let notable_name_param = params
            .get("notables")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .or_else(|| params.get("name").and_then(Value::as_str))
            .map(str::to_string);
        let resolved: Option<(u32, String)> = if let Some(nid) = node_id {
            self.active_tree()
                .and_then(|t| t.node(nid))
                .map(|n| (n.hash, self.pack.str(n.name).to_string()))
        } else if let Some(ref nm) = notable_name_param {
            self.active_tree().and_then(|t| {
                t.nodes
                    .iter()
                    .find(|n| n.kind == NodeKind::Notable && self.pack.str(n.name).eq_ignore_ascii_case(nm))
                    .map(|n| (n.hash, self.pack.str(n.name).to_string()))
            })
        } else {
            None
        };
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            item.anoints.clear();
            if let Some((hash, name)) = resolved {
                item.anoints.push(pob2_model::NodeRef {
                    name,
                    hash: Some(hash),
                    res: pob2_model::Res::from_bool(true),
                });
            }
            item.raw = Some(pob2_model::itemtext::build(item));
        }
        self.sync_doc_to_core()?;
        Ok(self.m_item_anoints(params))
    }

    fn m_delete_item(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        self.doc.items.remove(&id);
        for iset in &mut self.doc.item_sets {
            for sl in &mut iset.slots {
                if sl.item_id == id {
                    sl.item_id = 0;
                }
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_items())
    }

    fn m_craft_bases(&self, params: &Value) -> Value {
        let filter_slot = params
            .get("slot")
            .or_else(|| params.get("slotName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut by_type: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for b in &self.pack.items().bases {
            let ty = self.pack.str(b.item_type);
            if let Some(slot) = filter_slot {
                let target = detect_poe2_slot_for_type(ty);
                let ok = if slot.starts_with("Ring") {
                    target == "Ring 1"
                } else if slot.starts_with("Flask") {
                    target == "Flask 1"
                } else if slot.starts_with("Charm") {
                    target == "Charm 1"
                } else if slot.starts_with("Jewel") {
                    target == "Jewel 1"
                } else if slot.starts_with("Weapon 2") {
                    target == "Weapon 2"
                        || (target == "Weapon 1"
                            && !b.tags.iter().any(|&t| self.pack.str(t).eq_ignore_ascii_case("two_hand_weapon")))
                } else if slot.starts_with("Weapon 1") {
                    target == "Weapon 1"
                } else {
                    target.eq_ignore_ascii_case(slot)
                };
                if !ok {
                    continue;
                }
            }
            let name = self.pack.str(b.name).to_string();
            by_type.entry(ty.to_string()).or_default().push(json!({
                "name": name,
                "label": Value::Null,
                "subType": self.pack.opt_str(b.sub_type),
            }));
        }
        let types: Vec<String> = by_type.keys().cloned().collect();
        json!({ "types": types, "bases": by_type, "noRare": ["Flask", "Charm"] })
    }

    pub(crate) fn m_item_runes(&self, params: &Value) -> Value {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let item_opt = self.doc.items.get(&id);
        let (count, mut runes) = item_opt
            .map(|i| (i.rune_sockets, i.runes.iter().map(|r| r.name.clone()).collect::<Vec<_>>()))
            .unwrap_or((0, Vec::new()));
        // Pad runes list to socketCount with "None" so every empty socket renders a selector in ItemCustomizationControls!
        while runes.len() < count as usize {
            runes.push("None".into());
        }
        let item_slot_cat = item_opt
            .and_then(|i| self.pack.base(&i.base_name))
            .map(|b| self.pack.str(b.item_type).to_ascii_lowercase())
            .unwrap_or_default();
        let wanted_slots: &[&str] = match item_slot_cat.as_str() {
            "helmet" => &["helmet", "armour"],
            "body armour" => &["body armour", "armour"],
            "gloves" => &["gloves", "armour"],
            "boots" => &["boots", "armour"],
            "shield" | "buckler" => &["shield", "armour"],
            "focus" => &["focus", "caster"],
            "wand" | "staff" => &["caster", "weapon"],
            "sceptre" => &["sceptre", "caster", "weapon"],
            "bow" | "crossbow" | "one handed mace" | "two handed mace" | "quarterstaff" | "spear" | "flail"
            | "one handed sword" | "two handed sword" | "one handed axe" | "two handed axe" | "dagger" | "claw" => {
                &["weapon", "martial weapon"]
            }
            _ => &[],
        };

        let mut options: Vec<Value> = vec![json!({
            "name": "None",
            "label": Value::Null,
            "lines": [],
            "req": Value::Null,
            "type": Value::Null,
            "limit": Value::Null,
        })];
        let mut seen = std::collections::HashSet::<String>::new();
        for r in &self.pack.items().runes {
            let slot_str = self.pack.str(r.slot).to_ascii_lowercase();
            if !wanted_slots.is_empty() && !wanted_slots.iter().any(|w| slot_str == *w || slot_str.contains(w)) {
                continue;
            }
            let rname = self.pack.str(r.name);
            if !seen.insert(rname.to_string()) {
                continue;
            }
            let mod_lines: Vec<&str> = r.lines.iter().map(|&s| self.pack.str(s)).collect();
            let lbl = if mod_lines.is_empty() {
                Value::Null
            } else {
                Value::String(mod_lines.join("; "))
            };
            options.push(json!({
                "name": rname,
                "label": lbl,
                "lines": mod_lines,
                "req": if r.level_req > 0.0 { json!(r.level_req.round() as u32) } else { Value::Null },
                "type": self.pack.str(r.kind),
                "limit": r.limit.map(|v| v.round() as u32),
            }));
        }
        // Fallback if slot filter matched nothing: include all distinct runes
        if options.len() == 1 {
            for r in &self.pack.items().runes {
                let rname = self.pack.str(r.name);
                if !seen.insert(rname.to_string()) {
                    continue;
                }
                let mod_lines: Vec<&str> = r.lines.iter().map(|&s| self.pack.str(s)).collect();
                let lbl = if mod_lines.is_empty() {
                    Value::Null
                } else {
                    Value::String(mod_lines.join("; "))
                };
                options.push(json!({
                    "name": rname,
                    "label": lbl,
                    "lines": mod_lines,
                    "req": if r.level_req > 0.0 { json!(r.level_req.round() as u32) } else { Value::Null },
                    "type": self.pack.str(r.kind),
                    "limit": r.limit.map(|v| v.round() as u32),
                }));
            }
        }
        json!({ "socketCount": count, "runes": runes, "options": options })
    }

    // -------------------------------------------------------------------------
    // Config, Custom Mods, Minions
    // -------------------------------------------------------------------------

    fn m_list_config_options(&self) -> Result<Value> {
        // Request ALL options (no `build` filter) so unchecking "Relevant only" shows every PoE2 config option!
        let res = self
            .core
            .call("config_schema", json!({}))
            .map_err(|e| Error::Other(format!("config_schema failed: {e:?}")))?;
        let options: Vec<Value> = res["options"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|o| {
                        let ty = o
                            .get("type")
                            .or_else(|| o.get("kind"))
                            .and_then(Value::as_str)
                            .unwrap_or("check");
                        let list = o.get("list").and_then(Value::as_array).map(|items| {
                            items
                                .iter()
                                .map(|it| {
                                    let val = it.get("val").cloned().unwrap_or(Value::Null);
                                    let label = it
                                        .get("label")
                                        .and_then(Value::as_str)
                                        .map(str::to_string)
                                        .unwrap_or_else(|| match &val {
                                            Value::String(s) => s.clone(),
                                            Value::Number(n) => n.to_string(),
                                            Value::Bool(b) => b.to_string(),
                                            _ => String::new(),
                                        });
                                    json!({ "val": val, "label": label })
                                })
                                .collect::<Vec<Value>>()
                        });
                        let mut obj = json!({
                            "var": o["var"],
                            "label": o.get("label").cloned().unwrap_or_else(|| o["var"].clone()),
                            "type": ty,
                            "section": o.get("section").cloned().unwrap_or_else(|| json!("General")),
                            "group": Value::Null,
                            "tooltip": o.get("tooltip").cloned().unwrap_or(Value::Null),
                            "defaultState": o.get("default").cloned().unwrap_or(Value::Null),
                            "defaultPlaceholderState": o.get("placeholder").cloned().unwrap_or(Value::Null),
                            "ifSkill": Value::Null,
                            "ifFlag": Value::Null,
                            "ifCond": Value::Null,
                            "ifMod": Value::Null,
                        });
                        if let Some(l) = list {
                            obj["list"] = json!(l);
                        }
                        obj
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({ "options": options }))
    }

    fn m_config_visibility(&self) -> Result<Value> {
        // Call `config_schema` WITH `build` so `pob2-runtime` filters out options whose `ifSkill`
        // gate is inactive for the current build, and mark every active/ungated option visible!
        let res = self
            .core
            .call("config_schema", json!({ "build": self.build_id }))
            .map_err(|e| Error::Other(format!("config_schema visibility failed: {e:?}")))?;
        let mut vis = Map::new();
        if let Some(arr) = res["options"].as_array() {
            for o in arr {
                if let Some(var) = o.get("var").and_then(Value::as_str) {
                    vis.insert(var.to_string(), Value::Bool(true));
                }
            }
        }
        Ok(json!({ "visibility": Value::Object(vis), "rev": self.rev }))
    }

    fn m_get_config(&self) -> Value {
        let mut cfg = Map::new();
        let mut ph = Map::new();
        if let Some(cset) = self.doc.active_config_set() {
            for (k, v) in &cset.inputs {
                cfg.insert(k.clone(), config_val_to_json(v));
            }
            for (k, v) in &cset.placeholders {
                ph.insert(k.clone(), config_val_to_json(v));
            }
        }
        let sets: Vec<Value> = self
            .doc
            .config
            .sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| "Default".into()),
                    "active": s.id == self.doc.selection.active_config_set,
                })
            })
            .collect();
        json!({
            "config": cfg,
            "placeholder": ph,
            "activeConfigSet": self.doc.selection.active_config_set,
            "sets": sets,
        })
    }

    fn m_set_config(&mut self, params: &Value) -> Result<Value> {
        let var = req_str(params, "var")?.to_string();
        let val = params.get("value").cloned().unwrap_or(Value::Null);
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            match val {
                Value::Null => {
                    cset.inputs.remove(&var);
                }
                Value::Bool(b) => {
                    cset.inputs.insert(var, ConfigValue::Bool(b));
                }
                Value::Number(n) => {
                    if let Some(f) = n.as_f64() {
                        cset.inputs.insert(var, ConfigValue::Number(f));
                    }
                }
                Value::String(s) => {
                    cset.inputs.insert(var, ConfigValue::String(s));
                }
                _ => {}
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    fn m_select_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.config.sets.iter().any(|s| s.id == id) && self.doc.selection.active_config_set != id {
            self.push_undo()?;
            self.doc.selection.active_config_set = id;
            self.sync_doc_to_core()?;
        }
        Ok(self.m_get_config())
    }

    fn m_create_config_set(&mut self, params: &Value) -> Result<Value> {
        self.push_undo()?;
        let next_id = self.doc.config.sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Config Set {next_id}"));
        self.doc.config.sets.push(pob2_model::ConfigSet {
            id: next_id,
            title: Some(title),
            inputs: Default::default(),
            placeholders: Default::default(),
            custom_mods: Vec::new(),
            unresolved_vars: Vec::new(),
            xml_extra: Default::default(),
        });
        self.doc.selection.active_config_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    fn m_copy_config_set(&mut self, params: &Value) -> Result<Value> {
        let src_id = params
            .get("id")
            .and_then(Value::as_u64)
            .map(|x| x as u32)
            .unwrap_or(self.doc.selection.active_config_set);
        let Some(src) = self.doc.config.sets.iter().find(|s| s.id == src_id).cloned() else {
            return Ok(self.m_get_config());
        };
        self.push_undo()?;
        let next_id = self.doc.config.sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        let base_title = src.title.clone().unwrap_or_else(|| "Default".into());
        let title = params
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{base_title} (Copy)"));
        let mut copy = src;
        copy.id = next_id;
        copy.title = Some(title);
        self.doc.config.sets.push(copy);
        self.doc.selection.active_config_set = next_id;
        self.sync_doc_to_core()?;
        Ok(self.m_get_config())
    }

    fn m_rename_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let title = params.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == id) {
                cset.title = Some(title);
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_config())
    }

    fn m_delete_config_set(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        if self.doc.config.sets.len() > 1 {
            if let Some(pos) = self.doc.config.sets.iter().position(|s| s.id == id) {
                self.push_undo()?;
                self.doc.config.sets.remove(pos);
                if self.doc.selection.active_config_set == id {
                    self.doc.selection.active_config_set = self.doc.config.sets[0].id;
                }
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_config())
    }

    fn sync_active_loadout_refs(&mut self) {
        if let Some(lo) = self.loadouts.iter_mut().find(|l| l.name == self.active_loadout) {
            lo.spec_idx = self.active_spec;
            lo.skill_set_id = self.doc.selection.active_skill_set;
            lo.item_set_id = self.doc.selection.active_item_set;
            lo.config_set_id = self.doc.selection.active_config_set;
        }
    }

    fn m_get_loadouts(&self) -> Value {
        let names: Vec<String> = self.loadouts.iter().map(|l| l.name.clone()).collect();
        json!({ "loadouts": names, "active": self.active_loadout })
    }

    fn m_select_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        if let Some(target) = self.loadouts.iter().find(|l| l.name == name).cloned() {
            if self.active_loadout != target.name {
                self.push_undo()?;
                let sp_idx = target.spec_idx.min(self.specs.len().saturating_sub(1));
                self.active_spec = sp_idx;
                if let Some(sp) = self.specs.get(sp_idx).cloned() {
                    self.doc.passives = sp;
                }
                self.doc.selection.active_spec = (sp_idx + 1) as u32;
                if self.doc.skill_sets.iter().any(|s| s.id == target.skill_set_id) {
                    self.doc.selection.active_skill_set = target.skill_set_id;
                }
                if self.doc.item_sets.iter().any(|s| s.id == target.item_set_id) {
                    self.doc.selection.active_item_set = target.item_set_id;
                }
                if self.doc.config.sets.iter().any(|s| s.id == target.config_set_id) {
                    self.doc.selection.active_config_set = target.config_set_id;
                }
                self.active_loadout = target.name;
                self.sync_doc_to_core()?;
            }
        }
        Ok(self.m_get_loadouts())
    }

    fn m_new_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Loadout")
            .to_string();
        if self.loadouts.iter().any(|l| l.name == name) {
            return self.m_select_loadout(&json!({ "name": name }));
        }
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        let _ = self.m_create_spec(&json!({ "title": name }))?;
        let _ = self.m_create_skill_set(&json!({ "title": name }))?;
        let _ = self.m_create_item_set(&json!({ "title": name }))?;
        let _ = self.m_create_config_set(&json!({ "title": name }))?;
        self.loadouts.push(LoadoutEntry {
            name: name.clone(),
            spec_idx: self.active_spec,
            skill_set_id: self.doc.selection.active_skill_set,
            item_set_id: self.doc.selection.active_item_set,
            config_set_id: self.doc.selection.active_config_set,
        });
        self.active_loadout = name;
        Ok(self.m_get_loadouts())
    }

    fn m_copy_loadout(&mut self, params: &Value) -> Result<Value> {
        let source = params.get("source").and_then(Value::as_str).unwrap_or(&self.active_loadout).to_string();
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{source} (Copy)"));
        self.sync_active_spec_from_doc();
        self.sync_active_loadout_refs();
        let src = self
            .loadouts
            .iter()
            .find(|l| l.name == source)
            .cloned()
            .unwrap_or(LoadoutEntry {
                name: source,
                spec_idx: self.active_spec,
                skill_set_id: self.doc.selection.active_skill_set,
                item_set_id: self.doc.selection.active_item_set,
                config_set_id: self.doc.selection.active_config_set,
            });
        let _ = self.m_copy_spec(&json!({ "index": src.spec_idx + 1, "title": name }))?;
        let _ = self.m_copy_skill_set(&json!({ "id": src.skill_set_id, "title": name }))?;
        let _ = self.m_copy_item_set(&json!({ "id": src.item_set_id, "title": name }))?;
        let _ = self.m_copy_config_set(&json!({ "id": src.config_set_id, "title": name }))?;
        self.loadouts.push(LoadoutEntry {
            name: name.clone(),
            spec_idx: self.active_spec,
            skill_set_id: self.doc.selection.active_skill_set,
            item_set_id: self.doc.selection.active_item_set,
            config_set_id: self.doc.selection.active_config_set,
        });
        self.active_loadout = name;
        Ok(self.m_get_loadouts())
    }

    fn m_rename_loadout(&mut self, params: &Value) -> Value {
        let old = params.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let new = params.get("newName").and_then(Value::as_str).unwrap_or("").trim();
        if !old.is_empty() && !new.is_empty() {
            if let Some(lo) = self.loadouts.iter_mut().find(|l| l.name == old) {
                lo.name = new.to_string();
                if self.active_loadout == old {
                    self.active_loadout = new.to_string();
                }
            }
        }
        self.m_get_loadouts()
    }

    fn m_delete_loadout(&mut self, params: &Value) -> Result<Value> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if self.loadouts.len() > 1 {
            if let Some(pos) = self.loadouts.iter().position(|l| l.name == name) {
                self.loadouts.remove(pos);
                if self.active_loadout == name {
                    let next = self.loadouts[0].name.clone();
                    return self.m_select_loadout(&json!({ "name": next }));
                }
            }
        }
        Ok(self.m_get_loadouts())
    }

    fn m_get_custom_mods(&self) -> Value {
        let blocks: Vec<Value> = self
            .doc
            .active_config_set()
            .map(|cset| {
                cset.custom_mods
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let lines: Vec<Value> = b
                            .text
                            .lines()
                            .map(|l| {
                                let status = if l.trim().is_empty() { "empty" } else { "ok" };
                                json!({ "text": l, "status": status })
                            })
                            .collect();
                        json!({
                            "index": i + 1,
                            "title": b.title,
                            "enabled": b.enabled,
                            "text": b.text,
                            "lines": lines,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({ "blocks": blocks })
    }

    fn m_set_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1) as usize;
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            if let Some(b) = cset.custom_mods.get_mut(idx.saturating_sub(1)) {
                if let Some(t) = params.get("title").and_then(Value::as_str) {
                    b.title = Some(t.to_string());
                }
                if let Some(en) = params.get("enabled").and_then(Value::as_bool) {
                    b.enabled = en;
                }
                if let Some(tx) = params.get("text").and_then(Value::as_str) {
                    b.text = tx.to_string();
                }
            }
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_custom_mods())
    }

    fn m_add_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let title = params.get("title").and_then(Value::as_str).map(str::to_string);
        self.push_undo()?;
        if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
            cset.custom_mods.push(pob2_model::CustomModBlock { title, enabled: true, text: String::new() });
        }
        self.sync_doc_to_core()?;
        Ok(self.m_get_custom_mods())
    }

    fn m_delete_custom_mod_block(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 {
            self.push_undo()?;
            if let Some(cset) = self.doc.config.sets.iter_mut().find(|s| s.id == self.doc.selection.active_config_set) {
                if idx <= cset.custom_mods.len() {
                    cset.custom_mods.remove(idx - 1);
                }
            }
            self.sync_doc_to_core()?;
        }
        Ok(self.m_get_custom_mods())
    }

    fn m_minion_library(&self, params: &Value) -> Value {
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or("spectre");
        let name_for = |id: &str| -> String {
            self.pack
                .monsters()
                .spectres
                .iter()
                .find(|m| self.pack.str(m.id) == id)
                .map(|m| self.pack.str(m.name).to_string())
                .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string())
        };
        let owned: Vec<Value> = self
            .doc
            .spectres
            .iter()
            .map(|id| json!({ "id": id, "name": name_for(id), "category": "Spectre", "recommended": false }))
            .collect();
        let available: Vec<Value> = self
            .pack
            .monsters()
            .spectres
            .iter()
            .map(|m| {
                json!({
                    "id": self.pack.str(m.id),
                    "name": self.pack.str(m.name),
                    "category": "Spectre",
                    "recommended": false,
                })
            })
            .collect();
        json!({ "kind": kind, "owned": owned, "available": available, "categories": ["Spectre"], "hasBeasts": false })
    }

    fn m_set_minion_library(&mut self, params: &Value) -> Result<Value> {
        let ids: Vec<String> = params
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        self.push_undo()?;
        self.doc.spectres = ids;
        self.sync_doc_to_core()?;
        Ok(self.m_minion_library(params))
    }

    // -------------------------------------------------------------------------
    // Phase 10 PoE2-Native Methods (`realism`, `combo`, `optimize`, `encyclopedia`)
    // -------------------------------------------------------------------------

    /// Returns `None` when the build already has `includeInFullDPS` flags (so `pob2-runtime`
    /// selects `FullDpsSelection::Saved` automatically), or `Some("all")` when no group is
    /// flagged so FullDPS still aggregates all enabled skills.
    pub(crate) fn default_fulldps_param(&self) -> Option<Value> {
        if self.doc.groups().iter().any(|g| g.enabled && g.include_in_full_dps) {
            None
        } else {
            Some(json!("all"))
        }
    }

    fn m_pob2_realism(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        self.core
            .call("realism", Value::Object(req))
            .map_err(|e| Error::Other(format!("realism failed: {e:?}")))
    }

    fn m_pob2_combo(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        if !req.contains_key("fulldps_groups") {
            if let Some(fd) = self.default_fulldps_param() {
                req.insert("fulldps_groups".into(), fd);
            }
        }
        self.core
            .call("combo", Value::Object(req))
            .map_err(|e| Error::Other(format!("combo failed: {e:?}")))
    }

    fn m_pob2_optimize(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        let kind = req.get("kind").and_then(Value::as_str).unwrap_or("links").to_string();
        if kind == "links" {
            let group = req
                .get("group")
                .and_then(Value::as_u64)
                .map(|g| g as u32)
                .unwrap_or(self.doc.selection.main_socket_group);
            if let Some(raw_stat) = req.get("stat").and_then(Value::as_str).map(str::to_string) {
                let norm = self.skill_stat_selector(&raw_stat, group);
                req.insert("stat".into(), json!(norm));
            }
        }
        if !req.contains_key("fulldps_groups") {
            if let Some(fd) = self.default_fulldps_param() {
                req.insert("fulldps_groups".into(), fd);
            }
        }
        self.core
            .call("optimize", Value::Object(req))
            .map_err(|e| Error::Other(format!("optimize failed: {e:?}")))
    }

    fn m_pob2_apply_edits(&mut self, params: &Value) -> Result<Value> {
        let edits = params
            .get("edits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if edits.is_empty() {
            return self.m_get_build();
        }
        self.push_undo()?;
        let opened = self
            .core
            .call("session_open", json!({ "build": self.build_id }))
            .map_err(|e| Error::Other(format!("session_open failed: {e:?}")))?;
        let session = opened["session"].as_str().unwrap_or("").to_string();
        let rev = opened["revision"].as_u64().unwrap_or(0);
        let _ = self
            .core
            .call("session_apply", json!({ "session": session, "base_revision": rev, "edits": edits }))
            .map_err(|e| Error::Other(format!("session_apply failed: {e:?}")))?;
        let _ = self
            .core
            .call("session_commit", json!({ "session": session }))
            .map_err(|e| Error::Other(format!("session_commit failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_build()
    }

    fn m_pob2_encyclopedia(&self, params: &Value) -> Result<Value> {
        let req = params.as_object().cloned().unwrap_or_default();
        let has_filter = ["query", "topic", "check_trap", "status", "category"].iter().any(|k| {
            req.get(*k)
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        });
        if !has_filter {
            let enc = pob2_encyclopedia::Encyclopedia::builtin();
            let limit = req.get("limit").and_then(Value::as_u64).unwrap_or(40) as usize;
            let entries = enc.entries();
            let total = entries.len();
            let results: Vec<Value> = entries
                .iter()
                .take(limit)
                .filter_map(|e| serde_json::to_value(e).ok())
                .collect();
            return Ok(json!({
                "patch": enc.patch(),
                "total": total,
                "results": results,
            }));
        }
        self.core
            .call("encyclopedia", Value::Object(req))
            .map_err(|e| Error::Other(format!("encyclopedia failed: {e:?}")))
    }
}

type CalcSectionDef = (&'static str, &'static str, u32, &'static str, &'static [(&'static str, &'static str, StatFmt)]);

const CALC_LAYOUT: &[CalcSectionDef] = &[
    (
        "Offence",
        "Offence & DPS",
        1,
        "^xE0B860",
        &[
            ("FullDPS", "Full DPS", StatFmt::Num1),
            ("CombinedDPS", "Combined DPS", StatFmt::Num1),
            ("TotalDPS", "Hit DPS", StatFmt::Num1),
            ("TotalDotDPS", "DoT DPS", StatFmt::Num1),
            ("AverageHit", "Average Hit", StatFmt::Num1),
            ("Speed", "Attack / Cast Rate", StatFmt::Num2),
            ("CritChance", "Crit Chance", StatFmt::Pct2),
            ("CritMultiplier", "Crit Bonus", StatFmt::MovePct),
            ("HitChance", "Hit Chance", StatFmt::Pct0),
            ("ManaCost", "Mana Cost", StatFmt::Int),
        ],
    ),
    (
        "Ailments",
        "Ailments & Stun",
        1,
        "^xD9734E",
        &[
            ("IgniteDPS", "Ignite DPS", StatFmt::Num1),
            ("IgniteChance", "Ignite Chance", StatFmt::Pct0),
            ("BleedDPS", "Bleed DPS", StatFmt::Num1),
            ("BleedChance", "Bleed Chance", StatFmt::Pct0),
            ("PoisonDPS", "Poison DPS", StatFmt::Num1),
            ("PoisonChance", "Poison Chance", StatFmt::Pct0),
            ("ShockChance", "Shock Chance", StatFmt::Pct0),
            ("ShockEffect", "Shock Effect", StatFmt::Pct0),
            ("ChillEffect", "Chill Effect", StatFmt::Pct0),
            ("FreezeChance", "Freeze Chance", StatFmt::Pct0),
            ("FreezeBuildupAvg", "Freeze Buildup", StatFmt::Num1),
            ("HeavyStunBuildupAvg", "Heavy Stun Buildup", StatFmt::Num1),
        ],
    ),
    (
        "Defence",
        "Defence & EHP",
        3,
        "^x5FB3D4",
        &[
            ("TotalEHP", "Effective Hit Pool", StatFmt::Int),
            ("PhysicalMaximumHitTaken", "Physical Max Hit", StatFmt::Int),
            ("FireMaximumHitTaken", "Fire Max Hit", StatFmt::Int),
            ("ColdMaximumHitTaken", "Cold Max Hit", StatFmt::Int),
            ("LightningMaximumHitTaken", "Lightning Max Hit", StatFmt::Int),
            ("ChaosMaximumHitTaken", "Chaos Max Hit", StatFmt::Int),
            ("Armour", "Armour", StatFmt::Int),
            ("PhysicalDamageReduction", "Phys DR", StatFmt::Pct0),
            ("Evasion", "Evasion", StatFmt::Int),
            ("EvadeChance", "Evade Chance", StatFmt::Pct0),
            ("DeflectionRating", "Deflection Rating", StatFmt::Int),
            ("DeflectChance", "Deflect Chance", StatFmt::Pct0),
            ("EffectiveBlockChance", "Block Chance", StatFmt::Pct0),
        ],
    ),
    (
        "Pools",
        "Pools, Recovery & Spirit",
        3,
        "^x78C882",
        &[
            ("Life", "Maximum Life", StatFmt::Int),
            ("LifeRegenRecovery", "Life Regen / s", StatFmt::Num1),
            ("EnergyShield", "Energy Shield", StatFmt::Int),
            ("EnergyShieldRecharge", "ES Recharge / s", StatFmt::Num1),
            ("Mana", "Maximum Mana", StatFmt::Int),
            ("ManaRegenRecovery", "Mana Regen / s", StatFmt::Num1),
            ("Spirit", "Total Spirit", StatFmt::Int),
            ("SpiritReserved", "Spirit Reserved", StatFmt::Int),
            ("SpiritUnreserved", "Spirit Unreserved", StatFmt::Int),
            ("Ward", "Runic Ward", StatFmt::Int),
        ],
    ),
    (
        "Resists",
        "Resistances & Attributes",
        3,
        "^xC08BE0",
        &[
            ("FireResist", "Fire Resistance", StatFmt::Pct0),
            ("ColdResist", "Cold Resistance", StatFmt::Pct0),
            ("LightningResist", "Lightning Resistance", StatFmt::Pct0),
            ("ChaosResist", "Chaos Resistance", StatFmt::Pct0),
            ("Str", "Strength", StatFmt::Int),
            ("Dex", "Dexterity", StatFmt::Int),
            ("Int", "Intelligence", StatFmt::Int),
            ("EffectiveMovementSpeedMod", "Movement Speed", StatFmt::MovePct),
        ],
    ),
];

/// Extract winning non-stacking ailment rows (`Best Ignite DPS`, `Best Bleed DPS`, `Best Poison DPS`, ...)
/// with their winning source skill/minion from `summary.fullDPS`.
fn best_ailment_rows(summary: &Value) -> Vec<(String, String, f64)> {
    let mut out = Vec::new();
    let Some(rows) = summary.get("fullDPS").and_then(Value::as_array) else {
        return out;
    };
    for r in rows {
        let is_derived = r
            .get("is_derived")
            .or_else(|| r.get("isDerived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_derived {
            continue;
        }
        let name = r.get("name").and_then(Value::as_str).unwrap_or("");
        if !name.starts_with("Best ") {
            continue;
        }
        let dps = r.get("dps").and_then(Value::as_f64).unwrap_or(0.0);
        if dps <= 0.0 {
            continue;
        }
        let source = r.get("source").and_then(Value::as_str).unwrap_or("").trim();
        if source.is_empty() {
            continue;
        }
        out.push((name.to_string(), source.to_string(), dps));
    }
    out
}

/// Build the dynamic rows for the Calcs "Ailments & Stun" card: only non-zero ailments for the
/// selected actor plus any active winning ailment source rows (e.g. `Best Ignite DPS (Infernal Legion)`)
/// and direct `Infernal Legion Ignite`. Returns `(label, formatted_value, breakdown_stat, breakdown_actor)`.
fn build_ailment_calc_rows(summary: &Value, actor: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let src = if actor == "minion" {
        summary.get("minion").and_then(Value::as_object)
    } else {
        summary.get("player").and_then(Value::as_object)
    };
    if let Some((_, _, _, _, keys)) = CALC_LAYOUT.iter().find(|(id, _, _, _, _)| *id == "Ailments") {
        if let Some(m) = src {
            for &(key, label, fmt) in *keys {
                if let Some(v) = m.get(key).and_then(Value::as_f64) {
                    if v > 0.0 {
                        out.push((label.to_string(), fmt.format(v), key.to_string(), actor.to_string()));
                    }
                }
            }
        }
    }
    let mut saw_il = false;
    for (ail_name, ail_src, ail_dps) in best_ailment_rows(summary) {
        let is_il = ail_src.contains("Infernal Legion");
        if is_il {
            saw_il = true;
        }
        let (bd_stat, bd_actor) = if is_il {
            ("IL".to_string(), "il".to_string())
        } else {
            ("FullDPS".to_string(), "player".to_string())
        };
        out.push((
            format!("{ail_name} ({ail_src})"),
            StatFmt::Num1.format(ail_dps),
            bd_stat,
            bd_actor,
        ));
    }
    if !saw_il {
        if let Some(il_dps) = summary.get("infernalLegionIgniteDPS").and_then(Value::as_f64) {
            if il_dps > 0.0 {
                out.push((
                    "Infernal Legion Ignite".to_string(),
                    StatFmt::Num1.format(il_dps),
                    "IL".to_string(),
                    "il".to_string(),
                ));
            }
        }
    }
    out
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

#[derive(Clone, Copy)]
enum StatFmt {
    Int,
    Num1,
    Num2,
    Pct0,
    Pct2,
    MovePct,
}

impl StatFmt {
    fn format(self, v: f64) -> String {
        match self {
            StatFmt::Int => format!("{:.0}", v.round()),
            StatFmt::Num1 => format!("{v:.1}"),
            StatFmt::Num2 => format!("{v:.2}"),
            StatFmt::Pct0 => format!("{:.0}%", v.round()),
            StatFmt::Pct2 => format!("{v:.2}%"),
            StatFmt::MovePct => format!("{:+.0}%", ((v - 1.0) * 100.0).round()),
        }
    }
}

fn sidebar_row(
    h: u32,
    lhs: Option<&str>,
    rhs: Option<&str>,
    stat: Option<&str>,
    has_breakdown: bool,
    actor: Option<&str>,
) -> Value {
    json!({
        "h": h,
        "lhs": lhs,
        "rhs": rhs,
        "breakdown": stat,
        "hasBreakdown": has_breakdown,
        "align": Value::Null,
        "stat": stat,
        "actor": actor,
    })
}

fn config_val_to_json(v: &ConfigValue) -> Value {
    match v {
        ConfigValue::Bool(b) => Value::Bool(*b),
        ConfigValue::Number(n) => json!(n),
        ConfigValue::String(s) => Value::String(s.clone()),
    }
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

/// Extract keystone names from PoE2 keystone-radius jewels (e.g. `From Nothing, Diamond`:
/// `"Passives in radius of <Keystone> can be Allocated without being connected to your tree"`).
fn extract_radius_keystones(item: &pob2_model::Item) -> Vec<String> {
    let mut out = Vec::new();
    const PREFIX: &str = "passives in radius of ";
    const SUFFIX: &str = " can be allocated";
    for m in &item.mods {
        let line = m.text.trim();
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find(PREFIX) {
            let start = pos + PREFIX.len();
            let rest_lower = &lower[start..];
            let end = rest_lower.find(SUFFIX).map(|i| start + i).unwrap_or(line.len());
            let ks = line[start..end].trim();
            if !ks.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(ks)) {
                out.push(ks.to_string());
            }
        }
    }
    out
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

fn xml_escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn xml_unescape_attr(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    let val = xml_unescape_attr(&tag[start..start + end]);
    let trimmed = val.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
}

fn extract_import_link(xml: &str) -> (Option<String>, Option<String>) {
    let Some(start) = xml.find("<Import ") else {
        return (None, None);
    };
    let Some(end_rel) = xml[start..].find('>') else {
        return (None, None);
    };
    let tag = &xml[start..start + end_rel + 1];
    let name = extract_xml_attr(tag, "lastCharacterName");
    let realm = extract_xml_attr(tag, "lastRealm").map(|r| r.to_ascii_lowercase());
    (name, realm)
}

#[cfg(test)]
mod import_link_tests {
    use super::*;

    #[test]
    fn extract_import_link_roundtrips_character_and_realm() {
        let xml = "<PathOfBuilding2>\n\t<Import lastRealm=\"PC\" lastCharacterName=\"spectre_build\"/>\n</PathOfBuilding2>";
        let (name, realm) = extract_import_link(xml);
        assert_eq!(name.as_deref(), Some("spectre_build"));
        assert_eq!(realm.as_deref(), Some("pc"));
        assert_eq!(extract_import_link("<PathOfBuilding2></PathOfBuilding2>"), (None, None));
    }
}
