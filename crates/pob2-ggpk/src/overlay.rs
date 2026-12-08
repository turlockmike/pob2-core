//! Repeatable custom JSON overlay loader (`schema: "pob2-overlay/1"`, CAP-01 Phase 8).
//!
//! Enables adding or overriding custom/unreleased **uniques**, **passives**, **active skills**,
//! and **support gems** (plus optional `SkillStatMap` entries) directly into a compiled
//! `pob2_data::Pack` with full provenance and **zero Rust rebuild**.

use crate::build_pack::{build_indexes, UniqueOverlayEntry};
use crate::uniques::sha256_hex;
use pob2_data::model::*;
use pob2_data::{Interner, PackContents, Sym, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

/// Canonical schema identifier for custom JSON overlays.
pub const CUSTOM_OVERLAY_SCHEMA: &str = "pob2-overlay/1";

/// Provenance metadata carried by every `pob2-overlay/1` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverlayProvenance {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub game_version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
}

/// Custom or overridden passive skill node (`Tree::nodes`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PassiveOverlayEntry {
    pub hash: u32,
    pub name: String,
    /// One of: `"normal"`, `"notable"`, `"keystone"`, `"jewel_socket"`, `"attribute"`.
    #[serde(default = "default_passive_kind")]
    pub kind: String,
    #[serde(default)]
    pub stats: Vec<String>,
    #[serde(default)]
    pub ascendancy: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    /// Neighbor passive hashes to link bidirectionally in `Tree::edges`.
    #[serde(default)]
    pub connections: Vec<u32>,
    #[serde(default)]
    pub recipe: Vec<String>,
}

// @spec CAP-01#6
fn default_passive_kind() -> String {
    "notable".into()
}

/// Skill type reference accepted in overlays: either a `SkillType` name (e.g. `"Spell"`, `"Cold"`)
/// resolved via `SkillsSection::globals["SkillType"]` or a raw 1-based numeric ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SkillTypeRef {
    Id(u32),
    Name(String),
}

/// Custom `StatSet` block inside a `SkillOverlayEntry` or `SupportOverlayEntry`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverlayStatSet {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub base_effectiveness: f64,
    #[serde(default)]
    pub incremental_effectiveness: f64,
    #[serde(default)]
    pub damage_incremental_effectiveness: f64,
    #[serde(default)]
    pub base_flags: Vec<String>,
    #[serde(default)]
    pub base_mods: Vec<J>,
    #[serde(default)]
    pub constant_stats: Vec<(String, f64)>,
    #[serde(default)]
    pub stats: Vec<String>,
    #[serde(default)]
    pub levels: BTreeMap<String, J>,
    #[serde(default)]
    pub stat_map: BTreeMap<String, J>,
}

/// Custom or overridden active skill (creates/upserts both `Gem` and `Skill` + detail JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillOverlayEntry {
    /// Granted effect ID (e.g. `"CustomFrostNovaPlayer"`).
    pub id: String,
    /// Display name (e.g. `"Frost Nova"`).
    pub name: String,
    /// Optional gem metadata ID (defaults to `"Metadata/Items/Gems/Overlay/{id}"`).
    #[serde(default)]
    pub gem_id: Option<String>,
    #[serde(default)]
    pub gem_type: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub skill_types: Vec<SkillTypeRef>,
    #[serde(default = "default_cast_time")]
    pub cast_time: f64,
    #[serde(default)]
    pub crit_chance: Option<f64>,
    #[serde(default)]
    pub damage_effectiveness: Option<f64>,
    #[serde(default)]
    pub color: Option<f64>,
    #[serde(default)]
    pub natural_max_level: Option<f64>,
    #[serde(default)]
    pub levels: BTreeMap<String, J>,
    #[serde(default)]
    pub stat_sets: Vec<OverlayStatSet>,
    #[serde(default)]
    pub quality_stats: Vec<J>,
    #[serde(default)]
    pub minion_list: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
}

// @spec CAP-01#6
fn default_cast_time() -> f64 {
    1.0
}

/// Custom or overridden support gem (creates/upserts both `Gem` and `Skill` + detail JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportOverlayEntry {
    /// Granted effect ID (e.g. `"SupportCustomArcaneSurge"`).
    pub id: String,
    /// Display name without trailing `" Support"` (e.g. `"Arcane Surge"`).
    pub name: String,
    #[serde(default)]
    pub gem_id: Option<String>,
    #[serde(default)]
    pub support_family: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub require_skill_types: Vec<SkillTypeRef>,
    #[serde(default)]
    pub add_skill_types: Vec<SkillTypeRef>,
    #[serde(default)]
    pub exclude_skill_types: Vec<SkillTypeRef>,
    /// Optional cost multiplier in percent (e.g. `130` => `manaMultiplier: 30`).
    #[serde(default)]
    pub cost_multiplier: Option<i32>,
    #[serde(default)]
    pub color: Option<f64>,
    #[serde(default)]
    pub levels: BTreeMap<String, J>,
    #[serde(default)]
    pub stat_sets: Vec<OverlayStatSet>,
    #[serde(default)]
    pub quality_stats: Vec<J>,
    #[serde(default)]
    pub hooks: Vec<String>,
}

/// Root JSON document for `schema: "pob2-overlay/1"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomOverlay {
    pub schema: String,
    pub provenance: OverlayProvenance,
    #[serde(default)]
    pub uniques: Vec<UniqueOverlayEntry>,
    #[serde(default)]
    pub passives: Vec<PassiveOverlayEntry>,
    #[serde(default)]
    pub skills: Vec<SkillOverlayEntry>,
    #[serde(default)]
    pub supports: Vec<SupportOverlayEntry>,
    /// Optional global `SkillStatMap` additions/overrides merged into `SkillDetailsSection::stat_map`.
    #[serde(default)]
    pub skill_stat_map: BTreeMap<String, J>,
}

