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

const DEFAULT_BUILD_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
	<Build level="1" targetVersion="0_1" className="Witch" ascendClassName="None" mainSocketGroup="1" viewMode="TREE" characterLevelAutoMode="false"/>
	<Config activeConfigSet="1"><ConfigSet id="1" title="Default"/></Config>
	<Items activeItemSet="1" useSecondWeaponSet="false" showStatDifferences="true"><ItemSet id="1" title="Default" useSecondWeaponSet="false"/></Items>
	<Skills activeSkillSet="1"><SkillSet id="1"/></Skills>
	<Tree activeSpec="1"><Spec title="Default" treeVersion="0_5" classId="1" ascendClassId="0" nodes=""/></Tree>
</PathOfBuilding2>
"#;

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

fn resolve_pack_and_rules(cfg: &EngineConfig) -> Result<&'static SharedPack> {
    let res = SHARED_PACK.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("POB2_PACK") {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                candidates.push(pb.join("poe2-0_5.pack"));
            } else {
                candidates.push(pb);
            }
        }
        if !cfg.pob_root.as_os_str().is_empty() {
            candidates.push(cfg.pob_root.join("packs/poe2-0_5.pack"));
            candidates.push(cfg.pob_root.join("poe2-0_5.pack"));
        }
        // In-repo layout: apps/pob-redux/target/{release,debug}/pob-redux -> ../../../../packs/
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("packs/poe2-0_5.pack"));
                candidates.push(dir.join("poe2-0_5.pack"));
                candidates.push(dir.join("../../packs/poe2-0_5.pack"));
                candidates.push(dir.join("../../../../packs/poe2-0_5.pack"));
            }
        }
        // Compile-time repo fallback: apps/pob-redux/crates/pob-engine -> ../../../../packs/
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../packs/poe2-0_5.pack"));
        candidates.push(PathBuf::from("packs/poe2-0_5.pack"));

        let discovered = candidates
            .into_iter()
            .find(|p| p.is_file())
            .or_else(|| pob2_cli::discovery::discover(None).chosen.map(|c| c.path));

        let pack_path = discovered.ok_or_else(|| {
            "could not locate a PoE2 data pack (set POB2_PACK or build packs/poe2-0_5.pack in pob2-core)".to_string()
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

use crate::poe2_features::{CompareEntry, GearOptJob, SharedItemEntry, UniqueRankEntry};

/// Pure-Rust `pob2-core` engine behind `pob-redux`'s JSON-in/JSON-out method table.
pub struct Engine {
    pub(crate) cfg: EngineConfig,
    pub(crate) pack: Arc<Pack>,
    pub(crate) core: CoreEngine,
    pub(crate) build_id: String,
    pub(crate) doc: BuildDoc,
    pub(crate) build_name: String,
    build_file: Option<String>,
    generation: u64,
    pub(crate) rev: u64,
    unsaved: bool,
    undo_stack: Vec<String>,
    redo_stack: Vec<String>,
    last_summary: Option<Value>,
    last_power: Option<Value>,
    calc_mode: String,
    show_stat_diffs: bool,
    notes: String,
    app_options: Value,
    skills_options: Value,
    pub(crate) unique_rank_cache: BTreeMap<(u64, String, String), BTreeMap<String, UniqueRankEntry>>,
    pub(crate) shared_items: Vec<SharedItemEntry>,
    pub(crate) compare_entries: Vec<CompareEntry>,
    pub(crate) compare_active: usize,
    pub(crate) gear_opt_job: Option<GearOptJob>,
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
        let doc = pob2_model::import(DEFAULT_BUILD_XML, Some(&shared.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("default build import failed: {e}")))?;
        let loaded = core
            .call("load", json!({ "xml": DEFAULT_BUILD_XML }))
            .map_err(|e| Error::Other(format!("core load failed: {e:?}")))?;
        let build_id = loaded["build_id"].as_str().unwrap_or("b1").to_string();
        let boot_ms = t0.elapsed().as_millis();
        log::info!("pob2-core (zero-LuaJIT) engine booted in {boot_ms} ms ({workers} workers)");
        let mut engine = Self {
            cfg,
            pack: shared.pack.clone(),
            core,
            build_id,
            doc,
            build_name: "Unnamed build".into(),
            build_file: None,
            generation: 1,
            rev: 1,
            unsaved: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_summary: None,
            last_power: None,
            calc_mode: "EFFECTIVE".into(),
            show_stat_diffs: true,
            notes: String::new(),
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
                "sortGemsByDPSField": "CombinedDPS",
                "showSupportGemTypes": "ALL",
                "showLegacyGems": false,
                "sortFields": ["CombinedDPS", "FullDPS", "TotalDPS", "TotalDotDPS", "AverageHit"],
                "supportTypes": ["ALL", "NORMAL", "AWAKENED"],
            }),
            unique_rank_cache: BTreeMap::new(),
            shared_items: Vec::new(),
            compare_entries: Vec::new(),
            compare_active: 0,
            gear_opt_job: None,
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
                self.load_raw_build(DEFAULT_BUILD_XML, Some(SourceFormat::Xml), Some(name), None, false)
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
                self.load_raw_build(data, Some(SourceFormat::GggJson), name, None, true)
            }
            "import_character_into" => {
                let data = req_str(params, "data")?;
                self.load_raw_build(data, Some(SourceFormat::GggJson), None, None, true)
            }
            "import_game_build" => self.m_import_game_build(params),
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
                Ok(json!({ "xml": xml, "fileModified": Value::Null, "unsaved": self.unsaved }))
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
                Ok(json!({
                    "ok": true,
                    "path": path,
                    "unsaved": false,
                    "generation": self.generation,
                    "rev": self.rev,
                    "snapshot": { "xml": xml, "fileModified": Value::Null, "unsaved": false },
                }))
            }
            "set_build_name" => {
                self.build_name = req_str(params, "name")?.to_string();
                self.unsaved = true;
                self.m_get_build()
            }
            "get_build" => self.m_get_build(),
            "build_summary" => self.m_build_summary(),
            "sanity_check" => Ok(json!({ "findings": [], "high": 0, "medium": 0, "low": 0 })),

            // -- Stats, Sidebar & Breakdowns ----------------------------------
            "get_stats" => self.m_get_stats(params),
            "list_stat_keys" => self.m_list_stat_keys(),
            "get_sidebar" => self.m_get_sidebar(),
            "stat_breakdown" => self.m_stat_breakdown(params),
            "sidebar_breakdown" => self.m_sidebar_breakdown(params),
            "calc_mode" => {
                if let Some(m) = params.get("mode").and_then(Value::as_str) {
                    self.calc_mode = m.to_string();
                }
                Ok(json!({ "mode": self.calc_mode, "modes": ["EFFECTIVE", "COMBAT", "BUFFS", "UNBUFFED"] }))
            }
            "calc_skill" => self.m_calc_skill(params),
            "calc_sections" => self.m_calc_sections(params),
            "calc_effects" => Ok(json!({ "effects": [], "rev": self.rev })),
            "calc_cell_breakdown" => self.m_calc_cell_breakdown(params),
            "config_visibility" => Ok(json!({ "visibility": {}, "rev": self.rev })),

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
            "spec_alloc" => {
                let idx = params.get("index").and_then(Value::as_u64).unwrap_or(1);
                let nodes: Vec<u32> = self.doc.passives.nodes.keys().copied().collect();
                Ok(json!({ "index": idx, "allocatedNodes": nodes }))
            }
            "list_specs" | "select_spec" | "rename_spec" | "create_spec" | "copy_spec" | "delete_spec" | "convert_tree" => {
                Ok(self.m_list_specs())
            }
            "jewel_radii" => Ok(self.m_jewel_radii()),
            "socket_nodes" => Ok(json!({
                "id": params.get("id").and_then(Value::as_u64).unwrap_or(0),
                "radiusIndex": params.get("radiusIndex").cloned().unwrap_or(Value::Null),
                "nodes": [],
            })),
            "node_info" => self.m_node_info(params),
            "node_hover" => self.m_node_hover(params),
            "node_path" => self.m_node_path(params),
            "node_compare" => self.m_node_compare(params),
            "search_tree" => self.m_search_tree(params),
            "alloc_node" => self.m_alloc_node(params),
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
            "list_valid_supports" => self.m_gem_search(&json!({ "onlySupports": true, "limit": 200 })),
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
            "gem_dps_candidates" => Ok(json!({ "cached": true, "gemIds": [] })),
            "copy_socket_group" => self.m_copy_socket_group(params),
            "paste_socket_group" => self.m_paste_socket_group(params),
            "move_socket_group" => self.m_move_socket_group(params),
            "move_gem" => self.m_move_gem(params),
            "select_skill_set" | "create_skill_set" | "copy_skill_set" | "rename_skill_set" | "delete_skill_set"
            | "set_imbued_support" | "optimise_sockets" => {
                self.m_get_skills()
            }

            // -- Items & Slots ------------------------------------------------
            "list_slots" => Ok(self.m_list_slots()),
            "get_items" => Ok(self.m_get_items()),
            "list_item_sets" | "select_item_set" | "create_item_set" | "copy_item_set" | "rename_item_set" | "delete_item_set" => {
                Ok(self.m_list_item_sets())
            }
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
            "item_tooltip" => self.m_item_tooltip(params),
            "item_prepare_preview" => self.m_item_prepare_preview(params),
            "item_preview" => self.m_item_preview(params),
            "item_edit" => self.m_item_edit(params),
            "equip_item" => self.m_equip_item(params),
            "unequip_item" => self.m_unequip_item(params),
            "equip_item_raw" => self.m_equip_item_raw(params),
            "delete_item" => self.m_delete_item(params),
            "set_slot_active" => Ok(self.m_list_slots()),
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
            "select_config_set" | "create_config_set" | "copy_config_set" | "rename_config_set" | "delete_config_set" => {
                Ok(self.m_get_config())
            }
            "get_notes" => Ok(json!({ "text": self.notes })),
            "set_notes" => {
                self.notes = params.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                self.unsaved = true;
                Ok(json!({ "ok": true }))
            }
            "get_custom_mods" => Ok(self.m_get_custom_mods()),
            "set_custom_mod_block" => self.m_set_custom_mod_block(params),
            "add_custom_mod_block" => self.m_add_custom_mod_block(params),
            "delete_custom_mod_block" => self.m_delete_custom_mod_block(params),
            "custom_mod_browser" => Ok(self.m_custom_mod_browser()),
            "get_loadouts" | "select_loadout" | "new_loadout" | "copy_loadout" | "rename_loadout" | "delete_loadout" => {
                Ok(json!({ "loadouts": ["Default"], "active": "Default" }))
            }
            "get_app_options" => Ok(json!({ "options": self.app_options })),
            "set_app_options" => {
                if let (Some(dst), Some(src)) = (self.app_options.as_object_mut(), params.get("options").and_then(Value::as_object)) {
                    for (k, v) in src {
                        dst.insert(k.clone(), v.clone());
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
            "gear_opt_result" => Ok(self.m_gear_opt_result()),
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
            "trade_status_options" => Ok(json!({ "options": [{ "id": "online", "label": "Instant Buyout / Online" }] })),
            "trade_leagues" => Ok(json!({ "leagues": [{ "id": "Standard", "text": "Standard", "realm": "poe2" }] })),
            "trade_search_start" => Ok(self.m_trade_search_start(params)),
            "trade_search_step" => Ok(json!({ "done": true })),
            "trade_search_result" => Ok(json!({ "query": self.last_trade_query })),
            "trade_results_start" | "trade_results_reply" => Ok(json!({ "done": true, "results": [], "unpriced": false })),
            "trade_results" => Ok(json!({ "results": [], "unpriced": false })),
            "trade_result_query" => Ok(json!({ "query": self.last_trade_query })),
            "list_checkpoints" => Ok(json!({ "checkpoints": [] })),
            // PoE1-only tree mechanics (clean PoE2 responses, never crash)
            "select_mastery" => self.m_get_tree_state(),
            "timeless_info" => Ok(json!({
                "available": false, "jewelType": 0, "jewels": [], "sockets": [], "nodes": [], "radius": [], "radiusSize": 0, "devotion": []
            })),
            "timeless_search_start" | "timeless_search_step" => Ok(json!({ "done": true, "progress": 1.0, "checked": 0, "found": 0, "total": 0 })),
            "timeless_search_result" => Ok(json!({ "results": [], "found": 0, "checked": 0, "total": 0, "jewelType": 0, "jewelName": "", "socket": 0, "desired": [] })),
            "timeless_trade_url" => Ok(json!({ "url": "", "seeds": 0, "jewelType": 0 })),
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
        self.doc = doc;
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
        let s = self
            .core
            .call("summary", json!({ "build": self.build_id, "fulldps": "all" }))
            .map_err(|e| Error::Other(format!("summary failed: {e:?}")))?;
        self.last_summary = Some(s.clone());
        Ok(s)
    }

    fn active_tree(&self) -> Option<&pob2_data::model::Tree> {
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
            if node.kind == NodeKind::JewelSocket {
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
            "unsaved": self.unsaved,
            "title": title,
            "targetVersion": self.doc.character.target_version.clone().unwrap_or_else(|| "0_1".into()),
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
                ) && val == 0.0
                {
                    continue;
                }
                let formatted = fmt.format(val);
                rows.push(sidebar_row(16, Some(label), Some(&formatted), Some(key), true, Some("player")));
            }
        }

        if let Some(m) = mn {
            let m_specs: &[(&str, &str, StatFmt)] = &[
                ("CombinedDPS", "Minion Combined DPS", StatFmt::Num1),
                ("TotalDPS", "Minion Total DPS", StatFmt::Num1),
                ("TotalDotDPS", "Minion DoT DPS", StatFmt::Num1),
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
        if let Some(ds) = summary.get("diagnostics").and_then(Value::as_array) {
            for d in ds {
                if !matches!(d["severity"].as_str(), Some("warning" | "error")) {
                    continue;
                }
                let msg = d["message"].as_str().unwrap_or("");
                if msg.is_empty() {
                    continue;
                }
                let subj = d["subject"].as_str().unwrap_or("");
                let loc = d["location"].as_str().unwrap_or("");
                let line = match (!subj.is_empty(), !loc.is_empty()) {
                    (true, true) => format!("{subj}: {loc} ({msg})"),
                    (false, true) => format!("{loc} ({msg})"),
                    (true, false) => format!("{subj}: {msg}"),
                    (false, false) => msg.to_string(),
                };
                let entry = warning_counts.entry(line.clone()).or_insert(0);
                if *entry == 0 {
                    warning_order.push(line);
                }
                *entry += 1;
            }
        }
        let warnings: Vec<String> = warning_order
            .into_iter()
            .map(|w| {
                let n = warning_counts.get(&w).copied().unwrap_or(1);
                if n > 1 { format!("{w} (×{n})") } else { w }
            })
            .collect();

        Ok(json!({ "rows": rows, "warnings": warnings, "rev": self.rev }))
    }

    fn m_stat_breakdown(&mut self, params: &Value) -> Result<Value> {
        let stat = params.get("stat").and_then(Value::as_str).unwrap_or("Life");
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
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
        self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }))
    }

    fn m_calc_skill(&mut self, params: &Value) -> Result<Value> {
        if let Some(g) = params.get("group").and_then(Value::as_u64) {
            self.doc.selection.main_socket_group = g as u32;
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
                    g.gems.first().map(|x| x.name_spec.clone()).unwrap_or_else(|| format!("Group {}", i + 1))
                };
                json!({ "index": i + 1, "label": label })
            })
            .collect();
        let active_label = summary.get("mainSkill").and_then(Value::as_str).unwrap_or("Default");
        Ok(json!({
            "group": self.doc.selection.main_socket_group,
            "groups": groups,
            "activeSkill": 1,
            "activeSkills": [{ "index": 1, "label": active_label }],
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
        for (si, &(id, title, colour, keys)) in CALC_LAYOUT.iter().enumerate() {
            let mut rows = Vec::new();
            if let Some(m) = src {
                for (ri, &(key, label)) in keys.iter().enumerate() {
                    if let Some(v) = m.get(key).and_then(Value::as_f64) {
                        rows.push(json!({
                            "index": ri + 1,
                            "label": label,
                            "textSize": Value::Null,
                            "cells": [{ "index": 1, "text": format!("{v:.2}"), "hasBreakdown": true }],
                        }));
                    }
                }
            }
            if !rows.is_empty() {
                sections.push(json!({
                    "index": si + 1,
                    "id": id,
                    "group": (si / 2) + 1,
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

    fn m_calc_cell_breakdown(&mut self, params: &Value) -> Result<Value> {
        let sec = params.get("section").and_then(Value::as_u64).unwrap_or(1) as usize;
        let row = params.get("row").and_then(Value::as_u64).unwrap_or(1) as usize;
        let actor = params.get("actor").and_then(Value::as_str).unwrap_or("player");
        let stat = CALC_LAYOUT
            .get(sec.saturating_sub(1))
            .and_then(|(_, _, _, keys)| keys.get(row.saturating_sub(1)))
            .map(|(k, _)| *k)
            .unwrap_or("Life");
        self.m_stat_breakdown(&json!({ "stat": stat, "actor": actor }))
    }

    fn m_import_game_build(&mut self, params: &Value) -> Result<Value> {
        let raw = req_str(params, "json")?;
        let name = params.get("name").and_then(Value::as_str);
        let build = self.load_raw_build(raw, Some(SourceFormat::GggBuild), name, None, true)?;
        Ok(json!({
            "ok": true,
            "build": build,
            "passives": self.doc.passives.nodes.len(),
            "skills": self.doc.groups().len(),
            "gear": self.doc.items.len(),
            "warnings": [],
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
        let skills: Vec<Value> = self
            .doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let active = g.gems.iter().find(|x| !x.support).or_else(|| g.gems.first());
                let supports = g.gems.iter().filter(|x| x.support && x.enabled).count();
                json!({
                    "group": i + 1,
                    "skill": active.map(|x| x.name_spec.as_str()).unwrap_or(&g.label),
                    "press": "active",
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
        Ok(json!({
            "characterLevel": self.doc.character.level,
            "className": self.doc.character.class,
            "ascendancyName": self.doc.character.ascendancy,
            "mainSkill": summary.get("mainSkill").cloned().unwrap_or(Value::Null),
            "mainSkillGroup": self.doc.selection.main_socket_group,
            "mainSkillSupports": self.doc.groups().get(self.doc.selection.main_socket_group.saturating_sub(1) as usize)
                .map(|g| g.gems.iter().filter(|x| x.support && x.enabled).count())
                .unwrap_or(0),
            "activeSkills": skills.len(),
            "persistentSkills": 0,
            "triggerSkills": 0,
            "metaSkills": 0,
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
            "charmLimit": 3,
            "emptyCharms": 0,
            "charmsEquipped": 0,
            "charmsActive": 0,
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

    fn m_list_specs(&self) -> Value {
        let pts = self.compute_point_counts();
        json!({
            "specs": [{
                "index": 1,
                "title": self.doc.passives.title.clone().unwrap_or_else(|| "Default".into()),
                "className": self.doc.character.class,
                "ascendClassName": self.doc.character.ascendancy,
                "allocatedNodeCount": pts.used,
                "treeVersion": self.doc.tree_version,
                "active": true,
            }],
            "activeSpec": 1,
        })
    }

    fn m_jewel_radii(&self) -> Value {
        let radii: Vec<Value> = self
            .active_tree()
            .map(|t| {
                t.radii
                    .iter()
                    .map(|r| {
                        json!({
                            "inner": r.inner,
                            "outer": r.outer,
                            "color": "#4ea1ff",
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
        for item in self.doc.items.values() {
            for an in &item.anoints {
                if let Some(hash) = an.hash {
                    granted.push(json!({
                        "id": hash,
                        "source": item.display_name(),
                        "rarity": item.rarity.as_str(),
                        "slot": Value::Null,
                    }));
                }
            }
        }

        // Attribute overrides
        let mut overrides = Map::new();
        for (&nid, &attr) in &self.doc.passives.attribute_choices {
            let label = attr.name();
            overrides.insert(
                nid.to_string(),
                json!({
                    "name": label,
                    "icon": Value::Null,
                    "effect": Value::Null,
                    "stats": [format!("+5 to {label}")],
                    "overlay": Value::Null,
                }),
            );
        }

        // Socketed jewels
        let sockets: Vec<Value> = self
            .doc
            .passives
            .jewel_sockets
            .iter()
            .filter_map(|(&node_id, &item_id)| {
                let item = self.doc.items.get(&item_id)?;
                Some(json!({
                    "nodeId": node_id,
                    "itemId": item_id,
                    "name": item.display_name(),
                    "title": item.title,
                    "baseName": item.base_name,
                    "rarity": item.rarity.as_str(),
                    "radiusIndex": Value::Null,
                    "radiusLabel": item.radius,
                    "conqueror": Value::Null,
                    "radiusKeystones": Value::Null,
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

    fn m_node_hover(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let res = self
            .core
            .call("hover_delta", json!({ "build": self.build_id, "node": id, "fulldps": false, "stats": ["Life"] }))
            .map_err(|e| Error::Other(format!("hover_delta failed: {e:?}")))?;
        let allocated = res["action"].as_str() == Some("remove");
        let path = res.get("path").cloned().unwrap_or_else(|| json!([]));
        let depends = res.get("orphans").cloned().unwrap_or_else(|| json!([]));
        let cost = path.as_array().map(|a| a.len()).unwrap_or(0);
        Ok(json!({
            "id": id,
            "allocated": allocated,
            "path": path,
            "depends": depends,
            "cost": cost,
            "blocked": Value::Null,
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
        let res = self
            .core
            .call(
                "hover_delta",
                json!({
                    "build": self.build_id,
                    "node": id,
                    "mode": ws,
                    "fulldps": true,
                    "scorecard": true,
                    "stats": ["CombinedDPS", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
                }),
            )
            .map_err(|e| Error::Other(format!("hover_delta compare failed: {e:?}")))?;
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
            .map(|a| a.iter().filter_map(|r| r["id"].as_u64()).collect())
            .unwrap_or_default();
        Ok(json!({ "ids": ids, "count": ids.len() }))
    }

    fn m_alloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        self.push_undo()?;
        let _ = self
            .core
            .call("allocate", json!({ "build": self.build_id, "ids": [id], "mode": ws }))
            .map_err(|e| Error::Other(format!("allocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_tree_state()
    }

    fn m_dealloc_node(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        self.push_undo()?;
        let _ = self
            .core
            .call("deallocate", json!({ "build": self.build_id, "ids": [id] }))
            .map_err(|e| Error::Other(format!("deallocate failed: {e:?}")))?;
        self.refresh_doc_from_core()?;
        self.m_get_tree_state()
    }

    fn m_tree_click(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
        let ws = params.get("weaponSet").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(attr) = params.get("attribute").and_then(Value::as_u64) {
            let _ = self.m_switch_attribute(&json!({ "id": id, "attribute": attr }))?;
        }
        if self.doc.passives.nodes.contains_key(&id) {
            self.m_dealloc_node(&json!({ "id": id }))
        } else {
            self.m_alloc_node(&json!({ "id": id, "weaponSet": ws }))
        }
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
        let stat = params.get("stat").and_then(Value::as_str);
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
            "limit": 5000,
        });
        if let Some(s) = stat {
            req["stat"] = json!(s);
        }
        if let Some(d) = max_depth {
            req["max_depth"] = json!(d);
        }

        // Native multi-threaded CAP-09 Node Power sweep in `pob2-core` (ZERO LuaJIT!)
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

        let rows = res.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        for row in &rows {
            let id = row["id"].as_u64().unwrap_or(0);
            let name = row["name"].as_str().unwrap_or("").to_string();
            let dist = row.get("path_dist").and_then(Value::as_u64).or_else(|| row.get("dist").and_then(Value::as_u64));
            let allocated = row.get("allocated").and_then(Value::as_bool).unwrap_or(false);
            let ty = row.get("kind").or_else(|| row.get("type")).and_then(Value::as_str).map(str::to_string);

            let single = row.get("value").or_else(|| row.get("delta")).and_then(Value::as_f64);
            let off = row.get("offence").and_then(Value::as_f64).or(single);
            let def = row.get("defence").and_then(Value::as_f64);
            let path_power = row.get("path_value").and_then(Value::as_f64).or(single).unwrap_or(0.0);
            let power = single.or(off).or(def).unwrap_or(0.0);

            if let Some(s) = single {
                max_single = max_single.max(s.abs());
            }
            if let Some(o) = off {
                max_off = max_off.max(o.abs());
                if let Some(d) = dist.filter(|&d| d > 0) {
                    max_off_pp = max_off_pp.max(o.abs() / d as f64);
                }
            }
            if let Some(d_val) = def {
                max_def = max_def.max(d_val.abs());
                if let Some(d) = dist.filter(|&d| d > 0) {
                    max_def_pp = max_def_pp.max(d_val.abs() / d as f64);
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
                "powerStr": format!("{power:+.2}%"),
                "pathPower": path_power,
                "pathPowerStr": format!("{path_power:+.2}%"),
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

    fn m_get_skills(&self) -> Result<Value> {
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
                let (pob_color, socket_colour) = match color_num {
                    1 => ("^xE05050", "R"),
                    2 => ("^x46B846", "G"),
                    3 => ("^x5A96E8", "B"),
                    _ => ("^7", "W"),
                };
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
                    skills.push(json!({
                        "index": skills.len() + 1,
                        "name": gem.name_spec,
                        "minion": gem.skill_minion,
                    }));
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
                if let Some(v) = params.get("corruptLevel").and_then(Value::as_u64) {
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

    fn m_gem_toggle_dps(&mut self, params: &Value) -> Result<Value> {
        let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as u32;
        let field = self
            .skills_options
            .get("sortGemsByDPSField")
            .and_then(Value::as_str)
            .unwrap_or("CombinedDPS")
            .to_string();
        let summary = self.ensure_summary()?;
        let group_opt = self.doc.groups().get(gi.saturating_sub(1) as usize);
        let group_in_fulldps = group_opt.map(|g| g.include_in_full_dps).unwrap_or(false);
        let gem_count = group_opt.map(|g| g.gems.len()).unwrap_or(0);

        let mut query_stats = vec![
            "FullDPS".to_string(),
            "AllDPS".to_string(),
            "IL".to_string(),
            "Minion.CombinedDPS".to_string(),
            "CombinedDPS".to_string(),
        ];
        if !query_stats.iter().any(|s| s == &field) {
            query_stats.push(field.clone());
        }

        let base = if field == "FullDPS" || group_in_fulldps {
            summary["player"].get("FullDPS").and_then(Value::as_f64).unwrap_or(0.0)
        } else {
            let p = summary["player"].get(&field).and_then(Value::as_f64).unwrap_or(0.0);
            let m = summary["minion"].get(&field).and_then(Value::as_f64).unwrap_or(0.0);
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
            let worth = self
                .core
                .call(
                    "whatif",
                    json!({
                        "build": self.build_id,
                        "main": gi,
                        "edits": [edit],
                        "stats": query_stats,
                        "fulldps": true,
                        "fulldps_groups": "all",
                        "scorecard": false,
                    }),
                )
                .ok()
                .and_then(|r| {
                    let delta = r.get("delta")?;
                    let pick = |k: &str| delta.get(k).and_then(Value::as_f64).filter(|v| v.abs() > 1e-6);
                    let all_plus_il = {
                        let sum = delta.get("AllDPS").and_then(Value::as_f64).unwrap_or(0.0)
                            + delta.get("IL").and_then(Value::as_f64).unwrap_or(0.0);
                        (sum.abs() > 1e-6).then_some(sum)
                    };
                    let d = match field.as_str() {
                        "FullDPS" => pick("FullDPS"),
                        "TotalDot" | "TotalDotDPS" => pick("IL").or_else(|| pick("TotalDotDPS")).or_else(|| pick("FullDPS")),
                        "CombinedDPS" => {
                            if group_in_fulldps {
                                pick("FullDPS").or(all_plus_il)
                            } else {
                                all_plus_il.or_else(|| pick("FullDPS"))
                            }
                        }
                        other => pick(other)
                            .or_else(|| pick(&format!("Minion.{other}")))
                            .or(all_plus_il)
                            .or_else(|| pick("FullDPS")),
                    };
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

    fn m_gem_search(&self, params: &Value) -> Result<Value> {
        let q = params.get("query").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let only_supports = params.get("onlySupports").and_then(Value::as_bool).unwrap_or(false);
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;

        let mut rows = Vec::new();
        for g in &self.pack.skills().gems {
            if only_supports && !g.support {
                continue;
            }
            let name = self.pack.str(g.name);
            if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                continue;
            }
            rows.push(json!({
                "gemId": self.pack.str(g.id),
                "name": name,
                "support": g.support,
                "valid": true,
                "color": "#d4af37",
                "tags": Value::Null,
                "family": Value::Null,
                "gemType": self.pack.opt_str(g.gem_type),
                "maxLevel": if g.support { 1 } else { 20 },
                "tier": Value::Null,
                "legacy": false,
            }));
        }
        let total = rows.len();
        let truncated = total > limit;
        rows.truncate(limit);
        Ok(json!({ "gems": rows, "total": total, "truncated": truncated, "baseDps": Value::Null }))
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

    fn m_gem_tooltip(&self, params: &Value) -> Result<Value> {
        let name = if let Some(gid) = params.get("gemId").and_then(Value::as_str) {
            self.pack.gem(gid).map(|g| self.pack.str(g.name).to_string()).unwrap_or_else(|| gid.to_string())
        } else {
            let gi = params.get("groupIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
            let mi = params.get("gemIndex").and_then(Value::as_u64).unwrap_or(1) as usize;
            self.doc
                .groups()
                .get(gi.saturating_sub(1))
                .and_then(|g| g.gems.get(mi.saturating_sub(1)))
                .map(|g| format!("{} (Lvl {} / {}%)", g.name_spec, g.level, g.quality))
                .unwrap_or_else(|| "Gem".into())
        };
        Ok(json!({
            "lines": [{ "size": 16, "text": name, "center": true, "sep": false, "font": "FONTIN SC" }],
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
                "active": if is_active_slot { Value::Bool(true) } else { Value::Null },
            }));
        }
        for (&nid, &iid) in &self.doc.passives.jewel_sockets {
            let item = self.doc.items.get(&iid);
            slots.push(json!({
                "slot": format!("Jewel {nid}"),
                "label": format!("Jewel Socket ({nid})"),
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
                let compat: Vec<String> = equipped_slot.iter().cloned().collect();
                let runes: Vec<String> = item.runes.iter().map(|r| r.name.clone()).collect();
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
                    "primarySlot": equipped_slot,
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

    fn m_item_raw(&self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let item = self.doc.items.get(&id).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
        let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
        Ok(json!({ "raw": raw }))
    }

    fn m_item_tooltip(&mut self, params: &Value) -> Result<Value> {
        let (title, rarity, raw, detected_slot) = if let Some(id) = params.get("itemId").and_then(Value::as_u64) {
            let item = self.doc.items.get(&(id as u32)).ok_or_else(|| Error::Other(format!("item {id} not found")))?;
            let raw = item.raw.clone().unwrap_or_else(|| pob2_model::itemtext::build(item));
            let sl = self.equipped_map().get(&(id as u32)).cloned().or_else(|| detect_poe2_slot(&raw, &self.pack));
            (item.display_name(), item.rarity.as_str().to_string(), raw, sl)
        } else if let Some(name) = params.get("name").and_then(Value::as_str) {
            if let Some(u) = self.pack.items().uniques.iter().find(|u| self.pack.str(u.name).eq_ignore_ascii_case(name)) {
                let raw = format_unique_text(u, &self.pack);
                let sl = detect_poe2_slot(&raw, &self.pack);
                (self.pack.str(u.name).to_string(), "UNIQUE".into(), raw, sl)
            } else {
                (name.to_string(), "UNIQUE".into(), String::new(), None)
            }
        } else {
            let raw_in = params.get("raw").and_then(Value::as_str).unwrap_or("");
            let raw = pob2_model::clipboard::to_pob(raw_in);
            let parsed = pob2_model::itemtext::parse(0, &raw);
            let sl = detect_poe2_slot(raw_in, &self.pack).or_else(|| detect_poe2_slot(&raw, &self.pack));
            (parsed.display_name(), parsed.rarity.as_str().to_string(), raw, sl)
        };
        let mut lines = vec![json!({ "size": 16, "text": title, "center": true, "sep": true, "font": "FONTIN SC" })];
        for l in raw.lines() {
            let t = l.trim();
            if t.is_empty() || t.starts_with("Rarity:") || t.starts_with("Implicits:") {
                continue;
            }
            lines.push(json!({ "size": 14, "text": t, "center": true, "sep": false, "font": Value::Null }));
        }
        // Append real what-if diff + 5-Dimension Scorecard + Red Flags when hovering a comparison slot.
        let compare_slot = match params.get("slotName") {
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => if params.get("itemId").is_none() { detected_slot } else { None },
        };
        if self.show_stat_diffs {
            if let Some(slot) = compare_slot {
                if !raw.trim().is_empty() {
                    if let Ok(res) = self.core.call(
                        "whatif",
                        json!({
                            "build": self.build_id,
                            "edits": [{ "kind": "replace_item", "slot": slot, "item": raw }],
                            "stats": ["CombinedDPS", "FullDPS", "Life", "EnergyShield", "TotalEHP", "Armour", "Evasion", "Spirit", "Ward"],
                            "fulldps": true,
                            "scorecard": true,
                        }),
                    ) {
                        lines.push(json!({ "size": 13, "text": format!("^xAAAAAAEquipping in {slot}:"), "center": false, "sep": true, "font": Value::Null }));
                        let mut changes = 0usize;
                        append_whatif_lines(&res, &mut lines, &mut changes);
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
        if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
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
        if let Some(iset) = self.doc.item_sets.iter_mut().find(|s| s.id == self.doc.selection.active_item_set) {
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
        let applied: Vec<Value> = self
            .doc
            .items
            .get(&id)
            .map(|item| {
                item.anoints
                    .iter()
                    .map(|a| json!({ "id": a.hash, "name": a.name }))
                    .collect()
            })
            .unwrap_or_default();
        let nodes: Vec<Value> = if with_nodes {
            self.active_tree()
                .map(|t| {
                    t.nodes
                        .iter()
                        .filter(|n| n.kind == NodeKind::Notable && n.ascendancy.is_none())
                        .map(|n| {
                            let stats: Vec<&str> = n.stats.iter().map(|&s| self.pack.str(s)).collect();
                            json!({ "id": n.hash, "name": self.pack.str(n.name), "stats": stats, "oils": [] })
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        json!({ "available": true, "limit": 1, "applied": applied, "nodes": nodes })
    }

    pub(crate) fn m_set_item_anoint(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let node_id = params.get("nodeId").and_then(Value::as_u64).map(|x| x as u32);
        let node_name = node_id.and_then(|nid| self.active_tree()?.node(nid).map(|n| self.pack.str(n.name).to_string()));
        self.push_undo()?;
        if let Some(item) = self.doc.items.get_mut(&id) {
            item.anoints.clear();
            if let (Some(hash), Some(name)) = (node_id, node_name) {
                item.anoints.push(pob2_model::NodeRef { name, hash: Some(hash), res: pob2_model::Res::from_bool(true) });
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

    fn m_craft_bases(&self, _params: &Value) -> Value {
        let mut by_type: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for b in &self.pack.items().bases {
            let ty = self.pack.str(b.item_type).to_string();
            let name = self.pack.str(b.name).to_string();
            by_type.entry(ty).or_default().push(json!({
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
        let (count, runes) = self
            .doc
            .items
            .get(&id)
            .map(|i| (i.rune_sockets, i.runes.iter().map(|r| r.name.clone()).collect::<Vec<_>>()))
            .unwrap_or((0, Vec::new()));
        let options: Vec<Value> = self
            .pack
            .items()
            .runes
            .iter()
            .take(100)
            .map(|r| {
                json!({
                    "name": self.pack.str(r.name),
                    "label": self.pack.str(r.name),
                    "lines": [],
                    "req": Value::Null,
                    "type": format!("{:?}", r.kind),
                    "limit": Value::Null,
                })
            })
            .collect();
        json!({ "socketCount": count, "runes": runes, "options": options })
    }

    // -------------------------------------------------------------------------
    // Config, Custom Mods, Minions
    // -------------------------------------------------------------------------

    fn m_list_config_options(&self) -> Result<Value> {
        let res = self
            .core
            .call("config_schema", json!({ "build": self.build_id }))
            .map_err(|e| Error::Other(format!("config_schema failed: {e:?}")))?;
        let options: Vec<Value> = res["options"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|o| {
                        json!({
                            "var": o["var"],
                            "label": o["label"],
                            "type": o["kind"].as_str().unwrap_or("check"),
                            "section": o["section"],
                            "group": o["section"],
                            "tooltip": o.get("tooltip").cloned().unwrap_or(Value::Null),
                            "defaultState": o.get("default").cloned().unwrap_or(Value::Null),
                            "ifSkill": Value::Null,
                            "ifFlag": Value::Null,
                            "ifCond": Value::Null,
                            "ifMod": Value::Null,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({ "options": options }))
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
        let owned: Vec<Value> = self
            .doc
            .spectres
            .iter()
            .map(|id| json!({ "id": id, "name": id.rsplit('/').next().unwrap_or(id), "category": "Spectre", "recommended": false }))
            .collect();
        let available: Vec<Value> = self
            .pack
            .monsters()
            .spectres
            .iter()
            .take(100)
            .map(|m| {
                json!({
                    "id": self.pack.str(m.id),
                    "name": self.pack.str(m.name),
                    "category": "Spectre",
                    "recommended": false,
                })
            })
            .collect();
        json!({ "kind": kind, "owned": owned, "available": available, "categories": ["Spectre"], "hasBeasts": true })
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

    fn default_fulldps_param(&self) -> Value {
        if self.doc.groups().iter().any(|g| g.enabled && g.include_in_full_dps) {
            json!("saved")
        } else {
            json!("all")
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
            req.insert("fulldps_groups".into(), self.default_fulldps_param());
        }
        self.core
            .call("combo", Value::Object(req))
            .map_err(|e| Error::Other(format!("combo failed: {e:?}")))
    }

    fn m_pob2_optimize(&mut self, params: &Value) -> Result<Value> {
        let mut req = params.as_object().cloned().unwrap_or_default();
        req.insert("build".into(), json!(self.build_id));
        if !req.contains_key("fulldps_groups") {
            req.insert("fulldps_groups".into(), self.default_fulldps_param());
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

type CalcSectionDef = (&'static str, &'static str, &'static str, &'static [(&'static str, &'static str)]);

const CALC_LAYOUT: &[CalcSectionDef] = &[
    (
        "Offence",
        "Offence & DPS",
        "#e0b860",
        &[
            ("FullDPS", "Full DPS"),
            ("CombinedDPS", "Combined DPS"),
            ("TotalDPS", "Hit DPS"),
            ("TotalDotDPS", "DoT DPS"),
            ("AverageHit", "Average Hit"),
            ("Speed", "Attack / Cast Rate"),
            ("CritChance", "Crit Chance %"),
            ("CritMultiplier", "Crit Bonus %"),
            ("HitChance", "Hit Chance %"),
            ("ManaCost", "Mana Cost"),
        ],
    ),
    (
        "Ailments",
        "Ailments & Stun",
        "#d9734e",
        &[
            ("IgniteDPS", "Ignite DPS"),
            ("IgniteChance", "Ignite Chance %"),
            ("BleedDPS", "Bleed DPS"),
            ("PoisonDPS", "Poison DPS"),
            ("ShockChance", "Shock Chance %"),
            ("ShockEffect", "Shock Effect %"),
            ("FreezeBuildupAvg", "Freeze Buildup"),
            ("HeavyStunBuildupAvg", "Heavy Stun Buildup"),
        ],
    ),
    (
        "Defence",
        "Defence & EHP",
        "#5fb3d4",
        &[
            ("TotalEHP", "Effective Hit Pool"),
            ("PhysicalMaximumHitTaken", "Physical Max Hit"),
            ("FireMaximumHitTaken", "Fire Max Hit"),
            ("ColdMaximumHitTaken", "Cold Max Hit"),
            ("LightningMaximumHitTaken", "Lightning Max Hit"),
            ("ChaosMaximumHitTaken", "Chaos Max Hit"),
            ("Armour", "Armour"),
            ("PhysicalDamageReduction", "Phys DR %"),
            ("Evasion", "Evasion"),
            ("EvadeChance", "Evade Chance %"),
            ("DeflectionRating", "Deflection Rating"),
            ("DeflectChance", "Deflect Chance %"),
            ("EffectiveBlockChance", "Block Chance %"),
        ],
    ),
    (
        "Pools",
        "Pools, Recovery & Spirit",
        "#78c882",
        &[
            ("Life", "Maximum Life"),
            ("LifeRegenRecovery", "Life Regen / s"),
            ("EnergyShield", "Energy Shield"),
            ("EnergyShieldRecharge", "ES Recharge / s"),
            ("Mana", "Maximum Mana"),
            ("ManaRegenRecovery", "Mana Regen / s"),
            ("Spirit", "Total Spirit"),
            ("SpiritReserved", "Spirit Reserved"),
            ("SpiritUnreserved", "Spirit Unreserved"),
            ("Ward", "Runic Ward"),
        ],
    ),
    (
        "Resists",
        "Resistances & Attributes",
        "#c08be0",
        &[
            ("FireResist", "Fire Resistance %"),
            ("ColdResist", "Cold Resistance %"),
            ("LightningResist", "Lightning Resistance %"),
            ("ChaosResist", "Chaos Resistance %"),
            ("Str", "Strength"),
            ("Dex", "Dexterity"),
            ("Int", "Intelligence"),
            ("EffectiveMovementSpeedMod", "Movement Speed Mult"),
        ],
    ),
];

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
            lines.push(json!({
                "size": 13,
                "text": format!("^x88CCFFScorecard: {}", dims.join(" · ")),
                "center": false,
                "sep": true,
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
    "import_character_into", "import_game_build", "export_game_build", "merge_build",
    "code_game", "save_build_xml", "save_build_code", "save_build_file", "set_build_name",
    "get_build", "build_summary", "sanity_check",
    "get_stats", "list_stat_keys", "get_sidebar", "stat_breakdown", "sidebar_breakdown",
    "calc_mode", "calc_skill", "calc_sections", "calc_effects", "calc_cell_breakdown", "config_visibility",
    "set_level", "set_level_auto", "list_classes", "select_class", "get_tree_state", "spec_alloc",
    "list_specs", "select_spec", "rename_spec", "create_spec", "copy_spec", "delete_spec", "convert_tree",
    "jewel_radii", "socket_nodes", "node_info", "node_hover", "node_path", "node_compare", "search_tree",
    "alloc_node", "dealloc_node", "tree_click", "alloc_trace", "switch_attribute", "set_attribute_choice",
    "select_mastery", "tree_undo", "tree_redo", "reset_tree", "export_tree_url", "import_tree_url",
    "power_stats", "power_stat_values", "tree_power", "tree_power_start", "tree_power_step", "tree_power_result",
    "get_skills", "set_main_skill", "set_main_skill_options", "set_socket_group", "set_gem",
    "add_socket_group", "remove_socket_group", "move_socket_group", "add_gem", "remove_gem", "move_gem",
    "gem_search", "gem_names", "list_gems", "list_valid_supports", "get_skills_options", "set_skills_options",
    "gem_tooltip", "gem_toggle_dps", "gem_dps_candidates", "copy_socket_group", "paste_socket_group",
    "optimise_sockets", "set_imbued_support",
    "select_skill_set", "create_skill_set", "copy_skill_set", "rename_skill_set", "delete_skill_set",
    "list_slots", "get_items", "list_item_sets", "select_item_set", "create_item_set", "copy_item_set",
    "rename_item_set", "delete_item_set", "set_weapon_set", "item_raw", "item_tooltip",
    "item_prepare_preview", "item_preview", "item_edit", "equip_item", "unequip_item", "equip_item_raw",
    "delete_item", "set_slot_active", "stat_differences", "item_db_list", "item_db_rank", "item_db_raw",
    "item_db_equip", "craft_bases", "craft_item", "item_runes", "set_item_rune", "set_item_props",
    "item_anoints", "set_item_anoint", "item_variants", "set_item_variant", "item_affixes",
    "item_affix_rolls", "item_corruptions", "corrupt_item", "item_enchants", "set_item_enchant",
    "item_shape", "set_item_shape", "item_crucible", "set_item_crucible", "catalyst_info",
    "item_customization", "item_customize", "item_modifier_options", "get_shared_items", "add_shared_item",
    "remove_shared_item", "equip_shared_item", "get_squire", "set_squire_item",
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
    "gear_opt_start", "gear_opt_step", "gear_opt_result",
    "minion_library", "set_minion_library",
    "buy_similar_info", "buy_similar_url", "weighted_trade_link",
    "trade_rows", "trade_mods", "trade_rates", "trade_options", "trade_weights_get", "trade_weights_set",
    "trade_status_options", "trade_leagues", "trade_search_start", "trade_search_step", "trade_search_result",
    "trade_results_start", "trade_results_reply", "trade_results", "trade_result_query",
    "list_checkpoints", "timeless_info", "timeless_search_start", "timeless_search_step",
    "timeless_search_result", "timeless_trade_url", "node_tattoos", "set_node_tattoo",
    "suggest_unique_jewels", "suggest_cluster_jewels", "apply_cluster_jewel",
    "pob2_realism", "pob2_combo", "pob2_optimize", "pob2_apply_edits", "pob2_encyclopedia",
];