/// Loaded overlay file together with its source path and SHA-256 digest.
#[derive(Debug, Clone)]
pub struct LoadedOverlay {
    pub path: String,
    pub sha256: String,
    pub overlay: CustomOverlay,
}

/// Counts of entities applied by one overlay file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayAppliedCounts {
    pub uniques: usize,
    pub passives: usize,
    pub skills: usize,
    pub supports: usize,
    pub stat_map_entries: usize,
}

/// Provenance summary recorded in `PackContents::coverage_json` for one applied overlay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayProvenanceRecord {
    pub schema: String,
    pub path: String,
    pub sha256: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub game_version: String,
    pub source: String,
    pub applied: OverlayAppliedCounts,
}

/// Aggregate summary returned by `apply_overlays`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverlayApplySummary {
    pub records: Vec<OverlayProvenanceRecord>,
    pub total_uniques: usize,
    pub total_passives: usize,
    pub total_skills: usize,
    pub total_supports: usize,
    pub total_stat_map_entries: usize,
}

/// Load and validate one `pob2-overlay/1` JSON file from disk, computing its SHA-256 digest.
// @spec CAP-01#4, CAP-01#5, CAP-01#6, CAP-01#12.1
pub fn load_overlay(path: &Path) -> Result<LoadedOverlay, String> {
    let raw = fs::read(path).map_err(|e| format!("read overlay {}: {e}", path.display()))?;
    let sha256 = sha256_hex(&raw);
    let overlay: CustomOverlay = serde_json::from_slice(&raw)
        .map_err(|e| format!("parse overlay {}: {e}", path.display()))?;
    if overlay.schema != CUSTOM_OVERLAY_SCHEMA {
        return Err(format!(
            "unsupported overlay schema '{}' in {} (expected '{}')",
            overlay.schema,
            path.display(),
            CUSTOM_OVERLAY_SCHEMA
        ));
    }
    if overlay.provenance.name.trim().is_empty() {
        return Err(format!(
            "overlay {} missing required non-empty provenance.name",
            path.display()
        ));
    }
    Ok(LoadedOverlay {
        path: path.display().to_string(),
        sha256,
        overlay,
    })
}

/// Parse an overlay passive `kind` string into `(NodeKind, node_flags)`.
// @spec CAP-01#6
fn parse_passive_kind(kind: &str) -> Result<(NodeKind, u32), String> {
    match kind.to_ascii_lowercase().as_str() {
        "normal" => Ok((NodeKind::Normal, 0)),
        "notable" => Ok((NodeKind::Notable, node_flags::NOTABLE)),
        "keystone" => Ok((NodeKind::Keystone, node_flags::KEYSTONE)),
        "jewel_socket" | "jewel" => Ok((NodeKind::JewelSocket, node_flags::JEWEL_SOCKET)),
        "attribute" => Ok((NodeKind::Attribute, node_flags::ATTRIBUTE)),
        other => Err(format!("unknown passive kind '{other}' in overlay")),
    }
}

/// Resolve a `SkillTypeRef` against `SkillsSection::globals["SkillType"]`.
// @spec CAP-01#6
fn resolve_skill_type(
    r: &SkillTypeRef,
    st_by_name: &HashMap<String, u32>,
) -> Result<u32, String> {
    match r {
        SkillTypeRef::Id(id) => Ok(*id),
        SkillTypeRef::Name(name) => st_by_name
            .get(name)
            .or_else(|| st_by_name.get(&name.to_ascii_lowercase()))
            .copied()
            .ok_or_else(|| format!("unknown SkillType name '{name}' in overlay")),
    }
}

/// Fill any missing integer keys `1..=max_key` in a level map so Lua `#levels` (`level_border`)
/// resolves cleanly even when an overlay author specifies only sparse levels (e.g. `{"20": {...}}`).
// @spec CAP-01#6
fn ensure_contiguous_levels(lvls: &mut Map<String, J>) {
    let mut parsed: Vec<(u32, J)> = lvls
        .iter()
        .filter_map(|(k, v)| k.parse::<u32>().ok().filter(|&n| n > 0).map(|n| (n, v.clone())))
        .collect();
    if parsed.is_empty() {
        return;
    }
    parsed.sort_by_key(|(n, _)| *n);
    let max_lvl = parsed.last().map(|(n, _)| *n).unwrap_or(1).min(40);
    for lvl in 1..=max_lvl {
        let key = lvl.to_string();
        if !lvls.contains_key(&key) {
            let fill = parsed
                .iter()
                .rev()
                .find(|(n, _)| *n <= lvl)
                .or_else(|| parsed.first())
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| json!({}));
            lvls.insert(key, fill);
        }
    }
}

/// Convert an `OverlayStatSet` into the exact JSON structure expected by `SkillCatalog`.
// @spec CAP-01#6
fn overlay_stat_set_to_json(ss: &OverlayStatSet, default_label: &str) -> J {
    let mut obj = Map::new();
    let label = if ss.label.is_empty() {
        default_label
    } else {
        ss.label.as_str()
    };
    obj.insert("label".into(), json!(label));
    if ss.base_effectiveness != 0.0 {
        obj.insert("baseEffectiveness".into(), json!(ss.base_effectiveness));
    }
    if ss.incremental_effectiveness != 0.0 {
        obj.insert(
            "incrementalEffectiveness".into(),
            json!(ss.incremental_effectiveness),
        );
    }
    if ss.damage_incremental_effectiveness != 0.0 {
        obj.insert(
            "damageIncrementalEffectiveness".into(),
            json!(ss.damage_incremental_effectiveness),
        );
    }
    if !ss.base_flags.is_empty() {
        let mut bf = Map::new();
        for f in &ss.base_flags {
            bf.insert(f.clone(), json!(true));
        }
        obj.insert("baseFlags".into(), J::Object(bf));
    }
    if !ss.base_mods.is_empty() {
        obj.insert("baseMods".into(), J::Array(ss.base_mods.clone()));
    }
    let cstats: Vec<J> = ss
        .constant_stats
        .iter()
        .map(|(k, v)| json!([k, v]))
        .collect();
    obj.insert("constantStats".into(), J::Array(cstats));
    obj.insert("stats".into(), json!(ss.stats));
    let mut lvls = Map::new();
    for (k, v) in &ss.levels {
        lvls.insert(k.clone(), v.clone());
    }
    ensure_contiguous_levels(&mut lvls);
    obj.insert("levels".into(), J::Object(lvls));
    if !ss.stat_map.is_empty() {
        let mut sm = Map::new();
        for (k, v) in &ss.stat_map {
            sm.insert(k.clone(), v.clone());
        }
        obj.insert("statMap".into(), J::Object(sm));
    }
    J::Object(obj)
}

/// Upsert one `(Skill, detail_json)` pair into `skills` + `skill_details.details` while preserving
/// strict parallel alignment and sorted `id` ordering.
// @spec CAP-01#6
fn upsert_skill_with_detail(
    i: &mut Interner,
    skills: &mut Vec<Skill>,
    details: &mut Vec<Value>,
    skill: Skill,
    detail: Value,
) {
    if let Some(pos) = skills.iter().position(|s| s.id == skill.id) {
        skills[pos] = skill;
        if pos < details.len() {
            details[pos] = detail;
        }
    } else {
        skills.push(skill);
        details.push(detail);
    }
    // Re-sort in lockstep by `id` text.
    let mut pairs: Vec<(Skill, Value)> = skills.drain(..).zip(details.drain(..)).collect();
    pairs.sort_by(|a, b| i.get(a.0.id).cmp(i.get(b.0.id)));
    for (sk, det) in pairs {
        skills.push(sk);
        details.push(det);
    }
}

/// Upsert one `Gem` by `id` and re-sort `SkillsSection::gems` by `id`.
// @spec CAP-01#6
fn upsert_gem(i: &mut Interner, gems: &mut Vec<Gem>, gem: Gem) {
    if let Some(pos) = gems.iter().position(|g| g.id == gem.id) {
        gems[pos] = gem;
    } else {
        gems.push(gem);
    }
    gems.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
}

/// Apply one or more `LoadedOverlay` files in order to an assembled `PackContents` + `Interner`,
/// rebuilding all lookup indexes and recording full provenance into `coverage_json`.
///
/// Later overlays override earlier ones for matching unique names, passive hashes, skill IDs, or
/// stat-map keys.
// @spec CAP-01#4, CAP-01#5, CAP-01#5.4, CAP-01#6, CAP-01#12.1
pub fn apply_overlays(
    contents: &mut PackContents,
    i: &mut Interner,
    overlays: &[LoadedOverlay],
) -> Result<OverlayApplySummary, String> {
    if overlays.is_empty() {
        return Ok(OverlayApplySummary::default());
    }

    // Build SkillType name -> u32 lookup from SkillsSection::globals.
    let mut st_by_name: HashMap<String, u32> = HashMap::new();
    let globals_json = contents.skills.globals.to_json(i.table());
    if let Some(st_obj) = globals_json.get("SkillType").and_then(J::as_object) {
        for (k, v) in st_obj {
            if let Some(id) = v.as_u64() {
                st_by_name.insert(k.clone(), id as u32);
                st_by_name.insert(k.to_ascii_lowercase(), id as u32);
            }
        }
    }

    // Base names set for `Unique::base_resolved`.
    let base_names: BTreeSet<String> = contents
        .items
        .bases
        .iter()
        .map(|b| i.get(b.name).to_string())
        .collect();

    // Decode global SkillStatMap JSON once so overlay `skill_stat_map` entries can merge cleanly.
    let mut stat_map_obj: Map<String, J> = contents
        .skill_details
        .stat_map
        .to_json(i.table())
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut stat_map_dirty = false;

    let mut summary = OverlayApplySummary::default();

    for loaded in overlays {
        let ov = &loaded.overlay;
        let mut counts = OverlayAppliedCounts::default();
        let file_tag = i.intern(&format!("overlay:{}", ov.provenance.name));

        // 1. Uniques (upsert by name + variants)
        for (ord, u) in ov.uniques.iter().enumerate() {
            let new_u = Unique {
                name: i.intern(&u.name),
                base: i.intern(&u.base),
                base_resolved: base_names.contains(&u.base),
                file: file_tag,
                ordinal: ord as u32,
                variants: u.variants.iter().map(|s| i.intern(s)).collect(),
                meta: u
                    .meta
                    .iter()
                    .map(|(k, v)| (i.intern(k), i.intern(v)))
                    .collect(),
                implicits: u.implicits,
                lines: u.lines.iter().map(|s| i.intern(s)).collect(),
            };
            if let Some(pos) = contents
                .items
                .uniques
                .iter()
                .position(|ex| ex.name == new_u.name && ex.variants == new_u.variants)
            {
                contents.items.uniques[pos] = new_u;
            } else {
                contents.items.uniques.push(new_u);
            }
            counts.uniques += 1;
        }
        if !ov.uniques.is_empty() {
            contents.items.uniques.sort_by(|a, b| {
                (i.get(a.name), i.get(a.file), a.ordinal)
                    .cmp(&(i.get(b.name), i.get(b.file), b.ordinal))
            });
        }

        // 2. Passives (upsert by hash into latest tree + bidirectional edges)
        if !ov.passives.is_empty() {
            let tree = contents
                .trees
                .trees
                .first_mut()
                .ok_or("cannot apply passive overlay: Pack has no tree")?;
            for p in &ov.passives {
                let (kind, flags) = parse_passive_kind(&p.kind)?;
                let stats: Vec<Sym> = p.stats.iter().map(|s| i.intern(s)).collect();
                let asc = p.ascendancy.as_deref().map(|s| i.intern(s));
                let recipe: Vec<Sym> = p.recipe.iter().map(|s| i.intern(s)).collect();
                let conns: Vec<Connection> = p
                    .connections
                    .iter()
                    .map(|&id| Connection { id, orbit: 0 })
                    .collect();

                if let Some(existing) = tree.nodes.iter_mut().find(|n| n.hash == p.hash) {
                    existing.name = i.intern(&p.name);
                    existing.kind = kind;
                    existing.flags = flags;
                    existing.stats = stats;
                    if asc.is_some() {
                        existing.ascendancy = asc;
                    }
                    if let Some(x) = p.x {
                        existing.x = x;
                    }
                    if let Some(y) = p.y {
                        existing.y = y;
                    }
                    if !recipe.is_empty() {
                        existing.recipe = recipe;
                    }
                    for c in &conns {
                        if !existing.connections.iter().any(|ec| ec.id == c.id) {
                            existing.connections.push(c.clone());
                        }
                    }
                } else {
                    tree.nodes.push(Node {
                        hash: p.hash,
                        name: i.intern(&p.name),
                        kind,
                        flags,
                        stats,
                        ascendancy: asc,
                        group: None,
                        orbit: 0,
                        orbit_index: 0,
                        x: p.x.unwrap_or(0.0),
                        y: p.y.unwrap_or(0.0),
                        angle: 0.0,
                        icon: None,
                        string_id: Some(i.intern(&format!("overlay_{}", p.hash))),
                        recipe,
                        classes_start: Vec::new(),
                        options: Vec::new(),
                        connections: conns.clone(),
                        flavour_text: Vec::new(),
                        extra: Value::Null,
                    });
                }

                // Wire bidirectional connections & edges.
                for &nbr in &p.connections {
                    if let Some(nbr_node) = tree.nodes.iter_mut().find(|n| n.hash == nbr) {
                        if !nbr_node.connections.iter().any(|c| c.id == p.hash) {
                            nbr_node.connections.push(Connection {
                                id: p.hash,
                                orbit: 0,
                            });
                        }
                    }
                    let (a, b) = if p.hash <= nbr {
                        (p.hash, nbr)
                    } else {
                        (nbr, p.hash)
                    };
                    if !tree
                        .edges
                        .iter()
                        .any(|e| (e.a == a && e.b == b) || (e.a == b && e.b == a))
                    {
                        tree.edges.push(Edge {
                            a,
                            b,
                            orbit: 0,
                            kind: EdgeKind::Line,
                            arc: None,
                        });
                    }
                }
                counts.passives += 1;
            }
            tree.nodes.sort_by_key(|n| n.hash);
            tree.edges.sort_by_key(|e| (e.a.min(e.b), e.a.max(e.b)));
            tree.edges
                .dedup_by(|a, b| a.a.min(a.b) == b.a.min(b.b) && a.a.max(a.b) == b.a.max(b.b));
        }

        // 3. Active Skills
        for sk in &ov.skills {
            let mut st_ids: Vec<u32> = Vec::with_capacity(sk.skill_types.len());
            for r in &sk.skill_types {
                st_ids.push(resolve_skill_type(r, &st_by_name)?);
            }
            st_ids.sort_unstable();
            st_ids.dedup();

            let mut detail_map = Map::new();
            detail_map.insert("name".into(), json!(sk.name));
            detail_map.insert("castTime".into(), json!(sk.cast_time));
            let mut st_obj = Map::new();
            for &id in &st_ids {
                st_obj.insert(id.to_string(), json!(true));
            }
            detail_map.insert("skillTypes".into(), J::Object(st_obj));

            let mut levels_obj = Map::new();
            if sk.levels.is_empty() {
                let mut l20 = Map::new();
                l20.insert("levelRequirement".into(), json!(1));
                if let Some(crit) = sk.crit_chance {
                    l20.insert("critChance".into(), json!(crit));
                }
                if let Some(de) = sk.damage_effectiveness {
                    l20.insert("damageEffectiveness".into(), json!(de));
                }
                levels_obj.insert("1".into(), J::Object(l20.clone()));
                levels_obj.insert("20".into(), J::Object(l20));
            } else {
                for (k, v) in &sk.levels {
                    let mut lo = v.as_object().cloned().unwrap_or_default();
                    if let Some(crit) = sk.crit_chance {
                        lo.entry("critChance".to_string()).or_insert_with(|| json!(crit));
                    }
                    if let Some(de) = sk.damage_effectiveness {
                        lo.entry("damageEffectiveness".to_string())
                            .or_insert_with(|| json!(de));
                    }
                    levels_obj.insert(k.clone(), J::Object(lo));
                }
            }
            ensure_contiguous_levels(&mut levels_obj);
            let level_count = levels_obj.len() as u32;
            detail_map.insert("levels".into(), J::Object(levels_obj));

            let stat_sets: Vec<J> = sk
                .stat_sets
                .iter()
                .map(|ss| overlay_stat_set_to_json(ss, &sk.name))
                .collect();
            let stat_set_count = stat_sets.len() as u32;
            detail_map.insert("statSets".into(), J::Array(stat_sets));
            if !sk.quality_stats.is_empty() {
                detail_map.insert("qualityStats".into(), J::Array(sk.quality_stats.clone()));
            }
            if !sk.minion_list.is_empty() {
                detail_map.insert("minionList".into(), json!(sk.minion_list));
            }

            let skill_rec = Skill {
                id: i.intern(&sk.id),
                name: i.intern(&sk.name),
                file: Some(file_tag),
                support: false,
                hidden: false,
                color: sk.color.or(Some(3.0)),
                cast_time: Some(sk.cast_time),
                skill_types: st_ids,
                minion_list: sk.minion_list.iter().map(|s| i.intern(s)).collect(),
                hooks: sk.hooks.iter().map(|s| i.intern(s)).collect(),
                level_count,
                stat_set_count,
            };
            let detail_val = Value::from_json(&J::Object(detail_map), i);
            upsert_skill_with_detail(
                i,
                &mut contents.skills.skills,
                &mut contents.skill_details.details,
                skill_rec,
                detail_val,
            );

            let gem_id_str = sk
                .gem_id
                .clone()
                .unwrap_or_else(|| format!("Metadata/Items/Gems/Overlay/{}", sk.id));
            let tag_str = if sk.tags.is_empty() {
                None
            } else {
                Some(i.intern(&sk.tags.join(", ")))
            };
            let gem = Gem {
                id: i.intern(&gem_id_str),
                name: i.intern(&sk.name),
                base_type_name: Some(i.intern(&sk.name)),
                game_id: i.intern(&gem_id_str),
                variant_id: i.intern(&sk.id),
                granted_effect_id: i.intern(&sk.id),
                additional_granted_effects: Vec::new(),
                additional_stat_sets: Vec::new(),
                support: false,
                tags: sk.tags.iter().map(|t| i.intern(t)).collect(),
                gem_type: sk.gem_type.as_deref().map(|t| i.intern(t)),
                tag_string: tag_str,
                gem_family: Vec::new(),
                req_str: 0.0,
                req_dex: 0.0,
                req_int: 0.0,
                tier: 1.0,
                natural_max_level: sk.natural_max_level.unwrap_or(20.0),
                extra: Value::Null,
            };
            upsert_gem(i, &mut contents.skills.gems, gem);
            counts.skills += 1;
        }

        // 4. Support Gems
        for sup in &ov.supports {
            let mut req_ids = Vec::with_capacity(sup.require_skill_types.len());
            for r in &sup.require_skill_types {
                req_ids.push(resolve_skill_type(r, &st_by_name)?);
            }
            let mut add_ids = Vec::with_capacity(sup.add_skill_types.len());
            for r in &sup.add_skill_types {
                add_ids.push(resolve_skill_type(r, &st_by_name)?);
            }
            let mut exc_ids = Vec::with_capacity(sup.exclude_skill_types.len());
            for r in &sup.exclude_skill_types {
                exc_ids.push(resolve_skill_type(r, &st_by_name)?);
            }

            let mut detail_map = Map::new();
            detail_map.insert("name".into(), json!(sup.name));
            detail_map.insert("support".into(), json!(true));
            detail_map.insert("requireSkillTypes".into(), json!(req_ids));
            detail_map.insert("addSkillTypes".into(), json!(add_ids));
            detail_map.insert("excludeSkillTypes".into(), json!(exc_ids));
            if !sup.support_family.is_empty() {
                detail_map.insert("gemFamily".into(), json!(sup.support_family));
            }

            let mut levels_obj = Map::new();
            let mana_mult = sup.cost_multiplier.map(|m| m - 100).filter(|&m| m != 0);
            if sup.levels.is_empty() {
                let mut l1 = Map::new();
                l1.insert("levelRequirement".into(), json!(1));
                if let Some(mm) = mana_mult {
                    l1.insert("manaMultiplier".into(), json!(mm));
                }
                levels_obj.insert("1".into(), J::Object(l1));
            } else {
                for (k, v) in &sup.levels {
                    let mut lo = v.as_object().cloned().unwrap_or_default();
                    if let Some(mm) = mana_mult {
                        lo.entry("manaMultiplier".to_string())
                            .or_insert_with(|| json!(mm));
                    }
                    levels_obj.insert(k.clone(), J::Object(lo));
                }
            }
            ensure_contiguous_levels(&mut levels_obj);
            let level_count = levels_obj.len() as u32;
            detail_map.insert("levels".into(), J::Object(levels_obj));

            let stat_sets: Vec<J> = sup
                .stat_sets
                .iter()
                .map(|ss| overlay_stat_set_to_json(ss, &sup.name))
                .collect();
            let stat_set_count = stat_sets.len() as u32;
            detail_map.insert("statSets".into(), J::Array(stat_sets));
            if !sup.quality_stats.is_empty() {
                detail_map.insert("qualityStats".into(), J::Array(sup.quality_stats.clone()));
            }

            let skill_rec = Skill {
                id: i.intern(&sup.id),
                name: i.intern(&sup.name),
                file: Some(file_tag),
                support: true,
                hidden: false,
                color: sup.color.or(Some(3.0)),
                cast_time: None,
                skill_types: Vec::new(),
                minion_list: Vec::new(),
                hooks: sup.hooks.iter().map(|s| i.intern(s)).collect(),
                level_count,
                stat_set_count,
            };
            let detail_val = Value::from_json(&J::Object(detail_map), i);
            upsert_skill_with_detail(
                i,
                &mut contents.skills.skills,
                &mut contents.skill_details.details,
                skill_rec,
                detail_val,
            );

            let gem_id_str = sup
                .gem_id
                .clone()
                .unwrap_or_else(|| format!("Metadata/Items/Gems/SupportGem/Overlay/{}", sup.id));
            let base_name = if sup.name.ends_with(" Support") {
                sup.name.clone()
            } else {
                format!("{} Support", sup.name)
            };
            let gem = Gem {
                id: i.intern(&gem_id_str),
                name: i.intern(&sup.name),
                base_type_name: Some(i.intern(&base_name)),
                game_id: i.intern(&gem_id_str),
                variant_id: i.intern(&sup.id),
                granted_effect_id: i.intern(&sup.id),
                additional_granted_effects: Vec::new(),
                additional_stat_sets: Vec::new(),
                support: true,
                tags: sup.tags.iter().map(|t| i.intern(t)).collect(),
                gem_type: Some(i.intern("Support")),
                tag_string: if sup.tags.is_empty() {
                    None
                } else {
                    Some(i.intern(&sup.tags.join(", ")))
                },
                gem_family: sup.support_family.iter().map(|f| i.intern(f)).collect(),
                req_str: 0.0,
                req_dex: 0.0,
                req_int: 0.0,
                tier: 1.0,
                natural_max_level: 1.0,
                extra: Value::Null,
            };
            upsert_gem(i, &mut contents.skills.gems, gem);
            counts.supports += 1;
        }

        // 5. Global SkillStatMap additions
        for (k, v) in &ov.skill_stat_map {
            stat_map_obj.insert(k.clone(), v.clone());
            stat_map_dirty = true;
            counts.stat_map_entries += 1;
        }

        summary.total_uniques += counts.uniques;
        summary.total_passives += counts.passives;
        summary.total_skills += counts.skills;
        summary.total_supports += counts.supports;
        summary.total_stat_map_entries += counts.stat_map_entries;

        summary.records.push(OverlayProvenanceRecord {
            schema: ov.schema.clone(),
            path: loaded.path.clone(),
            sha256: loaded.sha256.clone(),
            name: ov.provenance.name.clone(),
            version: ov.provenance.version.clone(),
            author: ov.provenance.author.clone(),
            game_version: ov.provenance.game_version.clone(),
            source: ov.provenance.source.clone(),
            applied: counts,
        });
    }

    if stat_map_dirty {
        contents.skill_details.stat_map = Value::from_json(&J::Object(stat_map_obj), i);
    }

    // Rebuild lookup indexes so every overlay unique/passive/skill/support resolves immediately.
    contents.indexes = build_indexes(
        i,
        &contents.trees.trees,
        &contents.skills.gems,
        &contents.items.uniques,
        &contents.monsters.spectres,
        &contents.monsters.minions,
        &contents.config.options,
    );

    // Record full overlay provenance inside `PackContents::coverage_json`.
    let mut cov: J = serde_json::from_str(&contents.coverage_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = cov.as_object_mut() {
        obj.insert("overlays".into(), json!(summary.records));
        if let Some(counts_obj) = obj.get_mut("counts").and_then(J::as_object_mut) {
            if let Some(t0) = contents.trees.trees.first() {
                counts_obj.insert("tree_nodes".into(), json!(t0.nodes.len()));
                counts_obj.insert("tree_edges".into(), json!(t0.edges.len()));
            }
            counts_obj.insert("uniques".into(), json!(contents.items.uniques.len()));
            counts_obj.insert("gems".into(), json!(contents.skills.gems.len()));
            counts_obj.insert("skills".into(), json!(contents.skills.skills.len()));
        }
    }
    contents.coverage_json = serde_json::to_string_pretty(&cov).unwrap_or_else(|_| "{}".into());

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_calc::{
        evaluate_build_phase1, evaluate_build_phase2, BuildOptions, GameData, Phase2Options,
        SkillCatalog, TreeData,
    };
    use pob2_data::{HeaderMeta, Pack};
    use pob2_mods::ModParser;

    // @spec CAP-01#4, CAP-01#5, CAP-01#5.4, CAP-01#6, CAP-01#12.1
    #[test]
    fn custom_overlay_injects_unique_passive_skill_support_and_evaluates_in_calc_offline() {
        // Minimal synthetic base pack (1 class Witch, 1 start node hash=100, 1 Ring base, SkillType globals)
        let mut i = Interner::new();
        let ver = i.intern("0_5");
        let witch = i.intern("Witch");
        let start_node = Node {
            hash: 100,
            name: i.intern("Witch Start"),
            kind: NodeKind::ClassStart,
            flags: node_flags::CLASS_START,
            stats: Vec::new(),
            ascendancy: None,
            group: Some(1),
            orbit: 0,
            orbit_index: 0,
            x: 0.0,
            y: 0.0,
            angle: 0.0,
            icon: None,
            string_id: Some(i.intern("witch_start")),
            recipe: Vec::new(),
            classes_start: vec![witch],
            options: Vec::new(),
            connections: Vec::new(),
            flavour_text: Vec::new(),
            extra: Value::Null,
        };
        let tree = Tree {
            version: ver,
            nodes: vec![start_node],
            groups: vec![Group {
                id: 1,
                x: 0.0,
                y: 0.0,
                orbits: vec![0],
                nodes: vec![100],
                extra: Value::Null,
            }],
            edges: Vec::new(),
            jewel_slots: Vec::new(),
            classes: vec![Class {
                index: 0,
                name: witch,
                integer_id: 0,
                base_str: 7.0,
                base_dex: 7.0,
                base_int: 15.0,
                ascendancies: Vec::new(),
                start_node: Some(100),
                extra: Value::Null,
            }],
            radii: Vec::new(),
            constants: TreeConstants {
                orbit_radii: vec![0.0, 82.0],
                skills_per_orbit: vec![1, 12],
                orbit_angles: vec![vec![0.0], vec![0.0]],
                pss_centre_inner_radius: 130.0,
                extra: Value::Null,
            },
            bounds: Bounds {
                min_x: -100.0,
                min_y: -100.0,
                max_x: 100.0,
                max_y: 100.0,
            },
            extra: Value::Null,
        };
        let ring_base = Base {
            name: i.intern("Gold Ring"),
            file: i.intern("ring"),
            item_type: i.intern("Ring"),
            sub_type: None,
            tags: vec![i.intern("ring")],
            implicit: None,
            quality: None,
            socket_limit: None,
            spirit: None,
            charm_limit: None,
            hidden: false,
            extra: Value::Null,
        };
        let globals = Value::from_json(
            &json!({
                "SkillType": {
                    "Spell": 1,
                    "Damage": 2,
                    "Cold": 3,
                    "Area": 4
                },
                "ModFlag": {
                    "Attack": 1,
                    "Spell": 2,
                    "Hit": 4,
                    "Cast": 16,
                    "Area": 512
                }
            }),
            &mut i,
        );
        let constants = Value::from_json(
            &json!({
                "data_lua": {
                    "misc": {
                        "ServerTickRate": 30.0,
                        "BaseCritMultiplier": 100.0
                    }
                },
                "misc_data": {
                    "gameConstants": {
                        "BaseLife": 28.0,
                        "LifePerLevel": 12.0,
                        "LifePerStr": 2.0,
                        "BaseMana": 34.0,
                        "ManaPerLevel": 4.0,
                        "ManaPerInt": 2.0,
                        "BaseEnergyShield": 0.0
                    },
                    "characterConstants": {
                        "base_maximum_fire_damage_resistance_%": 75.0,
                        "base_maximum_cold_damage_resistance_%": 75.0,
                        "base_maximum_lightning_damage_resistance_%": 75.0,
                        "base_maximum_chaos_damage_resistance_%": 75.0
                    }
                }
            }),
            &mut i,
        );
        let mut contents = PackContents {
            trees: TreesSection {
                trees: vec![tree],
                latest: Some(ver),
            },
            items: ItemsSection {
                bases: vec![ring_base],
                ..ItemsSection::default()
            },
            skills: SkillsSection {
                gems: Vec::new(),
                skills: Vec::new(),
                globals,
            },
            skill_details: SkillDetailsSection {
                details: Vec::new(),
                stat_map: Value::from_json(&json!({}), &mut i),
            },
            constants,
            coverage_json: r#"{"source":"synthetic-test","counts":{}}"#.into(),
            ..PackContents::default()
        };

        // Write a real `pob2-overlay/1` JSON file containing a custom unique, passive, skill, and support!
        let overlay_json = json!({
            "schema": "pob2-overlay/1",
            "provenance": {
                "name": "unreleased-0.6-preview",
                "version": "1.0.0",
                "author": "pob2-core-test",
                "game_version": "0.5.5h",
                "description": "Custom unique, passive, active skill, and support gem without Rust rebuild",
                "source": "offline-unit-test"
            },
            "uniques": [
                {
                    "name": "Band of the Frostweaver",
                    "base": "Gold Ring",
                    "implicits": 0,
                    "lines": [
                        "+80 to maximum Life",
                        "+25 to Intelligence"
                    ]
                }
            ],
            "passives": [
                {
                    "hash": 999001,
                    "name": "Glacial Mastery Preview",
                    "kind": "notable",
                    "stats": [
                        "+40 to maximum Life",
                        "+20 to Intelligence"
                    ],
                    "x": 50.0,
                    "y": 0.0,
                    "connections": [100]
                }
            ],
            "skill_stat_map": {
                "custom_cold_min": [
                    { "$ctor": "skill", "name": "SkillData", "key": "ColdMin", "type": "LIST", "flags": 0, "keywordFlags": 0, "tags": [] }
                ],
                "custom_cold_max": [
                    { "$ctor": "skill", "name": "SkillData", "key": "ColdMax", "type": "LIST", "flags": 0, "keywordFlags": 0, "tags": [] }
                ],
                "custom_support_more_cold": [
                    { "$ctor": "mod", "name": "ColdDamage", "type": "MORE", "flags": 0, "keywordFlags": 0, "tags": [] }
                ]
            },
            "skills": [
                {
                    "id": "CustomGlacialPulsePlayer",
                    "name": "Glacial Pulse",
                    "skill_types": ["Spell", "Damage", "Cold", "Area"],
                    "cast_time": 1.0,
                    "crit_chance": 10.0,
                    "levels": {
                        "20": { "levelRequirement": 1, "critChance": 10.0 }
                    },
                    "stat_sets": [
                        {
                            "label": "Glacial Pulse",
                            "base_flags": ["spell", "hit", "area"],
                            "constant_stats": [
                                ["custom_cold_min", 100.0],
                                ["custom_cold_max", 200.0]
                            ],
                            "stats": [],
                            "levels": { "20": {} }
                        }
                    ]
                }
            ],
            "supports": [
                {
                    "id": "SupportCustomCryoAmp",
                    "name": "Cryo Amplification",
                    "require_skill_types": ["Spell"],
                    "cost_multiplier": 125,
                    "levels": { "1": { "levelRequirement": 1 } },
                    "stat_sets": [
                        {
                            "label": "Cryo Amplification",
                            "constant_stats": [
                                ["custom_support_more_cold", 50.0]
                            ],
                            "stats": [],
                            "levels": { "1": {} }
                        }
                    ]
                }
            ]
        });

        let dir = std::env::temp_dir().join("pob2_ggpk_overlay_test");
        let _ = fs::create_dir_all(&dir);
        let ov_path = dir.join("preview.overlay.json");
        fs::write(&ov_path, serde_json::to_string_pretty(&overlay_json).unwrap()).unwrap();

        let loaded = load_overlay(&ov_path).expect("load_overlay");
        let summary = apply_overlays(&mut contents, &mut i, &[loaded]).expect("apply_overlays");
        assert_eq!(summary.total_uniques, 1);
        assert_eq!(summary.total_passives, 1);
        assert_eq!(summary.total_skills, 1);
        assert_eq!(summary.total_supports, 1);
        assert_eq!(summary.total_stat_map_entries, 3);

        contents.symbols = i.finish();
        let meta = HeaderMeta {
            game_version: "0.5.5h".into(),
            fork_commit: "overlay-test".into(),
            exporter_version: "pob2-ggpk/test".into(),
            ir_schema: 1,
            tree_versions: vec!["0_5".into()],
            latest_tree_version: "0_5".into(),
        };
        let (bytes, _) = contents.encode(&meta).expect("encode");
        let pack = Pack::from_bytes(bytes).expect("from_bytes");
        pack.verify().expect("verify");

        // Verify provenance persisted in `Pack::coverage_json()`
        let cov: J =
            serde_json::from_str(pack.coverage_json().expect("coverage_json")).expect("cov json");
        let ov_arr = cov["overlays"].as_array().expect("overlays provenance");
        assert_eq!(ov_arr.len(), 1);
        assert_eq!(ov_arr[0]["name"], "unreleased-0.6-preview");
        assert_eq!(ov_arr[0]["applied"]["skills"], 1);
        assert_eq!(ov_arr[0]["applied"]["supports"], 1);
        assert_eq!(ov_arr[0]["applied"]["passives"], 1);
        assert_eq!(ov_arr[0]["applied"]["uniques"], 1);

        // Verify lookup indexes resolve all 4 custom entities cleanly
        assert_eq!(pack.items().uniques.len(), 1);
        assert_eq!(pack.str(pack.items().uniques[0].name), "Band of the Frostweaver");
        assert!(pack.items().uniques[0].base_resolved);
        assert!(pack.trees()[0].node(999001).is_some());
        assert_eq!(pack.trees()[0].edges.len(), 1);

        // Evaluate a build using the custom passive, custom unique, custom active skill, AND custom support!
        let build_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="1" targetVersion="0_1" className="Witch" mainSocketGroup="1"/>
  <Tree activeSpec="1">
    <Spec treeVersion="0_5" classId="0" ascendClassId="0" nodes="100,999001"/>
  </Tree>
  <Items activeItemSet="1">
    <Item id="1">
Rarity: UNIQUE
Band of the Frostweaver
Gold Ring
+80 to maximum Life
+25 to Intelligence
    </Item>
    <ItemSet id="1">
      <Slot name="Ring 1" itemId="1"/>
    </ItemSet>
  </Items>
  <Skills activeSkillSet="1">
    <SkillSet id="1">
      <Skill enabled="true" mainActiveSkill="1">
        <Gem nameSpec="Glacial Pulse" level="20" quality="0" enabled="true"/>
        <Gem nameSpec="Cryo Amplification" level="1" quality="0" enabled="true"/>
      </Skill>
    </SkillSet>
  </Skills>
</PathOfBuilding2>"#;

        let doc = pob2_model::import(build_xml, Some(&pack), &Default::default()).expect("import");
        assert_eq!(doc.passives.nodes.len(), 2);

        let rules_json = json!({
            "schema": "pob2-mods-rules/1",
            "lists": {
                "formList": [
                    { "p": "^([%+%-][%d%.]+)%%? to", "v": "BASE" }
                ],
                "modNameList": [
                    { "p": "maximum life", "v": "Life" },
                    { "p": "intelligence", "v": "Int" }
                ]
            }
        });
        let parser =
            ModParser::from_rules_json(&serde_json::to_vec(&rules_json).unwrap()).expect("parser");
        let game = GameData::from_pack(&pack).expect("game");
        let tree_data = TreeData::new(&pack, "0_5", &parser).expect("tree_data");
        let e1 = evaluate_build_phase1(&pack, &game, &parser, &tree_data, &doc, &BuildOptions::default());
        // Base Witch Int (15) + passive (+20) + unique ring (+25) = 60
        assert_eq!(e1.output("Int"), Some(60.0));
        // Base Life (28 + 12*1 + 7*2 = 54) + passive (+40) + unique ring (+80) = 174
        assert!(e1.output("Life").unwrap_or(0.0) >= 150.0);

        let catalog = SkillCatalog::from_pack(&pack).expect("catalog");
        let e2 = evaluate_build_phase2(
            &pack,
            &game,
            &parser,
            &tree_data,
            &catalog,
            &doc,
            &Phase2Options {
                build: BuildOptions::default(),
                main_socket_group: Some(1),
                main_active_skill: Some(1),
            },
        );
        // Active skill Glacial Pulse (100..200 avg 150) * Cryo Amplification (1.5x more) = > 220 DPS!
        let dps = e2.output("CombinedDPS").unwrap_or(0.0);
        assert!(
            dps > 220.0,
            "expected custom skill + support CombinedDPS > 220, got {dps} (skill={:?}, avg={:?}, spd={:?}, tot={:?}, cold_min={:?}, diags={:?})",
            e2.main_skill.as_ref().map(|s| (&s.effect_id, &s.supports, &s.skill_flags)),
            e2.output("AverageDamage"),
            e2.output("Speed"),
            e2.output("TotalDPS"),
            e2.output("ColdMin"),
            e2.diagnostics
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn poe2_1_0_0_patch_notes_overlay_parses_cleanly() {
        let json = include_str!("../../../packs/overlays/poe2-1.0.0-patch-notes.overlay.json");
        let ov: CustomOverlay = serde_json::from_str(json).expect("valid pob2-overlay/1 JSON");
        assert_eq!(ov.schema, CUSTOM_OVERLAY_SCHEMA);
        assert_eq!(ov.provenance.game_version, "1.0.0");
        assert!(!ov.passives.is_empty());
        assert!(!ov.uniques.is_empty());
        assert!(!ov.skills.is_empty());
    }
}
