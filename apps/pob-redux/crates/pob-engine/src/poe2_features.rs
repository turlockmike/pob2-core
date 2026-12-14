//! Full pure-Rust PoE2 `pob2-core` feature implementations for `pob-engine`:
//! standalone pack `tree_json` / `tree_keywords`, parallel unique stat-increase ranking,
//! real pack-driven item crafting (affixes, variants, corruptions, catalysts, customization),
//! persistent shared items, full build comparison, parallel gear & unique-jewel optimizers,
//! party state/import, and PoE2 trade / buy-similar query generation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use pob2_data::model::{node_flags, NodeKind};
use pob2_model::{BuildDoc, ImportOptions, Item, ModLine, ModSection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::{
    detect_poe2_slot_for_type, format_unique_text, req_str, Engine,
};
use crate::{Error, Result};

/// Cached ranking score for one unique item in `(rev, slot, stat)`.
#[derive(Debug, Clone)]
pub(crate) struct UniqueRankEntry {
    pub delta: f64,
    pub pct: f64,
    pub scorecard: Value,
    pub red_flags: Vec<Value>,
}

/// One persistent shared item entry saved across builds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SharedItemEntry {
    pub name: String,
    pub base_name: Option<String>,
    pub rarity: Option<String>,
    pub raw: String,
}

/// One imported build loaded into the Compare tab.
#[derive(Debug, Clone)]
pub(crate) struct CompareEntry {
    pub label: String,
    pub build_id: String,
    pub doc: BuildDoc,
    pub summary: Option<Value>,
}

/// Stateful Gear Optimizer job backed by parallel `pob2-core` `upgrade` sweeps.
#[derive(Debug, Clone)]
pub(crate) struct GearOptJob {
    pub preset: String,
    pub weights: (f64, f64, f64),
    pub item_level: u32,
    pub range: f64,
    pub slots: Vec<String>,
    pub next_slot: usize,
    pub started: Instant,
    pub before: BTreeMap<String, f64>,
    pub after: BTreeMap<String, f64>,
    pub proposals: Vec<Value>,
    pub skipped: Vec<Value>,
}

/// Stateful Skill Support Optimizer job backed by parallel `pob2-core` support sweeps.
#[derive(Debug, Clone)]
pub(crate) struct SkillOptJob {
    pub metric: String,
    pub support_types: String,
    pub gem_level_mode: String,
    pub locked: BTreeSet<String>,
    pub min_gain_pct: f64,
    pub top_k: usize,
    pub groups: Vec<u32>,
    pub next_group: usize,
    pub started: Instant,
    pub group_reports: Vec<Value>,
    pub swaps: Vec<Value>,
    pub skipped: Vec<Value>,
    pub evaluations: usize,
}

/// PoE2 catalyst names (rings & amulets).
const POE2_CATALYSTS: &[&str] = &[
    "Flesh Catalyst (Life)",
    "Neural Catalyst (Mana)",
    "Carapace Catalyst (Defence)",
    "Uul-Netol's Catalyst (Physical)",
    "Xoph's Catalyst (Fire)",
    "Tul's Catalyst (Cold)",
    "Esh's Catalyst (Lightning)",
    "Chayula's Catalyst (Chaos)",
    "Reaver Catalyst (Attack)",
    "Sibilant Catalyst (Caster)",
    "Skittering Catalyst (Speed)",
    "Adaptive Catalyst (Attribute)",
];

fn normalize_rank_stat(raw: &str) -> &'static str {
    match raw {
        "FullDPS" | "fullDps" | "full_dps" => "FullDPS",
        "CombinedDPS" | "AllDPS" | "combinedDps" | "dps" => "AllDPS",
        "TotalEHP" | "ehp" => "TotalEHP",
        "Life" | "life" => "Life",
        "EnergyShield" | "es" => "EnergyShield",
        "Spirit" | "spirit" => "Spirit",
        "Mana" | "mana" => "Mana",
        "Armour" | "armour" => "Armour",
        "Evasion" | "evasion" => "Evasion",
        _ => "FullDPS",
    }
}

/// Parse `(min-max)` ranges inside an affix line and interpolate at `t` in `0.0..=1.0`.
pub(crate) fn interpolate_affix_line(line: &str, t: f64) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(rel_end) = line[i + 1..].find(')') {
                let inner = &line[i + 1..i + 1 + rel_end];
                if let Some((lo_s, hi_s)) = inner.split_once('-') {
                    if let (Ok(lo), Ok(hi)) = (lo_s.trim().parse::<f64>(), hi_s.trim().parse::<f64>()) {
                        let v = lo + (hi - lo) * t.clamp(0.0, 1.0);
                        if (lo.fract() == 0.0) && (hi.fract() == 0.0) {
                            out.push_str(&format!("{:.0}", v.round()));
                        } else {
                            out.push_str(&format!("{v:.1}"));
                        }
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Extract numeric roll bounds from a mod line (first `(lo-hi)` or standalone number).
fn extract_first_number(line: &str) -> Option<f64> {
    let mut cur = String::new();
    let mut saw_digit = false;
    for ch in line.chars() {
        if ch.is_ascii_digit() || (ch == '.' && saw_digit) || (ch == '-' && !saw_digit && cur.is_empty()) {
            if ch.is_ascii_digit() {
                saw_digit = true;
            }
            cur.push(ch);
        } else if saw_digit {
            break;
        } else {
            cur.clear();
        }
    }
    if saw_digit { cur.parse::<f64>().ok() } else { None }
}

/// URL-encode a JSON string for Path of Exile 2 trade URLs.
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn slot_to_poe2_category(slot: &str) -> &'static str {
    let l = slot.to_ascii_lowercase();
    if l.contains("ring") {
        "accessory.ring"
    } else if l.contains("amulet") {
        "accessory.amulet"
    } else if l.contains("belt") {
        "accessory.belt"
    } else if l.contains("helmet") {
        "armour.helmet"
    } else if l.contains("body") {
        "armour.chest"
    } else if l.contains("gloves") {
        "armour.gloves"
    } else if l.contains("boots") {
        "armour.boots"
    } else if l.contains("weapon 2") {
        "armour.shield"
    } else if l.contains("jewel") {
        "jewel"
    } else if l.contains("flask") {
        "flask"
    } else if l.contains("charm") {
        "charm"
    } else {
        "weapon"
    }
}

fn item_display_name(item: &Item) -> String {
    item.title
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| item.base_name.clone())
}

fn render_item_raw(item: &Item) -> String {
    if let Some(raw) = &item.raw {
        if !raw.trim().is_empty() {
            return raw.clone();
        }
    }
    let mut out = Vec::new();
    out.push(format!("Rarity: {}", item.rarity.as_str()));
    if let Some(title) = item.title.as_deref().filter(|t| !t.is_empty() && *t != item.base_name) {
        out.push(title.to_string());
    }
    out.push(item.base_name.clone());
    if let Some(ilvl) = item.item_level {
        out.push(format!("Item Level: {ilvl}"));
    }
    if let Some(q) = item.quality.filter(|&q| q > 0) {
        out.push(format!("Quality: {q}"));
    }
    if item.rune_sockets > 0 {
        let mut s = String::new();
        for _ in 0..item.rune_sockets {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push('S');
        }
        out.push(format!("Sockets: {s}"));
    }
    for r in &item.runes {
        out.push(format!("Rune: {}", r.name));
    }
    let implicits: Vec<&ModLine> = item.mods.iter().filter(|m| matches!(m.section, ModSection::Implicit | ModSection::Enchant)).collect();
    out.push(format!("Implicits: {}", implicits.len()));
    for m in &implicits {
        if matches!(m.section, ModSection::Enchant) {
            out.push(format!("{{crafted}}{}", m.text));
        } else {
            out.push(m.text.clone());
        }
    }
    for m in item.mods.iter().filter(|m| !matches!(m.section, ModSection::Implicit | ModSection::Enchant)) {
        out.push(m.text.clone());
    }
    if item.flags.corrupted {
        out.push("Corrupted".into());
    }
    out.join("\n")
}

/// Normalize GGG `.png` passive icon keys to `.dds` so all assets resolve uniformly in the sprite sheet.
pub(crate) fn normalize_tree_icon(raw: &str) -> std::borrow::Cow<'_, str> {
    if let Some(stem) = raw.strip_suffix(".png").or_else(|| raw.strip_suffix(".PNG")) {
        std::borrow::Cow::Owned(format!("{stem}.dds"))
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

impl Engine {
    // -------------------------------------------------------------------------
    // Standalone Pack Tree JSON & Encyclopedia Keywords (Zero POB_REDUX_POB_ROOT)
    // -------------------------------------------------------------------------

    /// Synthesize PoB Redux's `RawTree` JSON directly from `pob2-core`'s `.pack`.
    pub(crate) fn m_tree_json(&self, params: &Value) -> Result<Value> {

        let ver = params
            .get("version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.pack.header().latest_tree_version);
        let tree = self
            .pack
            .tree(ver)
            .or_else(|| self.pack.tree(&self.pack.header().latest_tree_version))
            .ok_or_else(|| Error::Other(format!("tree version '{ver}' not found in pack")))?;

        let max_group = tree.groups.iter().map(|g| g.id as usize).max().unwrap_or(0);
        let mut groups: Vec<Value> = vec![Value::Null; max_group + 1];
        let mut group_coords: std::collections::HashMap<u32, (f64, f64)> =
            std::collections::HashMap::with_capacity(tree.groups.len());
        for g in &tree.groups {
            group_coords.insert(g.id, (g.x, g.y));
            groups[g.id as usize] = json!({
                "x": g.x,
                "y": g.y,
                "orbits": g.orbits,
                "nodes": g.nodes,
            });
        }

        // Map ascendancy name -> start group coordinates (used when `1.0` pack lacks explicit `background`).
        let mut asc_coords: std::collections::HashMap<String, (f64, f64)> = std::collections::HashMap::new();
        for n in &tree.nodes {
            if matches!(n.kind, NodeKind::AscendancyStart) {
                if let (Some(asc), Some(gid)) = (self.pack.opt_str(n.ascendancy), n.group) {
                    if let Some(&xy) = group_coords.get(&gid) {
                        asc_coords.entry(asc.to_string()).or_insert(xy);
                    }
                }
            }
        }

        let mut nodes_map = serde_json::Map::with_capacity(tree.nodes.len());
        for n in &tree.nodes {
            let mut obj = serde_json::Map::new();
            obj.insert("skill".into(), json!(n.hash));
            obj.insert("name".into(), json!(self.pack.str(n.name)));
            let raw_icon = self.pack.opt_str(n.icon).unwrap_or("");
            obj.insert("icon".into(), json!(normalize_tree_icon(raw_icon).as_ref()));
            let stats: Vec<&str> = n.stats.iter().map(|&s| self.pack.str(s)).collect();
            obj.insert("stats".into(), json!(stats));
            if let Some(gid) = n.group {
                obj.insert("group".into(), json!(gid));
            }
            obj.insert("orbit".into(), json!(n.orbit));
            obj.insert("orbitIndex".into(), json!(n.orbit_index));
            let conns: Vec<Value> = n
                .connections
                .iter()
                .map(|c| json!({ "id": c.id, "orbit": c.orbit }))
                .collect();
            obj.insert("connections".into(), json!(conns));
            match n.kind {
                NodeKind::Notable => {
                    obj.insert("isNotable".into(), json!(true));
                }
                NodeKind::Keystone => {
                    obj.insert("isKeystone".into(), json!(true));
                }
                NodeKind::JewelSocket => {
                    obj.insert("isJewelSocket".into(), json!(true));
                }
                NodeKind::OnlyImage => {
                    obj.insert("isOnlyImage".into(), json!(true));
                }
                NodeKind::AscendancyStart => {
                    obj.insert("isAscendancyStart".into(), json!(true));
                }
                _ => {}
            }
            if n.has(node_flags::ATTRIBUTE) {
                obj.insert("isAttribute".into(), json!(true));
            }
            if n.has(node_flags::SWITCHABLE) {
                obj.insert("isSwitchable".into(), json!(true));
            }
            if n.has(node_flags::CONTAIN_JEWEL_SOCKET) {
                obj.insert("containJewelSocket".into(), json!(true));
            }
            let asc_opt = self.pack.opt_str(n.ascendancy);
            if let Some(asc) = asc_opt {
                obj.insert("ascendancyName".into(), json!(asc));
            }
            if !n.classes_start.is_empty() {
                let cs: Vec<&str> = n.classes_start.iter().map(|&s| self.pack.str(s)).collect();
                obj.insert("classesStart".into(), json!(cs));
            }
            if !n.flavour_text.is_empty() {
                let ft: Vec<&str> = n.flavour_text.iter().map(|&s| self.pack.str(s)).collect();
                obj.insert("flavourText".into(), json!(ft.join("\n")));
            }
            if !n.recipe.is_empty() {
                let rec: Vec<&str> = n.recipe.iter().map(|&s| self.pack.str(s)).collect();
                obj.insert("recipe".into(), json!(rec));
            }
            if !n.options.is_empty() {
                let opts: Vec<Value> = n
                    .options
                    .iter()
                    .map(|o| {
                        let ostats: Vec<&str> = o.stats.iter().map(|&s| self.pack.str(s)).collect();
                        let oicon = self.pack.opt_str(o.icon).unwrap_or("");
                        json!({
                            "name": self.pack.str(o.name),
                            "icon": normalize_tree_icon(oicon).as_ref(),
                            "stats": ostats,
                        })
                    })
                    .collect();
                obj.insert("options".into(), json!(opts));
            }
            let syms = self.pack.symbols();
            for key in ["nodeOverlay", "activeEffectImage", "aliasPassiveSocket"] {
                if let Some(v) = n.extra.get(syms, key) {
                    obj.insert(key.into(), v.to_json(syms));
                }
            }
            if let Some(req_nodes) = n
                .extra
                .get(syms, "unlockConstraint")
                .and_then(|u| u.get(syms, "nodes"))
            {
                let unlock_ids: Vec<u32> = req_nodes
                    .as_arr()
                    .iter()
                    .filter_map(|v| v.as_f64().map(|x| x as u32))
                    .collect();
                if !unlock_ids.is_empty() {
                    obj.insert("unlockNodes".into(), json!(unlock_ids));
                }
            }
            if !obj.contains_key("nodeOverlay") && !matches!(n.kind, NodeKind::AscendancyStart | NodeKind::OnlyImage) {
                if let Some(asc) = asc_opt {
                    let size = if matches!(n.kind, NodeKind::Notable | NodeKind::Keystone) {
                        "Large"
                    } else {
                        "Small"
                    };
                    obj.insert(
                        "nodeOverlay".into(),
                        json!({
                            "alloc": format!("{asc}Frame{size}Allocated"),
                            "path": format!("{asc}Frame{size}CanAllocate"),
                            "unalloc": format!("{asc}Frame{size}Normal"),
                        }),
                    );
                }
            }
            nodes_map.insert(n.hash.to_string(), Value::Object(obj));
        }

        let syms = self.pack.symbols();
        let classes: Vec<Value> = tree
            .classes
            .iter()
            .map(|c| {
                let cname = self.pack.str(c.name);
                let ascs: Vec<Value> = c
                    .ascendancies
                    .iter()
                    .map(|a| {
                        let aid = self.pack.str(a.id);
                        let aname = self.pack.str(a.name);
                        let mut aobj = serde_json::Map::new();
                        aobj.insert("id".into(), json!(aid));
                        aobj.insert("name".into(), json!(aname));
                        aobj.insert("internalId".into(), json!(self.pack.opt_str(a.internal_id).unwrap_or(aid)));
                        for key in ["background", "replace", "replaceBy"] {
                            if let Some(v) = a.extra.get(syms, key) {
                                aobj.insert(key.into(), v.to_json(syms));
                            }
                        }
                        if !aobj.contains_key("background") {
                            if let Some(&(gx, gy)) = asc_coords.get(aname).or_else(|| asc_coords.get(aid)) {
                                aobj.insert(
                                    "background".into(),
                                    json!({
                                        "image": format!("Classes{aname}"),
                                        "section": "AscendancyBackground",
                                        "x": gx,
                                        "y": gy,
                                        "width": 1500,
                                        "height": 1500,
                                    }),
                                );
                            }
                        }
                        Value::Object(aobj)
                    })
                    .collect();
                let mut cobj = serde_json::Map::new();
                cobj.insert("name".into(), json!(cname));
                cobj.insert("integerId".into(), json!(c.integer_id));
                cobj.insert("ascendancies".into(), json!(ascs));
                if let Some(bg) = c.extra.get(syms, "background") {
                    cobj.insert("background".into(), bg.to_json(syms));
                } else {
                    cobj.insert(
                        "background".into(),
                        json!({
                            "image": format!("Classes{cname}"),
                            "section": "AscendancyBackground",
                            "x": 0,
                            "y": 0,
                            "width": 1500,
                            "height": 1500,
                            "active": { "width": 2000, "height": 2000 },
                            "bg": { "width": 2000, "height": 2000 },
                        }),
                    );
                }
                Value::Object(cobj)
            })
            .collect();

        let node_overlay = tree
            .extra
            .get(syms, "nodeOverlay")
            .map(|v| v.to_json(syms))
            .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
            .unwrap_or_else(|| {
                json!({
                    "Normal": { "alloc": "PSSkillFrameActive", "path": "PSSkillFrameHighlighted", "unalloc": "PSSkillFrame" },
                    "Notable": { "alloc": "NotableFrameAllocated", "path": "NotableFrameCanAllocate", "unalloc": "NotableFrameUnallocated" },
                    "Keystone": { "alloc": "KeystoneFrameAllocated", "path": "KeystoneFrameCanAllocate", "unalloc": "KeystoneFrameUnallocated" },
                    "Socket": { "alloc": "JewelFrameAllocated", "path": "JewelFrameCanAllocate", "unalloc": "JewelFrameUnallocated" },
                })
            });

        Ok(json!({
            "nodes": Value::Object(nodes_map),
            "groups": groups,
            "constants": {
                "orbitRadii": tree.constants.orbit_radii,
                "skillsPerOrbit": tree.constants.skills_per_orbit,
                "orbitAnglesByOrbit": tree.constants.orbit_angles,
            },
            "classes": classes,
            "nodeOverlay": node_overlay,
            "min_x": tree.bounds.min_x,
            "min_y": tree.bounds.min_y,
            "max_x": tree.bounds.max_x,
            "max_y": tree.bounds.max_y,
        }))
    }

    /// Synthesize PoE2 keyword tooltips directly from `pob2-encyclopedia` (zero legacy files)
    /// in the exact `TreeKeywords` wire shape `{ lines: Record<string, string>, keywords: Record<string, { term, definition }> }`.
    pub(crate) fn m_tree_keywords(&self) -> Value {
        let mut keywords = serde_json::Map::new();
        for t in pob2_encyclopedia::Encyclopedia::builtin().entries() {
            let entry = json!({ "term": t.title, "definition": t.summary });
            keywords.insert(t.id.clone(), entry.clone());
            keywords.entry(t.title.clone()).or_insert_with(|| entry.clone());
            for alias in &t.aliases {
                keywords.entry(alias.clone()).or_insert_with(|| entry.clone());
            }
        }
        json!({
            "lines": {},
            "keywords": Value::Object(keywords),
        })
    }

    // -------------------------------------------------------------------------
    // Upgraded Uniques Browser + Parallel CAP-09 Stat Increase Ranking
    // -------------------------------------------------------------------------

    /// List & optionally rank Uniques by exact `pob2-core` stat increase (parallel `upgrade` sweep,
    /// cached by `(rev, slot, stat)`).
    pub(crate) fn m_item_db_list_full(&mut self, params: &Value) -> Value {
        let db = params.get("db").and_then(Value::as_str).unwrap_or("unique");
        if !db.eq_ignore_ascii_case("unique") {
            return json!({
                "items": [],
                "total": 0,
                "offset": 0,
                "types": [],
                "sortBy": "alphabetical",
                "rankMs": 0.0,
            });
        }
        let q = params.get("query").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let filter_type = params.get("type").and_then(Value::as_str).unwrap_or("").trim();
        let filter_slot = params.get("slot").and_then(Value::as_str).unwrap_or("").trim();
        let filter_league = params.get("league").and_then(Value::as_str).unwrap_or("").trim();
        let sort_by = params.get("sortBy").and_then(Value::as_str).unwrap_or("").trim();
        let hide_red_flags = params.get("hideRedFlags").and_then(Value::as_bool).unwrap_or(false);
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
        let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

        let mut all_types: BTreeMap<String, usize> = BTreeMap::new();
        let mut matched: Vec<(usize, String, String, String, String)> = Vec::new(); // (idx, name, base, ty, slot)

        for (idx, u) in self.pack.items().uniques.iter().enumerate() {
            let name = self.pack.str(u.name);
            let base = self.pack.str(u.base);
            let ty = self
                .pack
                .base(base)
                .map(|b| self.pack.str(b.item_type))
                .unwrap_or("Unique");
            *all_types.entry(ty.to_string()).or_insert(0) += 1;
            let slot = detect_poe2_slot_for_type(ty).to_string();

            if !filter_type.is_empty() && !filter_type.eq_ignore_ascii_case("All") && !ty.eq_ignore_ascii_case(filter_type) {
                continue;
            }
            if !filter_slot.is_empty() && !filter_slot.eq_ignore_ascii_case("All") {
                let fs_base = filter_slot.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
                let s_base = slot.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
                let swap_match = (filter_slot.starts_with("Weapon 1") && slot == "Weapon 1")
                    || (filter_slot.starts_with("Weapon 2") && slot == "Weapon 2");
                if !slot.eq_ignore_ascii_case(filter_slot) && !s_base.eq_ignore_ascii_case(fs_base) && !swap_match {
                    continue;
                }
            }
            if !filter_league.is_empty() && !filter_league.eq_ignore_ascii_case("All") {
                let league = u
                    .meta
                    .iter()
                    .find(|(k, _)| self.pack.str(*k).eq_ignore_ascii_case("League"))
                    .map(|(_, v)| self.pack.str(*v))
                    .unwrap_or("");
                if !league.eq_ignore_ascii_case(filter_league) {
                    continue;
                }
            }
            if !q.is_empty() {
                let hay_name = name.to_ascii_lowercase();
                let hay_base = base.to_ascii_lowercase();
                let hay_ty = ty.to_ascii_lowercase();
                let mod_hit = u.lines.iter().any(|&l| self.pack.str(l).to_ascii_lowercase().contains(&q));
                if !hay_name.contains(&q) && !hay_base.contains(&q) && !hay_ty.contains(&q) && !mod_hit {
                    continue;
                }
            }
            matched.push((idx, name.to_string(), base.to_string(), ty.to_string(), slot));
        }

        // Parallel CAP-09 upgrade sweep ranking when `sortBy` is requested!
        let rank_stat_opt = if !sort_by.is_empty() && !sort_by.eq_ignore_ascii_case("alphabetical") && !sort_by.eq_ignore_ascii_case("name") {
            Some(normalize_rank_stat(sort_by))
        } else {
            None
        };

        let mut scores: BTreeMap<String, UniqueRankEntry> = BTreeMap::new();
        let mut rank_ms = 0.0_f64;

        if let Some(rank_stat) = rank_stat_opt {
            let t0 = Instant::now();
            // Group matched uniques by target slot so each slot sweep runs in parallel & caches cleanly!
            let mut by_slot: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
            for (idx, name, _base, _ty, auto_slot) in &matched {
                let target_slot = if !filter_slot.is_empty() && !filter_slot.eq_ignore_ascii_case("All") {
                    filter_slot.to_string()
                } else {
                    auto_slot.clone()
                };
                by_slot.entry(target_slot).or_default().push((*idx, name.clone()));
            }

            // Cap un-scoped full-DB ranking to the top 160 candidates per sweep to keep latency snappy;
            // when scoped to a single slot/type, every single matching unique is scored!
            let per_slot_cap = if by_slot.len() == 1 { usize::MAX } else { 40 };

            for (slot_name, list) in by_slot {
                let cache_key = (self.rev, slot_name.clone(), rank_stat.to_string());
                if let Some(cached) = self.unique_rank_cache.get(&cache_key) {
                    for (_, name) in &list {
                        if let Some(entry) = cached.get(name) {
                            scores.insert(name.clone(), entry.clone());
                        }
                    }
                    continue;
                }

                // Collect ALL uniques for this slot into the cache when single-slot, else bounded batch
                let mut candidates = Vec::new();
                for (u_idx, u_name) in list.iter().take(per_slot_cap) {
                    let u = &self.pack.items().uniques[*u_idx];
                    let raw = format_unique_text(u, &self.pack);
                    candidates.push(json!({
                        "id": u_name,
                        "label": u_name,
                        "edits": [{ "kind": "replace_item", "slot": slot_name, "item": raw }],
                    }));
                }

                if candidates.is_empty() {
                    continue;
                }

                let mut slot_scores: BTreeMap<String, UniqueRankEntry> = BTreeMap::new();
                let mut ureq = json!({
                    "build": self.build_id,
                    "kind": "item",
                    "slot": slot_name,
                    "stat": rank_stat,
                    "stats": [rank_stat, "FullDPS", "AllDPS", "TotalEHP", "Life", "EnergyShield"],
                    "candidates": candidates,
                    "limit": candidates.len() as u32,
                    "scorecard": true,
                    "fulldps": true,
                });
                if let Some(fd) = self.default_fulldps_param() {
                    ureq["fulldps_groups"] = fd;
                }
                match self.core.call("upgrade", ureq) {
                    Ok(res) => {
                        if let Some(rows) = res.get("rows").and_then(Value::as_array) {
                            for row in rows {
                                let label = row
                                    .get("label")
                                    .and_then(Value::as_str)
                                    .or_else(|| row.get("id").and_then(Value::as_str))
                                    .unwrap_or("");
                                if label.is_empty() {
                                    continue;
                                }
                                let delta = row["delta"].get(rank_stat).and_then(Value::as_f64).unwrap_or(0.0);
                                let pct = row["pct"].get(rank_stat).and_then(Value::as_f64).unwrap_or(0.0);
                                let scorecard = row.get("scorecard").cloned().unwrap_or(Value::Null);
                                let red_flags = row
                                    .get("red_flags")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                let entry = UniqueRankEntry { delta, pct, scorecard, red_flags };
                                scores.insert(label.to_string(), entry.clone());
                                slot_scores.insert(label.to_string(), entry);
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("item_db_list upgrade sweep ({slot_name}, {rank_stat}) failed: {e:?}");
                    }
                }
                if per_slot_cap == usize::MAX {
                    self.unique_rank_cache.insert(cache_key, slot_scores);
                }
            }
            rank_ms = t0.elapsed().as_secs_f64() * 1000.0;
        }

        let mut rows: Vec<(f64, String, Value)> = Vec::with_capacity(matched.len());
        for (idx, name, base, ty, slot) in matched {
            let u = &self.pack.items().uniques[idx];
            let rank_entry = scores.get(&name);
            if hide_red_flags {
                if let Some(re) = rank_entry {
                    if !re.red_flags.is_empty() {
                        continue;
                    }
                }
            }
            let league = u
                .meta
                .iter()
                .find(|(k, _)| self.pack.str(*k).eq_ignore_ascii_case("League"))
                .map(|(_, v)| self.pack.str(*v).to_string());
            let imp_n = (u.implicits as usize).min(u.lines.len());
            let implicits: Vec<&str> = u.lines[..imp_n].iter().map(|&s| self.pack.str(s)).collect();
            let mods: Vec<&str> = u.lines[imp_n..].iter().map(|&s| self.pack.str(s)).collect();
            let variant_names: Vec<&str> = u.variants.iter().take(40).map(|&s| self.pack.str(s)).collect();
            let delta = rank_entry.map(|r| r.delta);
            let pct = rank_entry.map(|r| r.pct);
            let upgrade = delta.map(|d| d > 0.0).unwrap_or(false);
            let sort_key = delta.unwrap_or(f64::NEG_INFINITY);

            let row = json!({
                "name": name,
                "rarity": "UNIQUE",
                "type": ty,
                "baseName": base,
                "slot": slot,
                "league": league,
                "implicits": implicits,
                "mods": mods,
                "variants": u.variants.len(),
                "variantPicks": if u.variants.is_empty() { 0 } else { 1 },
                "variantNames": variant_names,
                "selectedVariants": variant_names.first().map(|s| vec![*s]).unwrap_or_default(),
                "upgrade": upgrade,
                "delta": delta,
                "pct": pct,
                "scorecard": rank_entry.map(|r| r.scorecard.clone()).unwrap_or(Value::Null),
                "redFlags": rank_entry.map(|r| Value::Array(r.red_flags.clone())).unwrap_or_else(|| json!([])),
                "rankStat": rank_stat_opt,
            });
            rows.push((sort_key, name, row));
        }

        if rank_stat_opt.is_some() {
            rows.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
        } else {
            rows.sort_by(|a, b| a.1.cmp(&b.1));
        }

        let total = rows.len();
        let slice: Vec<Value> = rows.into_iter().skip(offset).take(limit).map(|(_, _, v)| v).collect();
        let types: Vec<Value> = all_types
            .into_iter()
            .map(|(ty, count)| json!({ "type": ty, "count": count }))
            .collect();
        json!({
            "items": slice,
            "total": total,
            "offset": offset,
            "types": types,
            "sortBy": rank_stat_opt.unwrap_or("alphabetical"),
            "rankMs": rank_ms,
        })
    }

    // -------------------------------------------------------------------------
    // Real Item Variants, Affixes, Corruptions, Catalysts & Customization
    // -------------------------------------------------------------------------

    fn find_unique_for_item(&self, item: &Item) -> Option<&pob2_data::model::Unique> {
        let title = item.title.as_deref().unwrap_or("");
        self.pack
            .items()
            .uniques
            .iter()
            .find(|u| self.pack.str(u.name).eq_ignore_ascii_case(title))
    }

    fn base_tags_for_item(&self, item: &Item) -> BTreeSet<String> {
        let mut tags = BTreeSet::new();
        tags.insert("default".to_string());
        if let Some(b) = self.pack.base(&item.base_name) {
            for &t in &b.tags {
                tags.insert(self.pack.str(t).to_ascii_lowercase());
            }
            tags.insert(self.pack.str(b.item_type).to_ascii_lowercase().replace(' ', "_"));
        }
        tags
    }

    fn affix_matches_tags(&self, affix: &pob2_data::model::Affix, tags: &BTreeSet<String>) -> bool {
        if affix.weight_keys.is_empty() {
            return true;
        }
        for (i, &k) in affix.weight_keys.iter().enumerate() {
            let key = self.pack.str(k).to_ascii_lowercase();
            let w = affix.weight_vals.get(i).copied().unwrap_or(0.0);
            if tags.contains(&key) {
                return w > 0.0;
            }
        }
        false
    }

    fn resolve_target_item(&self, params: &Value) -> Option<(u32, Item)> {
        if let Some(id) = params.get("itemId").and_then(Value::as_u64).filter(|&v| v > 0) {
            let id = id as u32;
            return self.doc.items.get(&id).cloned().map(|it| (id, it));
        }
        if let Some(raw) = params.get("raw").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            let pob_text = if pob2_model::clipboard::is_clipboard(raw) {
                pob2_model::clipboard::to_pob(raw)
            } else {
                raw.to_string()
            };
            let xml = format!("<PathOfBuilding2><Items activeItemSet=\"1\"><Item id=\"9999\">{pob_text}</Item></Items></PathOfBuilding2>");
            if let Ok(tmp) = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default()) {
                if let Some(it) = tmp.items.get(&9999) {
                    return Some((0, it.clone()));
                }
            }
        }
        None
    }

    fn update_item_raw_and_reparse(&mut self, item_id: u32, new_raw: String) -> Result<()> {
        let xml = format!("<PathOfBuilding2><Items activeItemSet=\"1\"><Item id=\"{item_id}\">{new_raw}</Item></Items></PathOfBuilding2>");
        let parsed = pob2_model::import(&xml, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("item reparse failed: {e}")))?;
        let mut item = parsed
            .items
            .get(&item_id)
            .cloned()
            .ok_or_else(|| Error::Other("reparse produced no item".into()))?;
        item.raw = Some(new_raw);
        self.push_undo()?;
        self.doc.items.insert(item_id, item);
        self.sync_doc_to_core()?;
        Ok(())
    }

    pub(crate) fn m_item_variants(&self, params: &Value) -> Value {
        let Some((_, item)) = self.resolve_target_item(params) else {
            return json!({ "names": [], "picks": [] });
        };
        if let Some(u) = self.find_unique_for_item(&item) {
            let names: Vec<&str> = u.variants.iter().map(|&s| self.pack.str(s)).collect();
            let picks = if names.is_empty() {
                Vec::new()
            } else {
                let sel = item
                    .raw
                    .as_deref()
                    .and_then(|r| {
                        r.lines()
                            .find_map(|l| l.trim().strip_prefix("Selected Variant:"))
                            .and_then(|v| v.trim().parse::<u32>().ok())
                    })
                    .unwrap_or(1);
                vec![sel.clamp(1, names.len() as u32)]
            };
            return json!({ "names": names, "picks": picks });
        }
        json!({ "names": [], "picks": [] })
    }

    pub(crate) fn m_set_item_variant(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let picks: Vec<u32> = params
            .get("picks")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).map(|v| v as u32).collect())
            .unwrap_or_default();
        if let Some(item) = self.doc.items.get(&id).cloned() {
            if let Some(pick) = picks.first().copied() {
                let raw = render_item_raw(&item);
                let mut lines: Vec<String> = raw
                    .lines()
                    .filter(|l| !l.trim().starts_with("Selected Variant:"))
                    .map(str::to_string)
                    .collect();
                let insert_at = lines.len().min(3);
                lines.insert(insert_at, format!("Selected Variant: {pick}"));
                self.update_item_raw_and_reparse(id, lines.join("\n"))?;
            }
        }
        Ok(self.m_item_variants(params))
    }

    pub(crate) fn m_item_affixes(&self, params: &Value) -> Value {
        let Some((_, item)) = self.resolve_target_item(params) else {
            return json!({ "crafted": false, "affixLimit": 3, "prefixes": [], "suffixes": [] });
        };
        let is_rare_or_magic = matches!(
            item.rarity,
            pob2_model::Rarity::Rare | pob2_model::Rarity::Magic | pob2_model::Rarity::Normal
        );
        let tags = self.base_tags_for_item(&item);
        let max_slots = match item.rarity {
            pob2_model::Rarity::Magic => 1usize,
            _ => 3usize,
        };
        let mut prefix_series: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut suffix_series: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut group_labels: BTreeMap<String, String> = BTreeMap::new();

        for a in &self.pack.items().affixes {
            let pool = self.pack.str(a.pool);
            if !matches!(pool, "Item" | "Jewel" | "Flask" | "Charm") {
                continue;
            }
            if !self.affix_matches_tags(a, &tags) {
                continue;
            }
            let kind = self.pack.opt_str(a.kind).unwrap_or("");
            let group = self.pack.opt_str(a.group).unwrap_or(self.pack.str(a.id)).to_string();
            let id = self.pack.str(a.id).to_string();
            if let Some(&first_line) = a.lines.first() {
                group_labels.entry(group.clone()).or_insert_with(|| self.pack.str(first_line).to_string());
            }
            if kind.eq_ignore_ascii_case("Prefix") {
                prefix_series.entry(group).or_default().push(id);
            } else if kind.eq_ignore_ascii_case("Suffix") {
                suffix_series.entry(group).or_default().push(id);
            }
        }

        let to_series = |map: &BTreeMap<String, Vec<String>>| -> Vec<Value> {
            map.iter()
                .take(80)
                .map(|(g, ids)| {
                    json!({
                        "id": g,
                        "label": group_labels.get(g).cloned().unwrap_or_else(|| g.clone()),
                        "modIds": ids,
                    })
                })
                .collect()
        };
        let p_opts = to_series(&prefix_series);
        let s_opts = to_series(&suffix_series);

        let explicits: Vec<&ModLine> = item
            .mods
            .iter()
            .filter(|m| matches!(m.section, ModSection::Explicit | ModSection::Crafted))
            .collect();

        let mut prefixes = Vec::new();
        let mut suffixes = Vec::new();
        for idx in 1..=max_slots {
            let p_line = explicits.get(idx - 1).map(|m| m.text.as_str());
            prefixes.push(json!({
                "index": idx,
                "modId": "None",
                "range": 0.5,
                "rangeIsTable": false,
                "label": p_line,
                "value": p_line,
                "affix": Value::Null,
                "options": p_opts,
                "rolls": Value::Null,
            }));
            let s_line = explicits.get(max_slots + idx - 1).map(|m| m.text.as_str());
            suffixes.push(json!({
                "index": idx,
                "modId": "None",
                "range": 0.5,
                "rangeIsTable": false,
                "label": s_line,
                "value": s_line,
                "affix": Value::Null,
                "options": s_opts,
                "rolls": Value::Null,
            }));
        }

        json!({
            "crafted": is_rare_or_magic,
            "affixLimit": max_slots,
            "prefixes": prefixes,
            "suffixes": suffixes,
        })
    }

    pub(crate) fn m_item_affix_rolls(&self, params: &Value) -> Value {
        let series_id = params.get("seriesId").and_then(Value::as_str).unwrap_or("");
        let mut matching: Vec<&pob2_data::model::Affix> = self
            .pack
            .items()
            .affixes
            .iter()
            .filter(|a| {
                self.pack.opt_str(a.group) == Some(series_id) || self.pack.str(a.id) == series_id
            })
            .collect();
        matching.sort_by(|a, b| {
            b.level
                .unwrap_or(0.0)
                .partial_cmp(&a.level.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let tiers: Vec<Value> = matching
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let raw_line = a
                    .lines
                    .iter()
                    .map(|&s| self.pack.str(s))
                    .collect::<Vec<_>>()
                    .join(" / ");
                let steps: Vec<Value> = [0.0, 0.25, 0.5, 0.75, 1.0]
                    .iter()
                    .enumerate()
                    .map(|(p, &t)| {
                        json!({
                            "position": p + 1,
                            "range": t,
                            "value": interpolate_affix_line(&raw_line, t),
                        })
                    })
                    .collect();
                json!({
                    "modId": self.pack.str(a.id),
                    "affix": self.pack.opt_str(a.affix),
                    "tier": i + 1,
                    "flipped": false,
                    "steps": steps,
                })
            })
            .collect();
        json!({ "tiers": tiers })
    }

    pub(crate) fn m_item_corruptions(&self, params: &Value) -> Value {
        let Some((_, item)) = self.resolve_target_item(params) else {
            return json!({
                "corruptible": false, "corrupted": false, "enchantNum": 0,
                "mods": [], "specialMods": [], "ranges": [],
            });
        };
        let tags = self.base_tags_for_item(&item);
        let mods: Vec<Value> = self
            .pack
            .items()
            .affixes
            .iter()
            .filter(|a| self.pack.str(a.pool).eq_ignore_ascii_case("Corruption") && self.affix_matches_tags(a, &tags))
            .take(80)
            .map(|a| {
                let label = a
                    .lines
                    .iter()
                    .map(|&s| self.pack.str(s))
                    .collect::<Vec<_>>()
                    .join("; ");
                json!({
                    "id": self.pack.str(a.id),
                    "label": label,
                    "group": self.pack.opt_str(a.group),
                })
            })
            .collect();
        json!({
            "corruptible": !mods.is_empty(),
            "corrupted": item.flags.corrupted,
            "enchantNum": 1,
            "mods": mods,
            "specialMods": [],
            "ranges": [],
        })
    }

    pub(crate) fn m_corrupt_item(&mut self, params: &Value) -> Result<Value> {
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        let mod_ids: Vec<String> = params
            .get("modIds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        if let Some(mut item) = self.doc.items.get(&id).cloned() {
            item.flags.corrupted = true;
            for mid in &mod_ids {
                if let Some(a) = self.pack.items().affixes.iter().find(|x| self.pack.str(x.id) == mid) {
                    for &l in &a.lines {
                        let line = interpolate_affix_line(self.pack.str(l), 0.5);
                        item.mods.insert(0, ModLine::new(ModSection::Implicit, line));
                    }
                }
            }
            item.raw = None;
            let new_raw = render_item_raw(&item);
            self.update_item_raw_and_reparse(id, new_raw)?;
        }
        Ok(json!({ "ok": true }))
    }

    pub(crate) fn m_catalyst_info(&self, params: &Value) -> Value {
        let Some((_, item)) = self.resolve_target_item(params) else {
            return json!({ "usable": false, "names": [], "catalyst": 0, "quality": 0 });
        };
        let ty = self
            .pack
            .base(&item.base_name)
            .map(|b| self.pack.str(b.item_type))
            .unwrap_or("");
        let usable = matches!(ty, "Ring" | "Amulet");
        json!({
            "usable": usable,
            "names": if usable { POE2_CATALYSTS } else { &[] },
            "catalyst": 0,
            "quality": if usable { item.quality.unwrap_or(0) } else { 0 },
        })
    }

    pub(crate) fn m_item_shape(&self, _params: &Value) -> Value {
        // PoE2 items use rune sockets (`runeSocketLimit`), not PoE1 coloured link sockets.
        json!({
            "canBeInfluenced": false,
            "influences": [],
            "sockets": [],
            "socketLimit": 0,
            "colours": [],
            "abyssalSocketCount": 0,
            "cluster": Value::Null,
        })
    }

    pub(crate) fn m_item_enchants(&self, params: &Value) -> Value {
        // PoE2 uses Distilled Emotion anoints rather than PoE1 labyrinth enchants;
        // expose current enchant/anoint lines cleanly without crashing.
        let current: Vec<String> = self
            .resolve_target_item(params)
            .map(|(_, it)| {
                it.mods
                    .iter()
                    .filter(|m| matches!(m.section, ModSection::Enchant))
                    .map(|m| m.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "available": false,
            "bySkill": false,
            "skills": [],
            "skill": Value::Null,
            "sources": [],
            "source": Value::Null,
            "lines": [],
            "current": current,
            "slots": 0,
        })
    }

    pub(crate) fn m_item_customization(&self, params: &Value) -> Value {
        let Some((_, item)) = self.resolve_target_item(params) else {
            return json!({
                "shape": self.m_item_shape(params),
                "crucible": { "available": false, "nodes": [], "selected": [], "count": 0 },
                "anoints": { "anointable": false, "current": [], "slots": 0, "nodes": [] },
                "corruptions": self.m_item_corruptions(params),
                "enchantable": false,
                "raw": "",
                "quality": 0,
                "canQuality": false,
                "itemLevel": 82,
                "corrupted": false,
                "runeSocketLimit": 0,
                "canCopyAnoints": false,
                "canCopyAugments": false,
                "modifierSources": [],
                "implicitSources": Value::Null,
                "affixes": self.m_item_affixes(params),
                "runes": self.m_item_runes(params),
                "variants": self.m_item_variants(params),
                "catalyst": self.m_catalyst_info(params),
                "modifiers": [],
            });
        };
        let rune_limit = self
            .pack
            .base(&item.base_name)
            .and_then(|b| b.socket_limit)
            .map(|v| v.round() as u32)
            .unwrap_or(item.rune_sockets);
        let modifiers: Vec<Value> = item
            .mods
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let section = match m.section {
                    ModSection::Implicit => "implicit",
                    ModSection::Enchant => "enchant",
                    ModSection::Crafted => "crafted",
                    _ => "explicit",
                };
                json!({
                    "section": section,
                    "index": i + 1,
                    "text": m.text,
                    "disabled": false,
                    "range": Value::Null,
                    "parsed": true,
                })
            })
            .collect();
        json!({
            "shape": self.m_item_shape(params),
            "crucible": { "available": false, "nodes": [], "selected": [], "count": 0 },
            "anoints": self.m_item_anoints(params),
            "corruptions": self.m_item_corruptions(params),
            "enchantable": false,
            "raw": render_item_raw(&item),
            "quality": item.quality.unwrap_or(0),
            "canQuality": true,
            "itemLevel": item.item_level.unwrap_or(82),
            "corrupted": item.flags.corrupted,
            "runeSocketLimit": rune_limit,
            "canCopyAnoints": false,
            "canCopyAugments": rune_limit > 0,
            "modifierSources": [
                { "id": "prefix", "label": "Prefix" },
                { "id": "suffix", "label": "Suffix" },
                { "id": "desecrated", "label": "Desecrated" }
            ],
            "implicitSources": [{ "id": "corruption", "label": "Vaal Corruption" }],
            "affixes": self.m_item_affixes(params),
            "runes": self.m_item_runes(params),
            "variants": self.m_item_variants(params),
            "catalyst": self.m_catalyst_info(params),
            "modifiers": modifiers,
        })
    }

    pub(crate) fn m_item_customize(&mut self, params: &Value) -> Result<Value> {
        let op = params.get("operation").and_then(Value::as_str).unwrap_or("");
        let id = params.get("itemId").and_then(Value::as_u64).unwrap_or(0) as u32;
        match op {
            "props" => {
                self.m_set_item_props(params)?;
            }
            "normalize" => {
                self.m_set_item_props(&json!({ "itemId": id, "quality": 20 }))?;
            }
            "rune" => {
                self.m_set_item_rune(params)?;
            }
            "variant" => {
                self.m_set_item_variant(params)?;
            }
            "anoint" => {
                self.m_set_item_anoint(params)?;
            }
            "corruption" => {
                self.m_corrupt_item(params)?;
            }
            "rune_sockets" => {
                let count = params.get("count").and_then(Value::as_u64).unwrap_or(0) as u32;
                if let Some(mut item) = self.doc.items.get(&id).cloned() {
                    item.rune_sockets = count;
                    item.runes.truncate(count as usize);
                    item.raw = None;
                    let raw = render_item_raw(&item);
                    self.update_item_raw_and_reparse(id, raw)?;
                }
            }
            "affix" => {
                let mod_id = params.get("modId").and_then(Value::as_str).unwrap_or("");
                let series_id = params.get("seriesId").and_then(Value::as_str).unwrap_or("");
                let range = params
                    .get("range")
                    .and_then(Value::as_f64)
                    .or_else(|| params.get("relativePosition").and_then(Value::as_f64))
                    .unwrap_or(0.5);
                if let Some(mut item) = self.doc.items.get(&id).cloned() {
                    let found = if !mod_id.is_empty() && mod_id != "None" {
                        self.pack.items().affixes.iter().find(|x| self.pack.str(x.id) == mod_id)
                    } else if !series_id.is_empty() && series_id != "None" {
                        // Pick highest-level tier matching this seriesId
                        self.pack
                            .items()
                            .affixes
                            .iter()
                            .filter(|x| self.pack.opt_str(x.group) == Some(series_id) || self.pack.str(x.id) == series_id)
                            .max_by(|a, b| {
                                a.level
                                    .unwrap_or(0.0)
                                    .partial_cmp(&b.level.unwrap_or(0.0))
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                    } else {
                        None
                    };
                    if let Some(a) = found {
                        for &l in &a.lines {
                            item.mods.push(ModLine::new(ModSection::Explicit, interpolate_affix_line(self.pack.str(l), range)));
                        }
                        item.raw = None;
                        let raw = render_item_raw(&item);
                        self.update_item_raw_and_reparse(id, raw)?;
                    }
                }
            }
            "add_modifier" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| params.get("label").and_then(Value::as_str))
                    .unwrap_or("")
                    .trim();
                let implicit = params.get("implicit").and_then(Value::as_bool).unwrap_or(false);
                if !text.is_empty() {
                    if let Some(mut item) = self.doc.items.get(&id).cloned() {
                        let sec = if implicit { ModSection::Implicit } else { ModSection::Explicit };
                        item.mods.push(ModLine::new(sec, text.to_string()));
                        item.raw = None;
                        let raw = render_item_raw(&item);
                        self.update_item_raw_and_reparse(id, raw)?;
                    }
                }
            }
            "modifier" => {
                let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let remove = params.get("remove").and_then(Value::as_bool).unwrap_or(false);
                let new_text = params.get("text").and_then(Value::as_str);
                if let Some(mut item) = self.doc.items.get(&id).cloned() {
                    if idx >= 1 && idx <= item.mods.len() {
                        if remove {
                            item.mods.remove(idx - 1);
                        } else if let Some(t) = new_text {
                            item.mods[idx - 1].text = t.to_string();
                        }
                        item.raw = None;
                        let raw = render_item_raw(&item);
                        self.update_item_raw_and_reparse(id, raw)?;
                    }
                }
            }
            _ => {}
        }
        Ok(self.m_item_customization(params))
    }

    pub(crate) fn m_item_modifier_options(&self, params: &Value) -> Value {
        let q = params.get("query").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let source = params.get("source").and_then(Value::as_str).unwrap_or("");
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(80) as usize;
        let tags = self
            .resolve_target_item(params)
            .map(|(_, it)| self.base_tags_for_item(&it))
            .unwrap_or_default();

        let mut opts = Vec::new();
        for a in &self.pack.items().affixes {
            let pool = self.pack.str(a.pool);
            let kind = self.pack.opt_str(a.kind).unwrap_or("");
            if source.eq_ignore_ascii_case("prefix") && !kind.eq_ignore_ascii_case("Prefix") {
                continue;
            }
            if source.eq_ignore_ascii_case("suffix") && !kind.eq_ignore_ascii_case("Suffix") {
                continue;
            }
            if source.eq_ignore_ascii_case("corruption") && !pool.eq_ignore_ascii_case("Corruption") {
                continue;
            }
            if source.eq_ignore_ascii_case("desecrated") && !pool.eq_ignore_ascii_case("Desecrated") {
                continue;
            }
            if !tags.is_empty() && !self.affix_matches_tags(a, &tags) {
                continue;
            }
            let label = a.lines.iter().map(|&s| self.pack.str(s)).collect::<Vec<_>>().join("; ");
            if !q.is_empty() && !label.to_ascii_lowercase().contains(&q) {
                continue;
            }
            opts.push(json!({
                "id": self.pack.str(a.id),
                "label": label,
                "group": self.pack.opt_str(a.group),
                "kind": kind,
                "level": a.level,
            }));
            if opts.len() >= limit {
                break;
            }
        }
        let total = opts.len();
        json!({ "options": opts, "total": total })
    }

    // -------------------------------------------------------------------------
    // Persistent Shared Items
    // -------------------------------------------------------------------------

    fn shared_items_path(&self) -> PathBuf {
        self.cfg.user_dir.join("pob2_shared_items.json")
    }

    pub(crate) fn load_shared_items_from_disk(&mut self) {
        let p = self.shared_items_path();
        if let Ok(text) = std::fs::read_to_string(&p) {
            if let Ok(items) = serde_json::from_str::<Vec<SharedItemEntry>>(&text) {
                self.shared_items = items;
            }
        }
    }

    fn save_shared_items_to_disk(&self) {
        let p = self.shared_items_path();
        if let Ok(text) = serde_json::to_string_pretty(&self.shared_items) {
            let _ = std::fs::write(&p, text);
        }
    }

    pub(crate) fn m_get_shared_items(&self) -> Value {
        let items: Vec<Value> = self
            .shared_items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                json!({
                    "index": i + 1,
                    "name": it.name,
                    "baseName": it.base_name,
                    "rarity": it.rarity,
                    "raw": it.raw,
                })
            })
            .collect();
        json!({ "items": items })
    }

    pub(crate) fn m_add_shared_item(&mut self, params: &Value) -> Result<Value> {
        let entry = if let Some(id) = params.get("itemId").and_then(Value::as_u64) {
            let id = id as u32;
            let it = self
                .doc
                .items
                .get(&id)
                .ok_or_else(|| Error::Other(format!("item {id} not found")))?;
            SharedItemEntry {
                name: item_display_name(it),
                base_name: Some(it.base_name.clone()),
                rarity: Some(it.rarity.as_str().to_string()),
                raw: render_item_raw(it),
            }
        } else {
            let raw = req_str(params, "raw")?.to_string();
            let first = raw.lines().nth(1).unwrap_or("Shared Item").trim().to_string();
            SharedItemEntry { name: first, base_name: None, rarity: Some("RARE".into()), raw }
        };
        self.shared_items.push(entry);
        self.save_shared_items_to_disk();
        Ok(self.m_get_shared_items())
    }

    pub(crate) fn m_remove_shared_item(&mut self, params: &Value) -> Value {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 && idx <= self.shared_items.len() {
            self.shared_items.remove(idx - 1);
            self.save_shared_items_to_disk();
        }
        self.m_get_shared_items()
    }

    pub(crate) fn m_equip_shared_item(&mut self, params: &Value) -> Result<Value> {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let entry = self
            .shared_items
            .get(idx.saturating_sub(1))
            .cloned()
            .ok_or_else(|| Error::Other(format!("shared item {idx} not found")))?;
        let slot_name = params.get("slotName").and_then(Value::as_str);
        self.m_equip_item_raw(&json!({ "text": entry.raw, "slotName": slot_name }))
    }

    pub(crate) fn m_custom_mod_browser(&self) -> Value {
        let mut seen: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(tree) = self.pack.tree(&self.pack.header().latest_tree_version) {
            for n in &tree.nodes {
                if !matches!(n.kind, NodeKind::Notable | NodeKind::Keystone) {
                    continue;
                }
                let src = self.pack.str(n.name).to_string();
                for &s in &n.stats {
                    let line = self.pack.str(s).to_string();
                    seen.entry(line).or_default().push(src.clone());
                }
                if seen.len() >= 300 {
                    break;
                }
            }
        }
        let mods: Vec<Value> = seen
            .into_iter()
            .map(|(text, mut sources)| {
                sources.truncate(5);
                json!({ "text": text, "sources": sources })
            })
            .collect();
        json!({ "mods": mods })
    }

    // -------------------------------------------------------------------------
    // Real Build Comparison Suite (Side-by-side Stats, Gear, Skills, Config, Tree)
    // -------------------------------------------------------------------------

    pub(crate) fn m_compare_list(&self) -> Value {
        let entries: Vec<Value> = self
            .compare_entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                json!({
                    "index": i + 1,
                    "label": e.label,
                    "className": e.doc.character.class,
                    "ascendClassName": e.doc.character.ascendancy,
                    "level": e.doc.character.level,
                    "active": (i + 1) == self.compare_active,
                })
            })
            .collect();
        json!({ "entries": entries, "active": self.compare_active })
    }

    pub(crate) fn m_compare_add(&mut self, params: &Value) -> Result<Value> {
        let raw_text = if let Some(xml) = params.get("xml").and_then(Value::as_str) {
            xml.to_string()
        } else if let Some(code) = params.get("code").and_then(Value::as_str) {
            code.to_string()
        } else if let Some(path) = params.get("path").and_then(Value::as_str) {
            std::fs::read_to_string(path).map_err(|e| Error::Other(format!("compare read {path}: {e}")))?
        } else {
            return Err(Error::Other("compare_add requires xml, code, or path".into()));
        };
        let doc = pob2_model::import(&raw_text, Some(&self.pack), &ImportOptions::default())
            .map_err(|e| Error::Other(format!("compare import failed: {e}")))?;
        let label = params
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| doc.character.name.clone())
            .unwrap_or_else(|| format!("Build {}", self.compare_entries.len() + 1));
        let xml = pob2_model::export_xml(&doc);
        let loaded = self
            .core
            .call("load", json!({ "xml": xml }))
            .map_err(|e| Error::Other(format!("compare core load failed: {e:?}")))?;
        let build_id = loaded["build_id"].as_str().unwrap_or("b2").to_string();
        let summary = self
            .core
            .call("summary", json!({ "build": build_id, "fulldps": "all" }))
            .ok();
        self.compare_entries.push(CompareEntry { label, build_id, doc, summary });
        self.compare_active = self.compare_entries.len();
        Ok(self.m_compare_list())
    }

    pub(crate) fn m_compare_select(&mut self, params: &Value) -> Value {
        let idx = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        if idx >= 1 && idx <= self.compare_entries.len() {
            self.compare_active = idx;
        }
        self.m_compare_list()
    }

    pub(crate) fn m_compare_remove(&mut self, params: &Value) -> Value {
        let idx = params
            .get("index")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(self.compare_active);
        if idx >= 1 && idx <= self.compare_entries.len() {
            self.compare_entries.remove(idx - 1);
            if self.compare_active > self.compare_entries.len() {
                self.compare_active = self.compare_entries.len();
            }
        }
        self.m_compare_list()
    }

    pub(crate) fn m_compare_clear(&mut self) -> Value {
        self.compare_entries.clear();
        self.compare_active = 0;
        self.m_compare_list()
    }

    fn active_compare(&self) -> Option<&CompareEntry> {
        self.compare_entries.get(self.compare_active.saturating_sub(1))
    }

    pub(crate) fn m_compare_summary(&mut self, params: &Value) -> Result<Value> {
        let only_diff = params.get("onlyDifferences").and_then(Value::as_bool).unwrap_or(false);
        let mine_sum = self.ensure_summary()?;
        let Some(theirs) = self.active_compare().cloned() else {
            return Ok(json!({
                "rows": [],
                "mine": { "label": self.build_name, "level": self.doc.character.level },
                "theirs": { "label": "None", "className": Value::Null, "ascendClassName": Value::Null, "level": 1 },
            }));
        };
        let theirs_sum = theirs.summary.unwrap_or_else(|| json!({}));
        let metrics: &[(&str, &str)] = &[
            ("FullDPS", "Full DPS"),
            ("CombinedDPS", "Combined DPS"),
            ("Life", "Life"),
            ("EnergyShield", "Energy Shield"),
            ("Mana", "Mana"),
            ("Spirit", "Spirit"),
            ("SpiritUnreserved", "Unreserved Spirit"),
            ("TotalEHP", "Effective Hit Pool"),
            ("PhysicalMaximumHitTaken", "Phys Max Hit"),
            ("FireMaximumHitTaken", "Fire Max Hit"),
            ("ColdMaximumHitTaken", "Cold Max Hit"),
            ("LightningMaximumHitTaken", "Lightning Max Hit"),
            ("ChaosMaximumHitTaken", "Chaos Max Hit"),
            ("Armour", "Armour"),
            ("Evasion", "Evasion"),
            ("FireResist", "Fire Res"),
            ("ColdResist", "Cold Res"),
            ("LightningResist", "Lightning Res"),
            ("ChaosResist", "Chaos Res"),
            ("Str", "Strength"),
            ("Dex", "Dexterity"),
            ("Int", "Intelligence"),
        ];
        let mut rows = Vec::new();
        for &(stat, label) in metrics {
            let mv = mine_sum["player"].get(stat).and_then(Value::as_f64);
            let tv = theirs_sum["player"].get(stat).and_then(Value::as_f64);
            let same = match (mv, tv) {
                (Some(a), Some(b)) => (a - b).abs() < 1e-4,
                (None, None) => true,
                _ => false,
            };
            if only_diff && same {
                continue;
            }
            let delta = match (mv, tv) {
                (Some(a), Some(b)) => Some(a - b),
                _ => None,
            };
            let pct = match (mv, tv) {
                (Some(a), Some(b)) if b.abs() > 1e-6 => Some((a - b) / b.abs() * 100.0),
                _ => None,
            };
            rows.push(json!({
                "stat": stat,
                "label": label,
                "mine": mv,
                "theirs": tv,
                "mineText": mv.map(|v| format!("{v:.1}")),
                "theirsText": tv.map(|v| format!("{v:.1}")),
                "delta": delta,
                "deltaText": delta.map(|d| format!("{d:+.1}")),
                "percent": pct,
                "better": delta.and_then(|d| if d.abs() < 1e-4 { None } else { Some(d > 0.0) }),
                "same": same,
            }));
        }
        Ok(json!({
            "rows": rows,
            "mine": { "label": self.build_name, "level": self.doc.character.level },
            "theirs": {
                "label": theirs.label,
                "className": theirs.doc.character.class,
                "ascendClassName": theirs.doc.character.ascendancy,
                "level": theirs.doc.character.level,
            },
        }))
    }

    fn build_loadout_view(doc: &BuildDoc) -> Value {
        let specs = vec![json!({
            "index": 1,
            "title": doc.passives.title.clone().unwrap_or_else(|| "Default".into()),
            "nodes": doc.passives.nodes.len(),
            "active": true,
        })];
        let item_sets: Vec<Value> = doc
            .item_sets
            .iter()
            .map(|s| json!({ "id": s.id, "title": s.title.clone().unwrap_or_else(|| "Default".into()), "active": s.id == doc.selection.active_item_set }))
            .collect();
        let skill_sets: Vec<Value> = doc
            .skill_sets
            .iter()
            .map(|s| json!({ "id": s.id, "title": s.title.clone().unwrap_or_else(|| "Default".into()), "active": s.id == doc.selection.active_skill_set }))
            .collect();
        let groups: Vec<Value> = doc
            .groups()
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let lbl = if !g.label.is_empty() {
                    g.label.clone()
                } else {
                    g.gems.first().map(|x| x.name_spec.clone()).unwrap_or_else(|| format!("Group {}", i + 1))
                };
                json!({ "index": i + 1, "label": lbl, "active": (i + 1) as u32 == doc.selection.main_socket_group })
            })
            .collect();
        json!({ "specs": specs, "itemSets": item_sets, "skillSets": skill_sets, "socketGroups": groups })
    }

    pub(crate) fn m_compare_loadouts(&self) -> Value {
        let mine = Self::build_loadout_view(&self.doc);
        let theirs = self
            .active_compare()
            .map(|c| Self::build_loadout_view(&c.doc))
            .unwrap_or_else(|| json!({ "specs": [], "itemSets": [], "skillSets": [], "socketGroups": [] }));
        json!({ "mine": mine, "theirs": theirs })
    }

    pub(crate) fn m_compare_set_loadout(&mut self, params: &Value) -> Value {
        let idx = self.compare_active.saturating_sub(1);
        if let Some(entry) = self.compare_entries.get_mut(idx) {
            if let Some(is) = params.get("itemSet").and_then(Value::as_u64) {
                entry.doc.selection.active_item_set = is as u32;
            }
            if let Some(ss) = params.get("skillSet").and_then(Value::as_u64) {
                entry.doc.selection.active_skill_set = ss as u32;
            }
            if let Some(sg) = params.get("socketGroup").and_then(Value::as_u64) {
                entry.doc.selection.main_socket_group = sg as u32;
            }
            let xml = pob2_model::export_xml(&entry.doc);
            if let Ok(loaded) = self.core.call("load", json!({ "xml": xml })) {
                if let Some(bid) = loaded["build_id"].as_str() {
                    entry.build_id = bid.to_string();
                    entry.summary = self.core.call("summary", json!({ "build": bid, "fulldps": "all" })).ok();
                }
            }
        }
        self.m_compare_loadouts()
    }

    pub(crate) fn m_compare_items(&self, params: &Value) -> Value {
        let only_diff = params.get("onlyDifferences").and_then(Value::as_bool).unwrap_or(false);
        let slots = [
            "Weapon 1", "Weapon 2", "Helmet", "Body Armour", "Gloves", "Boots",
            "Amulet", "Ring 1", "Ring 2", "Belt", "Flask 1", "Flask 2",
            "Charm 1", "Charm 2", "Charm 3",
        ];
        let theirs_doc = self.active_compare().map(|c| &c.doc);
        let item_in = |doc: &BuildDoc, slot: &str| -> Option<(String, String)> {
            let set = doc.active_item_set()?;
            let iid = set.slot(slot)?;
            let it = doc.items.get(&iid)?;
            Some((item_display_name(it), it.rarity.as_str().to_string()))
        };
        let mut rows = Vec::new();
        for slot in slots {
            let m = item_in(&self.doc, slot);
            let t = theirs_doc.and_then(|d| item_in(d, slot));
            let same = m == t;
            if only_diff && same {
                continue;
            }
            rows.push(json!({
                "slot": slot,
                "label": slot,
                "nodeId": Value::Null,
                "mine": m.map(|(n, r)| json!({ "name": n, "rarity": r })),
                "theirs": t.map(|(n, r)| json!({ "name": n, "rarity": r })),
                "same": same,
            }));
        }
        json!({ "rows": rows })
    }

    pub(crate) fn m_compare_item_text(&self, params: &Value) -> Value {
        let slot = params.get("slot").and_then(Value::as_str).unwrap_or("");
        let side = params.get("side").and_then(Value::as_str).unwrap_or("mine");
        let doc = if side == "theirs" {
            match self.active_compare() {
                Some(c) => &c.doc,
                None => return json!({ "text": Value::Null, "name": Value::Null }),
            }
        } else {
            &self.doc
        };
        if let Some(it) = doc
            .active_item_set()
            .and_then(|s| s.slot(slot))
            .and_then(|iid| doc.items.get(&iid))
        {
            json!({ "text": render_item_raw(it), "name": item_display_name(it) })
        } else {
            json!({ "text": Value::Null, "name": Value::Null })
        }
    }

    pub(crate) fn m_compare_copy_item(&mut self, params: &Value) -> Result<Value> {
        let slot = req_str(params, "slot")?.to_string();
        let text = self
            .active_compare()
            .and_then(|c| c.doc.active_item_set().and_then(|s| s.slot(&slot)).and_then(|iid| c.doc.items.get(&iid)))
            .map(render_item_raw)
            .ok_or_else(|| Error::Other(format!("no item in '{slot}' on compared build")))?;
        let res = self.m_equip_item_raw(&json!({ "text": text, "slotName": slot }))?;
        Ok(json!({
            "ok": true,
            "slot": slot,
            "itemName": res["itemName"].as_str().unwrap_or(""),
        }))
    }

    pub(crate) fn m_compare_skills(&self, params: &Value) -> Value {
        let only_diff = params.get("onlyDifferences").and_then(Value::as_bool).unwrap_or(false);
        let mg = self.doc.groups();
        let tg = self.active_compare().map(|c| c.doc.groups()).unwrap_or(&[]);
        let len = mg.len().max(tg.len());
        let to_view = |g: &pob2_model::SocketGroup| -> Value {
            let lbl = if !g.label.is_empty() {
                g.label.clone()
            } else {
                g.gems.first().map(|x| x.name_spec.clone()).unwrap_or_default()
            };
            let gems: Vec<Value> = g
                .gems
                .iter()
                .map(|gm| json!({ "name": gm.name_spec, "level": gm.level, "quality": gm.quality, "enabled": gm.enabled }))
                .collect();
            json!({ "label": lbl, "slot": g.slot, "enabled": g.enabled, "gems": gems })
        };
        let mut rows = Vec::new();
        for i in 0..len {
            let m = mg.get(i).map(to_view);
            let t = tg.get(i).map(to_view);
            let same = m == t;
            if only_diff && same {
                continue;
            }
            rows.push(json!({ "index": i + 1, "mine": m, "theirs": t, "same": same }));
        }
        json!({ "rows": rows })
    }

    pub(crate) fn m_compare_config(&self, params: &Value) -> Value {
        let only_diff = params.get("onlyDifferences").and_then(Value::as_bool).unwrap_or(false);
        let m_cfg = self.doc.active_config_set().map(|c| &c.inputs);
        let t_cfg = self.active_compare().and_then(|c| c.doc.active_config_set().map(|x| &x.inputs));
        let mut keys: BTreeSet<String> = BTreeSet::new();
        if let Some(m) = m_cfg {
            keys.extend(m.keys().cloned());
        }
        if let Some(t) = t_cfg {
            keys.extend(t.keys().cloned());
        }
        let val_to_json = |v: &pob2_model::ConfigValue| -> Value {
            match v {
                pob2_model::ConfigValue::Bool(b) => json!(b),
                pob2_model::ConfigValue::Number(n) => json!(n),
                pob2_model::ConfigValue::String(s) => json!(s),
            }
        };
        let mut rows = Vec::new();
        for k in keys {
            let mv = m_cfg.and_then(|m| m.get(&k)).map(val_to_json);
            let tv = t_cfg.and_then(|t| t.get(&k)).map(val_to_json);
            let same = mv == tv;
            if only_diff && same {
                continue;
            }
            rows.push(json!({ "var": k, "label": k, "mine": mv, "theirs": tv, "same": same }));
        }
        json!({ "rows": rows })
    }

    pub(crate) fn m_compare_tree(&self) -> Value {
        let m_nodes: BTreeSet<u32> = self.doc.passives.nodes.keys().copied().collect();
        let t_nodes: BTreeSet<u32> = self
            .active_compare()
            .map(|c| c.doc.passives.nodes.keys().copied().collect())
            .unwrap_or_default();
        let gained: Vec<u32> = t_nodes.difference(&m_nodes).copied().collect();
        let lost: Vec<u32> = m_nodes.difference(&t_nodes).copied().collect();
        let tree = self.pack.tree(&self.pack.header().latest_tree_version);
        let keystones = |ids: &[u32]| -> Vec<String> {
            let Some(t) = tree else { return Vec::new() };
            ids.iter()
                .filter_map(|&id| t.node(id))
                .filter(|n| n.kind == NodeKind::Keystone)
                .map(|n| self.pack.str(n.name).to_string())
                .collect()
        };
        json!({
            "mine": {
                "nodes": m_nodes.len(),
                "title": self.doc.passives.title.clone().unwrap_or_else(|| "Default".into()),
                "className": self.doc.character.class,
            },
            "theirs": {
                "nodes": t_nodes.len(),
                "title": self.active_compare().and_then(|c| c.doc.passives.title.clone()).unwrap_or_else(|| "Default".into()),
                "className": self.active_compare().map(|c| c.doc.character.class.clone()).unwrap_or_default(),
            },
            "gained": gained,
            "lost": lost,
            "keystonesGained": keystones(&gained),
            "keystonesLost": keystones(&lost),
        })
    }

    pub(crate) fn m_compare_copy_tree(&mut self) -> Result<Value> {
        let passives = self
            .active_compare()
            .map(|c| c.doc.passives.clone())
            .ok_or_else(|| Error::Other("no compared build tree to copy".into()))?;
        let title = passives.title.clone().unwrap_or_else(|| "Compared Tree".into());
        self.push_undo()?;
        self.doc.passives = passives;
        self.sync_doc_to_core()?;
        Ok(json!({ "ok": true, "index": 1, "title": title }))
    }

    // -------------------------------------------------------------------------
    // Parallel Gear Optimizer & Unique Jewel Suggester (pob2-core upgrade sweeps)
    // -------------------------------------------------------------------------

    pub(crate) fn m_gear_opt_start(&mut self, params: &Value) -> Result<Value> {
        let preset = params.get("preset").and_then(Value::as_str).unwrap_or("balanced").to_string();
        let weights = match preset.as_str() {
            "damage" => (1.0, 0.2, 0.2),
            "defence" => (0.2, 1.0, 1.0),
            _ => (1.0, 0.5, 0.5),
        };
        let item_level = params.get("itemLevel").and_then(Value::as_u64).unwrap_or(82) as u32;
        let range = params.get("range").and_then(Value::as_f64).unwrap_or(0.5);
        let slots: Vec<String> = params
            .get("slots")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec!["Helmet".into(), "Body Armour".into(), "Gloves".into(), "Boots".into(), "Amulet".into(), "Ring 1".into(), "Belt".into()]);
        let summary = self.ensure_summary()?;
        let mut before = BTreeMap::new();
        for k in [
            "FullDPS", "CombinedDPS", "Life", "EnergyShield", "TotalEHP", "Armour",
            "FireResist", "ColdResist", "LightningResist", "ChaosResist", "Str", "Dex", "Int",
        ] {
            if let Some(v) = summary["player"].get(k).and_then(Value::as_f64) {
                before.insert(k.to_string(), v);
            }
        }
        if before.get("CombinedDPS").copied().unwrap_or(0.0) == 0.0 {
            if let Some(mv) = summary["minion"].get("CombinedDPS").and_then(Value::as_f64) {
                before.insert("CombinedDPS".to_string(), mv);
            }
        }
        let total = slots.len();
        self.gear_opt_job = Some(GearOptJob {
            preset,
            weights,
            item_level,
            range,
            slots,
            next_slot: 0,
            started: Instant::now(),
            before: before.clone(),
            after: before,
            proposals: Vec::new(),
            skipped: Vec::new(),
        });
        Ok(json!({
            "done": total == 0,
            "progress": { "done": 0, "total": total, "slot": Value::Null, "note": "Starting pob2-core parallel upgrade sweep..." }
        }))
    }

    pub(crate) fn m_gear_opt_step(&mut self) -> Value {
        let Some(mut job) = self.gear_opt_job.take() else {
            return json!({ "done": true, "progress": { "done": 0, "total": 0, "slot": Value::Null, "note": "No active job" } });
        };
        if job.next_slot < job.slots.len() {
            let slot = job.slots[job.next_slot].clone();
            let stat = if job.preset == "defence" { "TotalEHP" } else { "FullDPS" };
            let ranked = self.m_item_db_list_full(&json!({
                "slot": slot,
                "sortBy": stat,
                "hideRedFlags": true,
                "limit": 3,
            }));
            if let Some(best) = ranked["items"].as_array().and_then(|a| a.first()) {
                let delta_val = best["delta"].as_f64().unwrap_or(0.0);
                if delta_val > 0.0 {
                    let name = best["name"].as_str().unwrap_or("");
                    let base = best["baseName"].as_str().unwrap_or("");
                    let ty = best["type"].as_str().unwrap_or("");
                    let raw = self
                        .pack
                        .items()
                        .uniques
                        .iter()
                        .find(|u| self.pack.str(u.name) == name)
                        .map(|u| format_unique_text(u, &self.pack))
                        .unwrap_or_default();
                    let replaces = self
                        .doc
                        .active_item_set()
                        .and_then(|s| s.slot(&slot))
                        .and_then(|iid| self.doc.items.get(&iid))
                        .map(item_display_name);
                    let mut delta_map = serde_json::Map::new();
                    delta_map.insert(stat.into(), json!(delta_val));
                    if stat == "FullDPS" {
                        delta_map.insert("CombinedDPS".into(), json!(delta_val));
                    }
                    job.proposals.push(json!({
                        "slot": slot,
                        "base": base,
                        "type": ty,
                        "title": name,
                        "replaces": replaces,
                        "baseReason": format!("Best +{:.1} {stat} upgrade from pack uniques", delta_val),
                        "implicit": best["implicits"].as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null),
                        "carried": [],
                        "lookFor": [],
                        "runes": [],
                        "affixes": [],
                        "mods": best["mods"],
                        "requirements": { "level": Value::Null, "str": Value::Null, "dex": Value::Null, "int": Value::Null },
                        "raw": raw,
                        "evaluations": ranked["total"],
                        "output": job.before,
                        "delta": Value::Object(delta_map),
                    }));
                    *job.after.entry(stat.into()).or_insert(0.0) += delta_val;
                    if stat == "FullDPS" {
                        *job.after.entry("CombinedDPS".into()).or_insert(0.0) += delta_val;
                    }
                } else {
                    job.skipped.push(json!({ "slot": slot, "reason": "No positive unique upgrade without red flags" }));
                }
            } else {
                job.skipped.push(json!({ "slot": slot, "reason": "No eligible uniques for slot" }));
            }
            job.next_slot += 1;
        }
        let done = job.next_slot >= job.slots.len();
        let cur_slot = job.slots.get(job.next_slot).cloned();
        let resp = json!({
            "done": done,
            "progress": {
                "done": job.next_slot,
                "total": job.slots.len(),
                "slot": cur_slot,
                "note": if done { "Sweep complete" } else { "Scoring slot..." },
            }
        });
        self.gear_opt_job = Some(job);
        resp
    }

    pub(crate) fn m_gear_opt_result(&self) -> Value {
        let Some(job) = &self.gear_opt_job else {
            return json!({
                "preset": "balanced", "weights": { "dps": 1.0, "life": 0.5, "ehp": 0.5 },
                "itemLevel": 82, "range": 0.5, "slots": [],
                "before": {}, "after": {}, "delta": {},
                "proposals": [], "skipped": [], "ms": 0.0,
            });
        };
        let mut delta = BTreeMap::new();
        for (k, &v) in &job.after {
            let b = job.before.get(k).copied().unwrap_or(0.0);
            delta.insert(k.clone(), v - b);
        }
        json!({
            "preset": job.preset,
            "weights": { "dps": job.weights.0, "life": job.weights.1, "ehp": job.weights.2 },
            "itemLevel": job.item_level,
            "range": job.range,
            "slots": job.slots,
            "before": job.before,
            "after": job.after,
            "delta": delta,
            "proposals": job.proposals,
            "skipped": job.skipped,
            "ms": job.started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub(crate) fn m_gear_opt_cancel(&mut self) -> Value {
        let cancelled = self.gear_opt_job.take().is_some();
        json!({ "cancelled": cancelled })
    }

    pub(crate) fn m_skill_opt_start(&mut self, params: &Value) -> Result<Value> {
        let metric = params
            .get("metric")
            .and_then(Value::as_str)
            .unwrap_or("CombinedDPS")
            .to_string();
        let support_types = params
            .get("supportTypes")
            .and_then(Value::as_str)
            .unwrap_or("ALL")
            .to_string();
        let gem_level_mode = params
            .get("gemLevelMode")
            .and_then(Value::as_str)
            .unwrap_or("match")
            .to_string();
        let locked: BTreeSet<String> = params
            .get("locked")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let min_gain_pct = params.get("minGainPct").and_then(Value::as_f64).unwrap_or(0.5);
        let top_k = params.get("topK").and_then(Value::as_u64).unwrap_or(4).clamp(1, 12) as usize;

        let mut groups: Vec<u32> = params
            .get("groups")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as u32).collect())
            .unwrap_or_default();
        if groups.is_empty() {
            for (gi, g) in self.doc.groups().iter().enumerate() {
                if !g.enabled {
                    continue;
                }
                let has_active = g.gems.iter().any(|x| !x.support && x.enabled);
                let has_support = g.gems.iter().any(|x| x.support);
                if has_active && (has_support || (gi + 1) as u32 == self.doc.selection.main_socket_group) {
                    groups.push((gi + 1) as u32);
                }
            }
            if groups.is_empty() && !self.doc.groups().is_empty() {
                groups.push(self.doc.selection.main_socket_group.max(1));
            }
        }

        let total = groups.len();
        self.skill_opt_job = Some(SkillOptJob {
            metric,
            support_types,
            gem_level_mode,
            locked,
            min_gain_pct,
            top_k,
            groups,
            next_group: 0,
            started: Instant::now(),
            group_reports: Vec::new(),
            swaps: Vec::new(),
            skipped: Vec::new(),
            evaluations: 0,
        });
        Ok(json!({
            "done": total == 0,
            "progress": {
                "done": 0,
                "total": total,
                "group": Value::Null,
                "note": "Starting pob2-core parallel support optimizer...",
            }
        }))
    }

    pub(crate) fn m_skill_opt_step(&mut self) -> Value {
        let Some(mut job) = self.skill_opt_job.take() else {
            return json!({
                "done": true,
                "progress": { "done": 0, "total": 0, "group": Value::Null, "note": "No active job" }
            });
        };

        if job.next_group < job.groups.len() {
            let gi = job.groups[job.next_group];
            let group_opt = self.doc.groups().get(gi.saturating_sub(1) as usize).cloned();
            let Some(group) = group_opt else {
                job.skipped.push(json!({ "groupIndex": gi, "label": format!("Group {gi}"), "reason": "Socket group not found" }));
                job.next_group += 1;
                let done = job.next_group >= job.groups.len();
                let resp = json!({
                    "done": done,
                    "progress": { "done": job.next_group, "total": job.groups.len(), "group": Value::Null, "note": "Skipping missing group" }
                });
                self.skill_opt_job = Some(job);
                return resp;
            };

            let group_label = if !group.label.is_empty() {
                group.label.clone()
            } else {
                group
                    .gems
                    .iter()
                    .find(|x| !x.support)
                    .or_else(|| group.gems.first())
                    .map(|x| x.name_spec.clone())
                    .unwrap_or_else(|| format!("Group {gi}"))
            };

            let summary = self.ensure_summary().unwrap_or_else(|_| json!({}));
            let pl = summary.get("player").and_then(Value::as_object);
            let stat_num = |k: &str| pl.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
            let metric_stat = match job.metric.as_str() {
                "FullDPS" => "FullDPS",
                "TotalEHP" => "TotalEHP",
                "AverageDamage" => "AverageDamage",
                "TotalDot" => "TotalDotDPS",
                "BleedDPS" => "BleedDPS",
                "IgniteDPS" => "IgniteDPS",
                "TotalPoisonDPS" => "TotalPoisonDPS",
                "TotalDPS" => "TotalDPS",
                _ => "AllDPS",
            };

            let base_metric = if metric_stat == "AllDPS" {
                let all = stat_num("AllDPS");
                if all > 0.0 { all } else { stat_num("CombinedDPS").max(stat_num("FullDPS")) }
            } else {
                stat_num(metric_stat)
            };

            let before_headline = json!({
                "metric": base_metric,
                "CombinedDPS": stat_num("CombinedDPS"),
                "FullDPS": stat_num("FullDPS"),
                "TotalEHP": stat_num("TotalEHP"),
                "ManaCost": stat_num("ManaCost"),
                "LifeCost": stat_num("LifeCost"),
                "SpiritReserved": stat_num("SpiritReserved"),
                "SpiritUnreserved": stat_num("SpiritUnreserved"),
            });

            let support_indices: Vec<usize> = group
                .gems
                .iter()
                .enumerate()
                .filter(|(_, gem)| {
                    gem.support
                        && gem.enabled
                        && !job.locked.contains(&gem.name_spec.to_ascii_lowercase())
                })
                .map(|(idx, _)| idx)
                .collect();

            if support_indices.is_empty() {
                job.skipped.push(json!({
                    "groupIndex": gi,
                    "label": group_label,
                    "reason": "No unlocked support gems in this group",
                }));
            } else {
                // Run pob2-core's native multi-threaded support sweep for this group.
                let sweep = self.core.call(
                    "upgrade",
                    json!({
                        "build": self.build_id,
                        "kind": "support",
                        "group": gi,
                        "main": gi,
                        "stat": metric_stat,
                        "stats": [metric_stat, "AllDPS", "FullDPS", "TotalEHP", "ManaCost", "LifeCost", "SpiritReserved"],
                        "limit": 400,
                        "scorecard": false,
                        "fulldps": true,
                        "fulldps_groups": "all",
                    }),
                );

                let mut existing_names: BTreeSet<String> = group
                    .gems
                    .iter()
                    .filter(|g| g.support)
                    .map(|g| g.name_spec.to_ascii_lowercase())
                    .collect();

                type RankedAddition = (String, String, f64, f64, f64, f64, f64, f64);
                let mut ranked_additions: Vec<RankedAddition> = Vec::new();
                let mut evals = 0usize;
                if let Ok(res) = sweep {
                    if let Some(rows) = res.get("rows").and_then(Value::as_array) {
                        evals += rows.len();
                        for row in rows {
                            let label = row
                                .get("label")
                                .and_then(Value::as_str)
                                .or_else(|| row.get("id").and_then(Value::as_str))
                                .unwrap_or("");
                            if label.is_empty() || existing_names.contains(&label.to_ascii_lowercase()) {
                                continue;
                            }
                            let Some(pg) = self
                                .pack
                                .skills()
                                .gems
                                .iter()
                                .find(|g| g.support && self.pack.str(g.name).eq_ignore_ascii_case(label))
                            else {
                                continue;
                            };
                            let gem_id = self.pack.str(pg.id).to_string();
                            let d_metric = row["delta"]
                                .get(metric_stat)
                                .and_then(Value::as_f64)
                                .or_else(|| row.get("value").and_then(Value::as_f64))
                                .unwrap_or(0.0);
                            let d_dps = row["delta"]
                                .get("AllDPS")
                                .or_else(|| row["delta"].get("FullDPS"))
                                .and_then(Value::as_f64)
                                .unwrap_or(d_metric);
                            let d_ehp = row["delta"].get("TotalEHP").and_then(Value::as_f64).unwrap_or(0.0);
                            let d_mana = row["delta"].get("ManaCost").and_then(Value::as_f64).unwrap_or(0.0);
                            let d_life = row["delta"].get("LifeCost").and_then(Value::as_f64).unwrap_or(0.0);
                            let d_spirit = row["delta"].get("SpiritReserved").and_then(Value::as_f64).unwrap_or(0.0);
                            ranked_additions.push((
                                gem_id,
                                self.pack.str(pg.name).to_string(),
                                d_metric,
                                d_dps,
                                d_ehp,
                                d_mana,
                                d_life,
                                d_spirit,
                            ));
                        }
                    }
                }
                ranked_additions.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

                // Score current supports' individual contribution by toggling each off.
                let mut group_swaps = Vec::new();
                let mut total_gain = 0.0_f64;
                for &idx0 in &support_indices {
                    let cur_gem = &group.gems[idx0];
                    let gem_index = (idx0 + 1) as u32;
                    let remove_delta = self
                        .core
                        .call(
                            "whatif",
                            json!({
                                "build": self.build_id,
                                "main": gi,
                                "edits": [{ "kind": "set_gem", "group": gi, "index": gem_index, "enabled": false }],
                                "stats": [metric_stat, "AllDPS", "FullDPS", "TotalEHP"],
                                "fulldps": true,
                                "fulldps_groups": "all",
                                "scorecard": false,
                            }),
                        )
                        .ok()
                        .and_then(|r| {
                            r.get("delta")
                                .and_then(|d| d.get(metric_stat).or_else(|| d.get("AllDPS")).or_else(|| d.get("FullDPS")))
                                .and_then(Value::as_f64)
                        })
                        .unwrap_or(0.0);
                    evals += 1;
                    // `cur_worth` is how much metric this existing support contributes (>=0 when helpful).
                    let cur_worth = -remove_delta;

                    let mut cands: Vec<Value> = Vec::new();
                    for (cand_id, cand_name, add_m, add_dps, add_ehp, d_mana, d_life, d_spirit) in
                        ranked_additions.iter().take(job.top_k * 3)
                    {
                        if existing_names.contains(&cand_name.to_ascii_lowercase()) {
                            continue;
                        }
                        let net_delta = *add_m - cur_worth;
                        let net_pct = if base_metric.abs() > 1e-6 {
                            (net_delta / base_metric) * 100.0
                        } else if net_delta > 0.0 {
                            100.0
                        } else {
                            0.0
                        };
                        if net_delta <= 0.0 || net_pct < job.min_gain_pct {
                            continue;
                        }
                        let (lvl, qual) = match job.gem_level_mode.as_str() {
                            "max" => (20u32, 20u32),
                            "default" => (1u32, 0u32),
                            _ => (cur_gem.level, cur_gem.quality),
                        };
                        cands.push(json!({
                            "gemId": cand_id,
                            "name": cand_name,
                            "level": lvl,
                            "quality": qual,
                            "special": false,
                            "tags": Value::Null,
                            "description": "",
                            "metricValue": base_metric + net_delta,
                            "metricDelta": net_delta,
                            "metricPct": net_pct,
                            "dpsDelta": *add_dps - cur_worth,
                            "ehpDelta": *add_ehp,
                            "manaCostDelta": *d_mana,
                            "lifeCostDelta": *d_life,
                            "spiritReservedDelta": *d_spirit,
                        }));
                        if cands.len() >= job.top_k {
                            break;
                        }
                    }

                    if let Some(best) = cands.first().cloned() {
                        if let Some(bname) = best["name"].as_str() {
                            existing_names.insert(bname.to_ascii_lowercase());
                        }
                        total_gain += best["metricDelta"].as_f64().unwrap_or(0.0);
                        let alternatives = cands.into_iter().skip(1).collect::<Vec<_>>();
                        let swap = json!({
                            "id": format!("g{gi}-s{gem_index}"),
                            "groupIndex": gi,
                            "groupLabel": group_label,
                            "gemIndex": gem_index,
                            "fromGemId": cur_gem.gem_id.clone().or_else(|| cur_gem.resolved_gem.clone()),
                            "fromName": cur_gem.name_spec,
                            "fromLevel": cur_gem.level,
                            "fromQuality": cur_gem.quality,
                            "fromTags": Value::Null,
                            "fromDescription": "",
                            "fromUnsupported": if cur_worth <= 0.0 { json!("Currently gives no metric gain") } else { Value::Null },
                            "to": best,
                            "alternatives": alternatives,
                        });
                        group_swaps.push(swap.clone());
                        job.swaps.push(swap);
                    }
                }

                let after_metric = base_metric + total_gain;
                let metric_pct = if base_metric.abs() > 1e-6 {
                    (total_gain / base_metric) * 100.0
                } else {
                    0.0
                };
                let after_headline = json!({
                    "metric": after_metric,
                    "CombinedDPS": stat_num("CombinedDPS") + total_gain,
                    "FullDPS": stat_num("FullDPS") + total_gain,
                    "TotalEHP": stat_num("TotalEHP"),
                    "ManaCost": stat_num("ManaCost"),
                    "LifeCost": stat_num("LifeCost"),
                    "SpiritReserved": stat_num("SpiritReserved"),
                    "SpiritUnreserved": stat_num("SpiritUnreserved"),
                });
                job.evaluations += evals;
                job.group_reports.push(json!({
                    "groupIndex": gi,
                    "label": group_label,
                    "before": before_headline,
                    "after": after_headline,
                    "metricDelta": total_gain,
                    "metricPct": metric_pct,
                    "evaluations": evals,
                    "swaps": group_swaps,
                }));
            }
            job.next_group += 1;
        }

        let done = job.next_group >= job.groups.len();
        let next_label = job
            .groups
            .get(job.next_group)
            .and_then(|&gi| self.doc.groups().get(gi.saturating_sub(1) as usize))
            .map(|g| {
                if !g.label.is_empty() {
                    g.label.clone()
                } else {
                    g.gems.first().map(|x| x.name_spec.clone()).unwrap_or_default()
                }
            });
        let resp = json!({
            "done": done,
            "progress": {
                "done": job.next_group,
                "total": job.groups.len(),
                "group": next_label,
                "note": if done { "Support optimization complete" } else { "Scoring support swaps..." },
            }
        });
        self.skill_opt_job = Some(job);
        resp
    }

    pub(crate) fn m_skill_opt_cancel(&mut self) -> Value {
        let cancelled = self.skill_opt_job.take().is_some();
        json!({ "cancelled": cancelled })
    }

    pub(crate) fn m_skill_opt_result(&self) -> Value {
        let Some(job) = &self.skill_opt_job else {
            return json!({
                "metric": "CombinedDPS",
                "supportTypes": "ALL",
                "gemLevelMode": "match",
                "groups": [],
                "swaps": [],
                "skipped": [],
                "evaluations": 0,
                "ms": 0.0,
            });
        };
        json!({
            "metric": job.metric,
            "supportTypes": job.support_types,
            "gemLevelMode": job.gem_level_mode,
            "groups": job.group_reports,
            "swaps": job.swaps,
            "skipped": job.skipped,
            "evaluations": job.evaluations,
            "ms": job.started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub(crate) fn m_optimise_skills(&mut self, params: &Value) -> Result<Value> {
        let mut step = self.m_skill_opt_start(params)?;
        while step.get("done").and_then(Value::as_bool) != Some(true) {
            step = self.m_skill_opt_step();
        }
        Ok(self.m_skill_opt_result())
    }

    pub(crate) fn m_apply_skill_swaps(&mut self, params: &Value) -> Result<Value> {
        let swaps = params
            .get("swaps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if swaps.is_empty() {
            return self.m_get_skills();
        }
        self.push_undo()?;
        let pack = self.pack.clone();
        if let Some(ss) = self
            .doc
            .skill_sets
            .iter_mut()
            .find(|s| s.id == self.doc.selection.active_skill_set)
        {
            for sw in &swaps {
                let gi = sw.get("groupIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
                let mi = sw.get("gemIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
                let Some(gem_id) = sw.get("gemId").and_then(Value::as_str) else {
                    continue;
                };
                if gi == 0 || mi == 0 {
                    continue;
                }
                let Some(target) = ss
                    .groups
                    .get_mut(gi - 1)
                    .and_then(|g| g.gems.get_mut(mi - 1))
                else {
                    continue;
                };
                let pack_gem = pack.gem(gem_id).or_else(|| {
                    pack.skills()
                        .gems
                        .iter()
                        .find(|g| pack.str(g.name).eq_ignore_ascii_case(gem_id))
                });
                let name_spec = pack_gem
                    .map(|g| pack.str(g.name).to_string())
                    .unwrap_or_else(|| gem_id.to_string());
                let level = sw
                    .get("level")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .unwrap_or(target.level);
                let quality = sw
                    .get("quality")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .unwrap_or(target.quality);
                target.name_spec = name_spec;
                target.gem_id = Some(pack_gem.map(|g| pack.str(g.id).to_string()).unwrap_or_else(|| gem_id.to_string()));
                target.variant_id = pack_gem.map(|g| pack.str(g.variant_id).to_string());
                target.skill_id = pack_gem.map(|g| pack.str(g.granted_effect_id).to_string());
                target.resolved_gem = pack_gem.map(|g| pack.str(g.id).to_string());
                target.res = pob2_model::Res::from_bool(pack_gem.is_some());
                target.support = pack_gem.map(|g| g.support).unwrap_or(true);
                target.level = level;
                target.quality = quality;
                target.enabled = true;
            }
        }
        self.sync_doc_to_core()?;
        self.m_get_skills()
    }

    pub(crate) fn m_community_facets(&self) -> Value {
        let mut main_skill: Option<String> = None;
        let mut supports: BTreeSet<String> = BTreeSet::new();
        let mut skills: BTreeSet<String> = BTreeSet::new();
        let mut spirit: BTreeSet<String> = BTreeSet::new();

        for (gi, g) in self.doc.groups().iter().enumerate() {
            if !g.enabled {
                continue;
            }
            let is_main = (gi + 1) as u32 == self.doc.selection.main_socket_group;
            for gem in &g.gems {
                if !gem.enabled || gem.name_spec.is_empty() {
                    continue;
                }
                if gem.support {
                    supports.insert(gem.name_spec.clone());
                } else {
                    if is_main && main_skill.is_none() {
                        main_skill = Some(gem.name_spec.clone());
                    }
                    let is_spirit = gem.reservation.is_some()
                        || gem.name_spec.starts_with("Herald of ")
                        || gem.name_spec.contains("Cast on ")
                        || gem.name_spec.contains("Blasphemy");
                    if is_spirit {
                        spirit.insert(gem.name_spec.clone());
                    } else {
                        skills.insert(gem.name_spec.clone());
                    }
                }
            }
        }

        let mut keystones = Vec::new();
        let mut notables = Vec::new();
        if let Some(tree) = self.active_tree() {
            for &nid in self.doc.passives.nodes.keys() {
                if let Some(node) = tree.node(nid) {
                    let name = self.pack.str(node.name).to_string();
                    if name.is_empty() {
                        continue;
                    }
                    match node.kind {
                        NodeKind::Keystone => keystones.push(json!({ "name": name, "node": nid })),
                        NodeKind::Notable => notables.push(json!({ "name": name, "node": nid })),
                        _ => {}
                    }
                }
            }
        }

        let mut anoints: BTreeSet<String> = BTreeSet::new();
        let mut uniques: BTreeSet<String> = BTreeSet::new();
        let mut weapon: Option<String> = None;
        if let Some(iset) = self.doc.active_item_set() {
            for sl in &iset.slots {
                if sl.item_id == 0 {
                    continue;
                }
                let Some(it) = self.doc.items.get(&sl.item_id) else {
                    continue;
                };
                if it.rarity.as_str().eq_ignore_ascii_case("UNIQUE") {
                    uniques.insert(item_display_name(it));
                }
                if sl.name == "Weapon 1" && weapon.is_none() {
                    weapon = self
                        .pack
                        .base(&it.base_name)
                        .map(|b| self.pack.str(b.item_type).to_string());
                }
                if sl.name == "Amulet" {
                    for line in &it.mods {
                        if let Some(rest) = line.text.strip_prefix("Allocates ") {
                            let name = rest.trim().trim_end_matches('.');
                            if !name.is_empty() {
                                anoints.insert(name.to_string());
                            }
                        }
                    }
                }
            }
        }

        json!({
            "mainSkill": main_skill,
            "supports": supports.into_iter().collect::<Vec<_>>(),
            "skills": skills.into_iter().collect::<Vec<_>>(),
            "spirit": spirit.into_iter().collect::<Vec<_>>(),
            "keystones": keystones,
            "notables": notables,
            "anoints": anoints.into_iter().collect::<Vec<_>>(),
            "uniques": uniques.into_iter().collect::<Vec<_>>(),
            "weapon": weapon,
        })
    }

    pub(crate) fn m_suggest_unique_jewels(&mut self, params: &Value) -> Value {
        let t0 = Instant::now();
        let preset = params.get("preset").and_then(Value::as_str).unwrap_or("balanced");
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(15) as usize;
        let stat = match preset {
            "defence" => "TotalEHP",
            _ => "FullDPS",
        };
        let summary = self.ensure_summary().unwrap_or_else(|_| json!({}));
        let baseline = json!({
            "Life": summary["player"]["Life"].as_f64().unwrap_or(0.0),
            "TotalEHP": summary["player"]["TotalEHP"].as_f64().unwrap_or(0.0),
            "CombinedDPS": summary["player"]["FullDPS"].as_f64().unwrap_or(0.0),
            "Armour": summary["player"]["Armour"].as_f64().unwrap_or(0.0),
        });
        // Find allocated jewel sockets on the active tree
        let mut sockets = Vec::new();
        if let Some(tree) = self.active_tree() {
            for &nid in self.doc.passives.nodes.keys() {
                if let Some(n) = tree.node(nid) {
                    if n.kind == NodeKind::JewelSocket || n.has(node_flags::CONTAIN_JEWEL_SOCKET) {
                        let slot = format!("Jewel {nid}");
                        let item_name = self
                            .doc
                            .passives
                            .jewel_sockets
                            .get(&nid)
                            .and_then(|iid| self.doc.items.get(iid))
                            .map(item_display_name);
                        sockets.push(json!({
                            "socket": format!("Socket #{nid}"),
                            "slot": slot,
                            "nodeId": nid,
                            "item": item_name,
                            "itemRarity": Value::Null,
                            "sinister": false,
                        }));
                    }
                }
            }
        }
        let ranked = self.m_item_db_list_full(&json!({
            "type": "Jewel",
            "sortBy": stat,
            "limit": limit,
        }));
        let mut suggestions = Vec::new();
        if let Some(items) = ranked["items"].as_array() {
            for it in items {
                let name = it["name"].as_str().unwrap_or("");
                let raw = self
                    .pack
                    .items()
                    .uniques
                    .iter()
                    .find(|u| self.pack.str(u.name) == name)
                    .map(|u| format_unique_text(u, &self.pack))
                    .unwrap_or_default();
                let d = it["delta"].as_f64().unwrap_or(0.0);
                suggestions.push(json!({
                    "name": name,
                    "item": name,
                    "base": it["baseName"],
                    "socket": sockets.first().and_then(|s| s["socket"].as_str()).unwrap_or("any"),
                    "slot": sockets.first().and_then(|s| s["slot"].as_str()),
                    "replaces": Value::Null,
                    "variants": it["selectedVariants"],
                    "mods": it["mods"],
                    "delta": { stat: d },
                    "score": d,
                    "raw": raw,
                }));
            }
        }
        let evals = ranked["total"].as_u64().unwrap_or(0);
        json!({
            "summary": format!("Scored {} PoE2 unique jewels by {stat}", evals),
            "preset": preset,
            "range": 0.5,
            "sockets": sockets,
            "baseline": baseline,
            "suggestions": suggestions,
            "notScored": [],
            "errors": [],
            "evaluations": evals,
            "ms": t0.elapsed().as_secs_f64() * 1000.0,
        })
    }

    // -------------------------------------------------------------------------
    // Real Party State & Import
    // -------------------------------------------------------------------------

    pub(crate) fn m_get_party(&self) -> Value {
        let box_of = |k: &str| -> Value {
            let text = self.party_boxes.get(k).cloned().unwrap_or_default();
            let count = text.lines().filter(|l| !l.trim().is_empty()).count();
            let summary = if count == 0 { String::new() } else { format!("{count} line(s)") };
            json!({ "text": text, "summary": summary })
        };
        json!({
            "partyMemberStats": box_of("partyMemberStats"),
            "auras": box_of("auras"),
            "warcries": box_of("warcries"),
            "links": box_of("links"),
            "enemyConditions": box_of("enemyConditions"),
            "enemyMods": box_of("enemyMods"),
            "curses": box_of("curses"),
            "enableExportBuffs": self.party_export_buffs,
            "details": {
                "auras": [], "curses": [], "curseLimit": Value::Null, "warcries": [],
                "links": [], "memberStats": [], "memberFlags": [], "enemyConditions": [], "enemyMods": [],
            },
        })
    }

    pub(crate) fn m_set_party_text(&mut self, params: &Value) -> Value {
        if let (Some(kind), Some(text)) = (params.get("kind").and_then(Value::as_str), params.get("text").and_then(Value::as_str)) {
            self.party_boxes.insert(kind.to_string(), text.to_string());
        }
        self.m_get_party()
    }

    pub(crate) fn m_party_import(&mut self, params: &Value) -> Result<Value> {
        let raw = params
            .get("xml")
            .and_then(Value::as_str)
            .or_else(|| params.get("code").and_then(Value::as_str))
            .unwrap_or("");
        if !raw.trim().is_empty() {
            let doc = pob2_model::import(raw, Some(&self.pack), &ImportOptions::default())
                .map_err(|e| Error::Other(format!("party import failed: {e}")))?;
            let mut auras = Vec::new();
            let mut curses = Vec::new();
            for g in doc.groups() {
                if !g.enabled {
                    continue;
                }
                for gm in &g.gems {
                    if !gm.enabled || gm.support {
                        continue;
                    }
                    let n = gm.name_spec.to_ascii_lowercase();
                    if n.contains("curse") || n.contains("weakness") || n.contains("chains") || n.contains("despair") || n.contains("flammability") || n.contains("conductivity") || n.contains("hypothermia") {
                        curses.push(format!("{} {}", gm.name_spec, gm.level));
                    } else if n.contains("sceptre") || n.contains("blasphemy") || n.contains("banner") || n.contains("offering") {
                        auras.push(format!("{} {}", gm.name_spec, gm.level));
                    }
                }
            }
            if !auras.is_empty() {
                self.party_boxes.insert("auras".into(), auras.join("\n"));
            }
            if !curses.is_empty() {
                self.party_boxes.insert("curses".into(), curses.join("\n"));
            }
        }
        Ok(self.m_get_party())
    }

    // -------------------------------------------------------------------------
    // Real PoE2 Trade & Buy-Similar Query Generation
    // -------------------------------------------------------------------------

    pub(crate) fn m_trade_rows(&self) -> Value {
        let slots = [
            "Weapon 1", "Weapon 2", "Helmet", "Body Armour", "Gloves", "Boots",
            "Amulet", "Ring 1", "Ring 2", "Belt",
        ];
        let mut rows = Vec::new();
        for slot in slots {
            let item = self
                .doc
                .active_item_set()
                .and_then(|s| s.slot(slot))
                .and_then(|iid| self.doc.items.get(&iid));
            rows.push(json!({
                "key": slot,
                "slot": slot,
                "label": slot,
                "itemName": item.map(item_display_name),
                "itemRarity": item.map(|i| i.rarity.as_str()),
                "special": Value::Null,
                "needs": Value::Null,
            }));
        }
        let rings = vec![
            json!({ "slot": "Ring 1", "label": "Ring 1" }),
            json!({ "slot": "Ring 2", "label": "Ring 2" }),
        ];
        json!({ "rows": rows, "sockets": [], "rings": rings })
    }

    pub(crate) fn m_trade_mods(&self, params: &Value) -> Value {
        let slot = params.get("slotName").and_then(Value::as_str).unwrap_or("");
        let mut mods = Vec::new();
        for a in self.pack.items().affixes.iter().take(120) {
            let id = self.pack.str(a.id);
            let text = a.lines.iter().map(|&s| self.pack.str(s)).collect::<Vec<_>>().join("; ");
            let ty = self.pack.opt_str(a.kind).unwrap_or("explicit");
            if !slot.is_empty() && text.is_empty() {
                continue;
            }
            mods.push(json!({ "tradeId": id, "text": text, "type": ty.to_ascii_lowercase() }));
        }
        json!({ "mods": mods })
    }

    pub(crate) fn m_buy_similar_info(&self, params: &Value) -> Value {
        let item_opt = if let Some(id) = params.get("itemId").and_then(Value::as_u64) {
            self.doc.items.get(&(id as u32)).cloned()
        } else if let Some(slot) = params.get("slot").and_then(Value::as_str) {
            let side = params.get("side").and_then(Value::as_str).unwrap_or("mine");
            let doc = if side == "theirs" {
                self.active_compare().map(|c| &c.doc)
            } else {
                Some(&self.doc)
            };
            doc.and_then(|d| d.active_item_set()?.slot(slot).and_then(|iid| d.items.get(&iid)).cloned())
        } else {
            self.resolve_target_item(params).map(|(_, it)| it)
        };
        let Some(it) = item_opt else {
            return json!({
                "name": "", "unique": false, "category": "any", "baseName": Value::Null,
                "realms": ["poe2"], "listed": ["Any time", "Up to 1 day ago", "Up to 1 week ago"],
                "defences": [], "mods": [],
            });
        };
        let is_unique = matches!(it.rarity, pob2_model::Rarity::Unique | pob2_model::Rarity::Relic);
        let ty = self.pack.base(&it.base_name).map(|b| self.pack.str(b.item_type)).unwrap_or("Item");
        let slot = detect_poe2_slot_for_type(ty);
        let mods: Vec<Value> = it
            .mods
            .iter()
            .map(|m| {
                let val = extract_first_number(&m.text);
                json!({
                    "lines": [m.text],
                    "type": match m.section {
                        ModSection::Implicit => "implicit",
                        ModSection::Enchant => "enchant",
                        _ => "explicit",
                    },
                    "searchable": true,
                    "value": val,
                    "ranged": val.is_some(),
                })
            })
            .collect();
        json!({
            "name": item_display_name(&it),
            "unique": is_unique,
            "category": slot_to_poe2_category(slot),
            "baseName": it.base_name,
            "realms": ["poe2"],
            "listed": ["Any time", "Up to 1 day ago", "Up to 1 week ago"],
            "defences": [],
            "mods": mods,
        })
    }

    pub(crate) fn m_buy_similar_url(&self, params: &Value) -> Value {
        let info = self.m_buy_similar_info(params);
        let league = params
            .get("league")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Conquerors of Wraeclast");
        let status = params
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("securable");
        let name = info["name"].as_str().unwrap_or("");
        let is_unique = info["unique"].as_bool().unwrap_or(false);
        let base = info["baseName"].as_str().unwrap_or("");
        let query = if is_unique && !name.is_empty() {
            json!({ "query": { "name": name, "type": base, "status": { "option": status } } })
        } else {
            json!({ "query": { "type": base, "status": { "option": status } } })
        };
        let q_str = serde_json::to_string(&query).unwrap_or_else(|_| "{}".into());
        let url = format!(
            "https://www.pathofexile.com/trade2/search/poe2/{}?q={}",
            url_encode(league),
            url_encode(&q_str)
        );
        json!({ "url": url })
    }

    pub(crate) fn m_weighted_trade_link(&self, params: &Value) -> Value {
        let slot = params
            .get("slot")
            .or_else(|| params.get("slotName"))
            .and_then(Value::as_str)
            .unwrap_or("Weapon 1");
        let league = params
            .get("league")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("Conquerors of Wraeclast");
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("balanced");
        let max_price = params
            .get("max_price")
            .or_else(|| params.get("maxPrice"))
            .and_then(Value::as_f64);
        let currency = params
            .get("currency")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("divine");
        let flux = params.get("flux").and_then(Value::as_bool).unwrap_or(true);
        let equipped_name = self
            .doc
            .active_item_set()
            .and_then(|s| s.slot(slot))
            .and_then(|id| self.doc.items.get(&id))
            .map(|it| {
                let t = it.title.as_deref().unwrap_or("");
                if !t.is_empty() && t != it.base_name {
                    format!("{t} ({})", it.base_name)
                } else if !it.base_name.is_empty() {
                    it.base_name.clone()
                } else {
                    t.to_string()
                }
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| slot.to_string());

        // Prefer the real pure-Rust character-specific marginal weights engine (`pob2-runtime::weights`).
        let mut wreq = json!({
            "build": self.build_id,
            "slot": slot,
            "mode": mode,
            "league": league,
            "currency": currency,
            "flux": flux,
            "main": self.doc.selection.main_socket_group.max(1),
        });
        if let Some(fd) = self.default_fulldps_param() {
            wreq["fulldps_groups"] = fd;
        }
        if let Some(mp) = max_price.filter(|v| *v > 0.0) {
            wreq["max_price"] = json!(mp);
        }
        if let Some(es) = params.get("min_es").or_else(|| params.get("minEs")).and_then(Value::as_u64) {
            wreq["min_es"] = json!(es);
        }
        if let Some(mm) = params.get("min_minion").or_else(|| params.get("minMinion")).and_then(Value::as_u64) {
            wreq["min_minion"] = json!(mm);
        }
        if let Some(mw) = params.get("min_weight").or_else(|| params.get("minWeight")).and_then(Value::as_f64) {
            wreq["min_weight"] = json!(mw);
        }
        let fallback_err: Option<String> = match self.core.call("weights", wreq) {
            Ok(wres) => {
                if let Some(url) = wres.get("trade_url").and_then(Value::as_str) {
                    return json!({
                        "tradeUrl": url,
                        "itemName": equipped_name,
                        "slot": wres.get("slot").and_then(Value::as_str).unwrap_or(slot),
                        "category": wres.get("category").and_then(Value::as_str).unwrap_or(""),
                        "realm": "poe2",
                        "league": league,
                        "mode": mode,
                        "maxPrice": max_price.unwrap_or(0.0),
                        "currency": currency,
                        "weighted": true,
                        "fluxEnabled": wres.get("flux_enabled").and_then(Value::as_bool).unwrap_or(flux),
                        "fluxPricesC": wres.get("flux_prices_c").cloned().unwrap_or(json!({})),
                        "hardFilters": wres.get("hard_filters").cloned().unwrap_or(json!([])),
                        "minWeight": wres.get("min_weight").and_then(Value::as_f64).unwrap_or(0.0),
                        "weights": wres.get("weights").cloned().unwrap_or(json!([])),
                    });
                }
                Some("weights engine returned no trade_url".to_string())
            }
            Err(e) => Some(e.message),
        };

        // Fallback when slot is unsupported by marginal weights (e.g. Jewel socket) or no build loaded.
        let cat = slot_to_poe2_category(slot);
        let mut filters = json!({
            "type_filters": { "filters": { "category": { "option": cat } } },
        });
        if flux {
            filters["misc_filters"] = json!({ "filters": { "corrupted": { "option": "false" } } });
        }
        if let Some(mp) = max_price.filter(|v| *v > 0.0) {
            filters["trade_filters"] = json!({ "filters": { "price": { "max": mp, "option": currency } } });
        }
        let query = json!({
            "query": {
                "status": { "option": "securable" },
                "filters": filters,
            }
        });
        let q_str = serde_json::to_string(&query).unwrap_or_else(|_| "{}".into());
        let url = format!(
            "https://www.pathofexile.com/trade2/search/poe2/{}?q={}",
            url_encode(league),
            url_encode(&q_str)
        );
        json!({
            "tradeUrl": url,
            "itemName": equipped_name,
            "slot": slot,
            "category": cat,
            "realm": "poe2",
            "league": league,
            "mode": mode,
            "maxPrice": max_price.unwrap_or(0.0),
            "currency": currency,
            "weighted": false,
            "error": fallback_err,
            "fluxEnabled": false,
            "fluxPricesC": { "blazing": 1.8, "crackling": 1.9, "chilling": 2.4, "void": 3.0 },
            "hardFilters": [],
            "minWeight": 0.0,
            "weights": [],
        })
    }

    pub(crate) fn m_trade_search_start(&mut self, params: &Value) -> Value {
        let slot = params.get("slotName").and_then(Value::as_str).unwrap_or("Weapon 1");
        let cat = slot_to_poe2_category(slot);
        let q = json!({
            "query": {
                "status": { "option": "online" },
                "filters": { "type_filters": { "filters": { "category": { "option": cat } } } }
            }
        });
        self.last_trade_query = serde_json::to_string(&q).unwrap_or_else(|_| "{}".into());
        json!({ "started": true })
    }

    /// Evaluate every enabled minion / spectre socket group (including item-granted skills)
    /// and return structured `minions` and `spectres` lists for the Allies tab.
    pub(crate) fn m_get_allies(&mut self) -> Result<Value> {
        let mut minions = Vec::new();
        let mut spectres = Vec::new();
        let main_group = self.doc.selection.main_socket_group;
        let groups: Vec<(usize, pob2_model::SocketGroup)> = self
            .doc
            .skill_sets
            .iter()
            .find(|s| s.id == self.doc.selection.active_skill_set)
            .map(|ss| {
                ss.groups
                    .iter()
                    .enumerate()
                    .map(|(i, g)| (i + 1, g.clone()))
                    .collect()
            })
            .unwrap_or_default();

        for (group_index, g) in groups {
            if !g.enabled || g.gems.is_empty() {
                continue;
            }
            let sum = match self.core.call(
                "summary",
                json!({
                    "build": self.build_id,
                    "main": group_index,
                    "fulldps": "none",
                }),
            ) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let Some(m) = sum.get("minion").and_then(Value::as_object) else {
                continue;
            };
            let fval = |k: &str| m.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let active_gem_name = g
                .gems
                .iter()
                .find(|x| !x.support && x.enabled)
                .or_else(|| g.gems.first())
                .map(|x| x.name_spec.clone())
                .unwrap_or_else(|| format!("Group {group_index}"));
            let is_spectre = g
                .gems
                .iter()
                .any(|x| x.name_spec.to_ascii_lowercase().contains("spectre"))
                || g.label.to_ascii_lowercase().contains("spectre");

            let minion_name = m
                .get("MinionName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&active_gem_name)
                .to_string();
            let minion_type = m
                .get("MinionType")
                .and_then(Value::as_str)
                .map(str::to_string);
            let display_name = if !g.label.is_empty() {
                g.label.clone()
            } else {
                minion_name.clone()
            };

            let il_ignite = sum
                .get("infernalLegionIgniteDPS")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let hit_dps = fval("TotalDPS");
            let ignite_dps = fval("IgniteDPS").max(il_ignite);
            let combined_dps = fval("CombinedDPS").max(hit_dps);
            let life = fval("Life");
            let life_recovery = fval("LifeRegenRecovery");
            let speed = fval("Speed");
            let average_damage = fval("AverageHit");
            let fire_res = fval("FireResist");
            let cold_res = fval("ColdResist");
            let lightning_res = fval("LightningResist");
            let chaos_res = fval("ChaosResist");
            let armour = fval("Armour");
            let evasion = fval("Evasion");
            let energy_shield = fval("EnergyShield");
            let crit_chance = fval("CritChance");
            let crit_mult = fval("CritMultiplier");
            let hit_chance = fval("HitChance");
            let minion_level = fval("MinionLevel");

            let source_slot = match &g.origin {
                pob2_model::GroupOrigin::Item { slot } => Some(slot.clone()),
                pob2_model::GroupOrigin::Gem => None,
            };
            let source_label = g.source.clone().or_else(|| source_slot.clone());

            let gems: Vec<Value> = g
                .gems
                .iter()
                .map(|gm| {
                    json!({
                        "name": gm.name_spec,
                        "level": gm.level,
                        "quality": gm.quality,
                        "support": gm.support,
                        "enabled": gm.enabled,
                    })
                })
                .collect();

            let mut stats = vec![
                json!({ "label": "Average damage", "value": average_damage, "fmt": "num1" }),
                json!({ "label": "Attack/cast rate", "value": speed, "fmt": "num2" }),
                json!({ "label": "Hit DPS", "value": hit_dps, "fmt": "num1" }),
                json!({ "label": "Ignite DPS", "value": ignite_dps, "fmt": "num1" }),
                json!({ "label": "Combined DPS", "value": combined_dps, "fmt": "num1" }),
                json!({ "label": "Crit chance", "value": crit_chance, "fmt": "pct1" }),
                json!({ "label": "Crit bonus", "value": crit_mult, "fmt": "pct0" }),
                json!({ "label": "Hit chance", "value": hit_chance, "fmt": "pct0" }),
                json!({ "label": "Total life", "value": life, "fmt": "int" }),
                json!({ "label": "Life recovery", "value": life_recovery, "fmt": "num1" }),
            ];
            if energy_shield > 0.0 {
                stats.push(json!({ "label": "Energy shield", "value": energy_shield, "fmt": "int" }));
            }
            if armour > 0.0 {
                stats.push(json!({ "label": "Armour", "value": armour, "fmt": "int" }));
            }
            if evasion > 0.0 {
                stats.push(json!({ "label": "Evasion", "value": evasion, "fmt": "int" }));
            }

            let player_spirit = sum
                .get("player")
                .and_then(|p| p.get("Spirit"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let active_count = g
                .group_count
                .or_else(|| g.gems.iter().find(|x| !x.support && x.enabled).map(|x| x.count))
                .unwrap_or(1)
                .max(1);
            let spirit_total: f64 = sum
                .get("reservations")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|r| r.get("group").and_then(Value::as_u64) == Some(group_index as u64))
                        .map(|r| {
                            let flat = r
                                .get("spirit")
                                .and_then(|s| s.get("flat"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0);
                            let pct = r
                                .get("spirit")
                                .and_then(|s| s.get("percent"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0);
                            flat + if pct > 0.0 {
                                (player_spirit * pct / 100.0).ceil()
                            } else {
                                0.0
                            }
                        })
                        .sum()
                })
                .unwrap_or(0.0);
            let spirit_each = if spirit_total > 0.0 {
                (spirit_total / active_count as f64 * 10.0).round() / 10.0
            } else {
                0.0
            };
            let dps_per_spirit = if spirit_each > 0.0 {
                (combined_dps / spirit_each).round()
            } else {
                0.0
            };
            if spirit_total > 0.0 {
                stats.push(json!({ "label": "Spirit cost (each)", "value": spirit_each, "fmt": "num1" }));
                stats.push(json!({ "label": "Spirit cost (total)", "value": spirit_total, "fmt": "int" }));
                stats.push(json!({ "label": "DPS per Spirit", "value": dps_per_spirit, "fmt": "int" }));
            }

            let entry = json!({
                "groupIndex": group_index,
                "name": display_name,
                "minionName": minion_name,
                "minionType": minion_type,
                "skillName": active_gem_name,
                "isSpectre": is_spectre,
                "sourceSlot": source_slot,
                "source": source_label,
                "level": minion_level,
                "count": active_count,
                "spiritEach": spirit_each,
                "spiritTotal": spirit_total,
                "dpsPerSpirit": dps_per_spirit,
                "includeInFullDps": g.include_in_full_dps,
                "isMainSkill": group_index as u32 == main_group,
                "combinedDps": combined_dps,
                "hitDps": hit_dps,
                "igniteDps": ignite_dps,
                "averageDamage": average_damage,
                "speed": speed,
                "life": life,
                "lifeRecovery": life_recovery,
                "fireRes": fire_res,
                "coldRes": cold_res,
                "lightningRes": lightning_res,
                "chaosRes": chaos_res,
                "gems": gems,
                "stats": stats,
            });
            if is_spectre {
                spectres.push(entry);
            } else {
                minions.push(entry);
            }
        }

        Ok(json!({ "minions": minions, "spectres": spectres }))
    }

    fn trade_pick_dps(map: Option<&serde_json::Map<String, Value>>) -> f64 {
        let Some(m) = map else { return 0.0 };
        let full = m.get("FullDPS").and_then(Value::as_f64).unwrap_or(0.0);
        if full > 0.0 {
            return full;
        }
        let all = m.get("AllDPS").and_then(Value::as_f64).unwrap_or(0.0);
        if all > 0.0 {
            return all;
        }
        m.get("CombinedDPS").and_then(Value::as_f64).unwrap_or(0.0)
    }

    /// Evaluate the DPS and EHP impact of removing each equipped gear item & jewel, and flag the
    /// weakest equipped gear slot for the Trade Upgrade Finder.
    pub(crate) fn m_trade_slot_impacts(&mut self) -> Result<Value> {
        let base_sum = self.ensure_summary()?;
        let base_pl = base_sum.get("player").and_then(Value::as_object);
        let base_dps = Self::trade_pick_dps(base_pl)
            .max(base_sum.get("minion").and_then(Value::as_object).and_then(|m| m.get("CombinedDPS")).and_then(Value::as_f64).unwrap_or(0.0));
        let base_ehp = base_pl
            .and_then(|m| m.get("TotalEHP"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);

        let mut candidate_slots: Vec<String> = vec![
            "Weapon 1".into(),
            "Weapon 2".into(),
            "Helmet".into(),
            "Body Armour".into(),
            "Gloves".into(),
            "Boots".into(),
            "Amulet".into(),
            "Ring 1".into(),
            "Ring 2".into(),
            "Belt".into(),
        ];
        let mut jewel_slots: Vec<String> = self
            .doc
            .active_item_set()
            .map(|s| {
                s.slots
                    .iter()
                    .filter(|sl| sl.name.starts_with("Jewel ") && sl.item_id != 0)
                    .map(|sl| sl.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        jewel_slots.sort();
        candidate_slots.extend(jewel_slots);

        let fulldps_groups = self.default_fulldps_param();
        let mut edits = Vec::new();
        let mut meta = Vec::new();
        for slot in &candidate_slots {
            let item = self
                .doc
                .active_item_set()
                .and_then(|s| s.slot(slot))
                .and_then(|iid| self.doc.items.get(&iid));
            let Some(it) = item else { continue };
            let blank_base = if !it.base_name.is_empty() {
                it.base_name.as_str()
            } else if slot.starts_with("Jewel ") {
                "Sapphire"
            } else {
                "Gold Ring"
            };
            let blank_raw = format!("Rarity: NORMAL\n{blank_base}\nImplicits: 0\n");
            edits.push(json!({
                "id": slot,
                "label": slot,
                "edits": [{ "kind": "replace_item", "slot": slot, "item": blank_raw }],
            }));
            meta.push((
                slot.clone(),
                it.id,
                item_display_name(it),
                it.base_name.clone(),
                it.rarity.as_str().to_string(),
                slot.starts_with("Jewel "),
            ));
        }

        let mut impacts: BTreeMap<String, (f64, f64)> = BTreeMap::new();
        if !edits.is_empty() {
            let mut ureq = json!({
                "build": self.build_id,
                "kind": "item",
                "candidates": edits,
                "stat": "FullDPS",
                "stats": ["FullDPS", "AllDPS", "CombinedDPS", "TotalEHP"],
                "scorecard": false,
                "fulldps": true,
            });
            if let Some(fd) = fulldps_groups {
                ureq["fulldps_groups"] = fd;
            }
            if let Ok(res) = self.core.call("upgrade", ureq) {
                if let Some(rows) = res.get("rows").and_then(Value::as_array) {
                    for row in rows {
                        let Some(slot_id) = row.get("id").and_then(Value::as_str) else { continue };
                        let before = row.get("before").and_then(Value::as_object);
                        let after = row.get("after").and_then(Value::as_object);
                        let row_base_dps = {
                            let d = Self::trade_pick_dps(before);
                            if d > 0.0 { d } else { base_dps }
                        };
                        let row_base_ehp = before
                            .and_then(|m| m.get("TotalEHP"))
                            .and_then(Value::as_f64)
                            .filter(|&v| v > 0.0)
                            .unwrap_or(base_ehp);
                        let after_dps = Self::trade_pick_dps(after);
                        let after_ehp = after.and_then(|m| m.get("TotalEHP")).and_then(Value::as_f64).unwrap_or(row_base_ehp);
                        let dps_pct = if row_base_dps > 0.0 {
                            (after_dps - row_base_dps) / row_base_dps * 100.0
                        } else {
                            row.pointer("/pct/FullDPS")
                                .or_else(|| row.pointer("/pct/AllDPS"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                        };
                        let ehp_pct = if row_base_ehp > 0.0 {
                            (after_ehp - row_base_ehp) / row_base_ehp * 100.0
                        } else {
                            row.pointer("/pct/TotalEHP").and_then(Value::as_f64).unwrap_or(0.0)
                        };
                        impacts.insert(slot_id.to_string(), (dps_pct, ehp_pct));
                    }
                }
            }
        }

        let weakest_slot: Option<String> = meta
            .iter()
            .filter(|(_, _, _, _, _, is_jewel)| !*is_jewel)
            .map(|(slot, _, _, _, _, _)| {
                let (d, e) = impacts.get(slot).copied().unwrap_or((0.0, 0.0));
                (d.abs() + e.abs(), slot.clone())
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(_, s)| s);

        let slots_json: Vec<Value> = meta
            .into_iter()
            .map(|(slot, item_id, item_name, base_name, rarity, is_jewel)| {
                let (dps_pct, ehp_pct) = impacts.get(&slot).copied().unwrap_or((0.0, 0.0));
                json!({
                    "slot": slot,
                    "itemId": item_id,
                    "itemName": item_name,
                    "baseName": base_name,
                    "rarity": rarity,
                    "isJewel": is_jewel,
                    "damageDeltaPct": dps_pct,
                    "ehpDeltaPct": ehp_pct,
                    "weakest": weakest_slot.as_deref() == Some(slot.as_str()),
                })
            })
            .collect();

        Ok(json!({
            "baseDps": base_dps,
            "baseEhp": base_ehp,
            "slots": slots_json,
        }))
    }

    /// Candidate PoE2 1.0 affix mods scored by exact DPS / EHP gain when added to `slot`.
    pub(crate) fn m_trade_slot_affixes(&mut self, params: &Value) -> Result<Value> {
        let slot = params.get("slot").and_then(Value::as_str).unwrap_or("Ring 1");
        let mode = params.get("mode").and_then(Value::as_str).unwrap_or("balanced");
        let upgrades_only = params.get("upgradesOnly").and_then(Value::as_bool).unwrap_or(true);

        let base_sum = self.ensure_summary()?;
        let base_pl = base_sum.get("player").and_then(Value::as_object);
        let base_dps = Self::trade_pick_dps(base_pl)
            .max(base_sum.get("minion").and_then(Value::as_object).and_then(|m| m.get("CombinedDPS")).and_then(Value::as_f64).unwrap_or(0.0));
        let base_ehp = base_pl
            .and_then(|m| m.get("TotalEHP"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);

        let item_opt = self
            .doc
            .active_item_set()
            .and_then(|s| s.slot(slot))
            .and_then(|iid| self.doc.items.get(&iid))
            .cloned();

        let (item_id, item_name, base_name, rarity, is_unique, current_mods, base_raw) =
            if let Some(ref it) = item_opt {
                let mut clean = it.clone();
                clean.raw = None;
                let raw = pob2_model::itemtext::build(&clean);
                let mods: Vec<Value> = it
                    .mods
                    .iter()
                    .map(|m| json!({ "text": m.text, "checked": false }))
                    .collect();
                let is_uniq = matches!(it.rarity, pob2_model::Rarity::Unique | pob2_model::Rarity::Relic);
                (
                    Some(it.id),
                    item_display_name(it),
                    it.base_name.clone(),
                    it.rarity.as_str().to_string(),
                    is_uniq,
                    mods,
                    raw,
                )
            } else {
                let fallback_base = if slot.starts_with("Jewel ") {
                    "Sapphire"
                } else if slot.contains("Amulet") {
                    "Gold Amulet"
                } else if slot.contains("Belt") {
                    "Heavy Belt"
                } else if slot.contains("Boots") {
                    "Lattice Sandals"
                } else if slot.contains("Gloves") {
                    "Sirenscale Gloves"
                } else if slot.contains("Helmet") {
                    "Ancestral Tiara"
                } else if slot.contains("Body") {
                    "Runeforged Sacrificial Regalia"
                } else if slot.contains("Weapon 1") {
                    "Omen Sceptre"
                } else if slot.contains("Weapon 2") {
                    "Tasalian Focus"
                } else {
                    "Gold Ring"
                };
                let raw = format!("Rarity: RARE\nUpgrade Target\n{fallback_base}\nImplicits: 0\n");
                (None, format!("Empty {slot}"), fallback_base.to_string(), "RARE".to_string(), false, Vec::new(), raw)
            };

        let sl_low = slot.to_ascii_lowercase();
        let mut pool: Vec<&'static str> = vec![
            "+80 to maximum Life",
            "+120 to maximum Mana",
            "20% increased maximum Mana",
            "+35 to Spirit",
            "15% increased Mana Regeneration Rate",
            "+35% to Fire Resistance",
            "+35% to Cold Resistance",
            "+35% to Lightning Resistance",
            "+20% to Chaos Resistance",
            "+25 to Strength",
            "+25 to Dexterity",
            "+25 to Intelligence",
            "+15 to all Attributes",
            "Minions have 25% increased maximum Life",
            "Minions deal 25% increased Damage",
            "Minions have 8% increased Attack and Cast Speed",
            "Minions have +20% to all Elemental Resistances",
            "25% increased Spell Damage",
            "25% increased Elemental Damage with Attacks",
            "25% increased Physical Damage",
            "10% increased Attack Speed",
            "10% increased Cast Speed",
            "25% increased Critical Hit Chance",
            "+25% to Critical Damage Bonus",
        ];
        if sl_low.contains("boots") {
            pool.push("30% increased Movement Speed");
        }
        if sl_low.contains("amulet") || sl_low.contains("weapon") || sl_low.contains("jewel") {
            pool.push("+2 to Level of all Minion Skills");
            pool.push("+2 to Level of all Spell Skills");
            pool.push("+2 to Level of all Attack Skills");
        }
        if sl_low.contains("amulet") || sl_low.contains("ring") || sl_low.contains("jewel") {
            pool.push("Offering Skills have 20% increased Buff effect");
        }
        if sl_low.contains("helmet") || sl_low.contains("body") || sl_low.contains("gloves") || sl_low.contains("boots") || sl_low.contains("weapon 2") {
            pool.push("+60 to maximum Energy Shield");
            pool.push("40% increased Energy Shield");
            pool.push("40% increased Armour");
            pool.push("40% increased Evasion Rating");
        }

        let candidates: Vec<Value> = pool
            .iter()
            .enumerate()
            .map(|(idx, line)| {
                let with_mod = format!("{}\n{}\n", base_raw.trim_end(), line);
                json!({
                    "id": idx.to_string(),
                    "label": *line,
                    "edits": [{ "kind": "replace_item", "slot": slot, "item": with_mod }],
                })
            })
            .collect();

        let fulldps_groups = self.default_fulldps_param();
        let mut ureq = json!({
            "build": self.build_id,
            "kind": "item",
            "candidates": candidates,
            "stat": "FullDPS",
            "stats": ["FullDPS", "AllDPS", "CombinedDPS", "TotalEHP"],
            "scorecard": false,
            "fulldps": true,
        });
        if let Some(fd) = fulldps_groups {
            ureq["fulldps_groups"] = fd;
        }

        let mut scored: Vec<(f64, String, f64, f64)> = Vec::new();
        if let Ok(res) = self.core.call("upgrade", ureq) {
            if let Some(rows) = res.get("rows").and_then(Value::as_array) {
                for row in rows {
                    let Some(idx_s) = row.get("id").and_then(Value::as_str) else { continue };
                    let Ok(idx) = idx_s.parse::<usize>() else { continue };
                    let Some(&line) = pool.get(idx) else { continue };
                    let before = row.get("before").and_then(Value::as_object);
                    let after = row.get("after").and_then(Value::as_object);
                    let row_base_dps = {
                        let d = Self::trade_pick_dps(before);
                        if d > 0.0 { d } else { base_dps }
                    };
                    let row_base_ehp = before
                        .and_then(|m| m.get("TotalEHP"))
                        .and_then(Value::as_f64)
                        .filter(|&v| v > 0.0)
                        .unwrap_or(base_ehp);
                    let after_dps = Self::trade_pick_dps(after);
                    let after_ehp = after.and_then(|m| m.get("TotalEHP")).and_then(Value::as_f64).unwrap_or(row_base_ehp);
                    let dmg_pct = if row_base_dps > 0.0 {
                        (after_dps - row_base_dps) / row_base_dps * 100.0
                    } else {
                        row.pointer("/pct/FullDPS")
                            .or_else(|| row.pointer("/pct/AllDPS"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                    };
                    let ehp_pct = if row_base_ehp > 0.0 {
                        (after_ehp - row_base_ehp) / row_base_ehp * 100.0
                    } else {
                        row.pointer("/pct/TotalEHP").and_then(Value::as_f64).unwrap_or(0.0)
                    };
                    if upgrades_only && dmg_pct <= 0.05 && ehp_pct <= 0.05 {
                        continue;
                    }
                    let score = match mode {
                        "damage" => dmg_pct,
                        "survival" => ehp_pct,
                        _ => dmg_pct + ehp_pct,
                    };
                    scored.push((score, line.to_string(), dmg_pct, ehp_pct));
                }
            }
        }

        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });

        let modifiers: Vec<Value> = scored
            .into_iter()
            .enumerate()
            .map(|(i, (score, text, dmg_pct, ehp_pct))| {
                json!({
                    "text": text,
                    "damagePct": dmg_pct,
                    "ehpPct": ehp_pct,
                    "score": score,
                    "checked": i < 6 && score > 0.0,
                })
            })
            .collect();

        Ok(json!({
            "slot": slot,
            "itemId": item_id,
            "itemName": item_name,
            "baseName": base_name,
            "rarity": rarity,
            "isUnique": is_unique,
            "currentMods": current_mods,
            "modifiers": modifiers,
        }))
    }

    // -------------------------------------------------------------------------
    // v0.9.6 Overview Customization, Regex Pool, Planner & PoE1-only Stubs
    // -------------------------------------------------------------------------

    pub(crate) fn m_mercenary_stub() -> Value {
        json!({
            "available": false,
            "active": false,
            "sourceGroup": Value::Null,
            "grantedBy": Value::Null,
            "type": Value::Null,
            "types": [],
            "level": Value::Null,
            "effectiveLevel": Value::Null,
            "itemSet": Value::Null,
            "sharesItemSet": true,
            "uniqueSlots": [],
            "slots": [],
            "skills": [],
            "groups": [],
            "stats": Value::Null,
            "warnings": [],
        })
    }

    fn overview_columns_json(&self) -> Value {
        let col = |name: &str| {
            self.overview_columns
                .get(name)
                .map(|v| json!(v))
                .unwrap_or(Value::Null)
        };
        json!({
            "offence": col("offence"),
            "resources": col("resources"),
            "resists": col("resists"),
            "defences": col("defences"),
        })
    }

    pub(crate) fn m_get_overview_stats(&mut self, params: &Value) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let pl = summary.get("player").and_then(Value::as_object);
        let mn = summary.get("minion").and_then(Value::as_object);
        let mut stats = serde_json::Map::new();
        if let Some(fields) = params.get("fields").and_then(Value::as_array) {
            for f in fields {
                if let Some(k) = f.as_str() {
                    if let Some(minion_key) = k.strip_prefix("Minion.") {
                        if let Some(v) = mn.and_then(|m| m.get(minion_key)) {
                            stats.insert(k.to_string(), v.clone());
                        }
                    } else if let Some(v) = pl.and_then(|m| m.get(k)) {
                        stats.insert(k.to_string(), v.clone());
                    }
                }
            }
        } else if let Some(m) = pl {
            for (k, v) in m {
                stats.insert(k.clone(), v.clone());
            }
        }
        let has_minion = mn.is_some_and(|m| !m.is_empty());
        Ok(json!({
            "columns": self.overview_columns_json(),
            "stats": stats,
            "minion": has_minion,
        }))
    }

    pub(crate) fn m_set_overview_stats(&mut self, params: &Value) -> Value {
        if let Some(cols) = params.get("columns").and_then(Value::as_object) {
            for (k, v) in cols {
                if !matches!(k.as_str(), "offence" | "resources" | "resists" | "defences") {
                    continue;
                }
                if v.as_str() == Some("default") || v.is_null() {
                    self.overview_columns.remove(k);
                } else if let Some(arr) = v.as_array() {
                    let list: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    self.overview_columns.insert(k.clone(), list);
                }
            }
        }
        json!({ "columns": self.overview_columns_json() })
    }

    pub(crate) fn m_overview_stat_catalog(&mut self) -> Result<Value> {
        let summary = self.ensure_summary()?;
        let mut entries: Vec<Value> = Vec::new();
        let format_hint = |k: &str| -> (&'static str, bool, bool) {
            if k.contains("CritMultiplier") {
                ("%.0f%%", false, true)
            } else if k.ends_with("Chance") || k.ends_with("Resist") || k.contains("Reduction") || k.contains("Percent") {
                ("%.0f%%", true, false)
            } else if k.contains("Regen") {
                ("%.1f/s", false, false)
            } else if k == "Speed" {
                ("%.2f/s", false, false)
            } else {
                ("%.0f", false, false)
            }
        };
        if let Some(pl) = summary.get("player").and_then(Value::as_object) {
            for k in pl.keys() {
                let (fmt, pc, is_mod) = format_hint(k);
                entries.push(json!({
                    "key": k,
                    "label": k,
                    "fmt": fmt,
                    "pc": pc,
                    "mod": is_mod,
                    "minion": false,
                }));
            }
        }
        if let Some(mn) = summary.get("minion").and_then(Value::as_object) {
            for k in mn.keys() {
                let (fmt, pc, is_mod) = format_hint(k);
                entries.push(json!({
                    "key": format!("Minion.{k}"),
                    "label": k,
                    "fmt": fmt,
                    "pc": pc,
                    "mod": is_mod,
                    "minion": true,
                }));
            }
        }
        Ok(json!({ "stats": entries }))
    }

    pub(crate) fn m_import_game_builds(&mut self, params: &Value) -> Result<Value> {
        let files = params
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::Other("import_game_builds requires 'files' array".into()))?;
        let first = files
            .first()
            .ok_or_else(|| Error::Other("import_game_builds received empty files array".into()))?;
        let raw = first
            .get("json")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Other("missing json field in first file".into()))?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| first.get("name").and_then(Value::as_str));
        let mut res = self.m_import_game_build(&json!({ "json": raw, "name": name }))?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("loadouts".into(), json!(files.len()));
        }
        Ok(res)
    }

    pub(crate) fn m_planner_variants(&self) -> Value {
        let trees: Vec<Value> = self
            .specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                json!({
                    "id": i + 1,
                    "title": s.title.clone().unwrap_or_else(|| format!("Tree {}", i + 1)),
                    "nodes": s.nodes.len(),
                })
            })
            .collect();
        let item_sets: Vec<Value> = self
            .doc
            .item_sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| format!("Item Set {}", s.id)),
                })
            })
            .collect();
        let skill_sets: Vec<Value> = self
            .doc
            .skill_sets
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": s.title.clone().unwrap_or_else(|| format!("Skill Set {}", s.id)),
                })
            })
            .collect();
        let open_tree = (self.active_spec + 1) as u32;
        let open_items = self.doc.selection.active_item_set;
        let open_skills = self.doc.selection.active_skill_set;
        let rows = vec![json!({
            "name": self.build_name,
            "tree": open_tree,
            "items": open_items,
            "skills": open_skills,
        })];
        json!({
            "trees": trees,
            "itemSets": item_sets,
            "skillSets": skill_sets,
            "rows": rows,
            "open": { "tree": open_tree, "items": open_items, "skills": open_skills },
        })
    }

    pub(crate) fn m_item_regex_pool(&self, params: &Value) -> Value {
        let resolved = self.resolve_target_item(params);
        let req_base = params.get("baseName").and_then(Value::as_str).filter(|s| !s.is_empty());
        let req_type = params.get("type").and_then(Value::as_str).filter(|s| !s.is_empty());

        let base_name = resolved
            .as_ref()
            .map(|(_, it)| it.base_name.clone())
            .or_else(|| req_base.map(str::to_string))
            .unwrap_or_else(|| "Wrapped Quarterstaff".to_string());
        let base_entry = self.pack.base(&base_name);
        let item_type = req_type
            .map(str::to_string)
            .or_else(|| base_entry.map(|b| self.pack.str(b.item_type).to_string()))
            .unwrap_or_else(|| "Quarterstaff".to_string());
        let magic_only = matches!(item_type.as_str(), "Flask" | "Charm");
        let item_level = params
            .get("itemLevel")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .or_else(|| resolved.as_ref().and_then(|(_, it)| it.item_level))
            .unwrap_or(82);

        let tags: BTreeSet<String> = if let Some((_, it)) = &resolved {
            self.base_tags_for_item(it)
        } else if let Some(b) = base_entry {
            b.tags.iter().map(|&t| self.pack.str(t).to_string()).collect()
        } else {
            BTreeSet::from(["default".to_string()])
        };

        let mut grouped: BTreeMap<String, (&str, Vec<&pob2_data::model::Affix>)> = BTreeMap::new();
        for a in &self.pack.items().affixes {
            let pool = self.pack.str(a.pool);
            if !matches!(pool, "Item" | "Jewel" | "Flask" | "Charm") {
                continue;
            }
            if !self.affix_matches_tags(a, &tags) {
                continue;
            }
            let kind = self.pack.opt_str(a.kind).unwrap_or("Prefix");
            if !kind.eq_ignore_ascii_case("Prefix") && !kind.eq_ignore_ascii_case("Suffix") {
                continue;
            }
            let grp = self.pack.opt_str(a.group).unwrap_or(self.pack.str(a.id)).to_string();
            grouped.entry(grp).or_insert((kind, Vec::new())).1.push(a);
        }

        let mut families: Vec<Value> = Vec::new();
        for (grp, (kind, mut list)) in grouped.into_iter().take(120) {
            list.sort_by(|a, b| {
                b.level
                    .unwrap_or(0.0)
                    .partial_cmp(&a.level.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let template = list
                .first()
                .and_then(|a| a.lines.first())
                .map(|&l| self.pack.str(l).to_string())
                .unwrap_or_else(|| grp.clone());
            let lines: Vec<String> = list
                .first()
                .map(|a| a.lines.iter().map(|&l| self.pack.str(l).to_string()).collect())
                .unwrap_or_default();
            let tiers: Vec<Value> = list
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    json!({
                        "modId": self.pack.str(a.id),
                        "tier": i + 1,
                        "affix": self.pack.opt_str(a.affix).unwrap_or(""),
                        "level": a.level.unwrap_or(1.0) as u32,
                        "lines": a.lines.iter().map(|&l| self.pack.str(l)).collect::<Vec<_>>(),
                    })
                })
                .collect();
            families.push(json!({
                "id": grp,
                "affixType": if kind.eq_ignore_ascii_case("Suffix") { "Suffix" } else { "Prefix" },
                "source": "base",
                "group": grp,
                "template": template,
                "lines": lines,
                "tags": [],
                "tiers": tiers,
            }));
        }

        let implicits: Vec<String> = resolved
            .as_ref()
            .map(|(_, it)| {
                it.mods
                    .iter()
                    .filter(|m| matches!(m.section, ModSection::Implicit))
                    .map(|m| m.text.clone())
                    .collect()
            })
            .unwrap_or_default();

        let equipped = resolved.map(|(id, it)| {
            let mods: Vec<Value> = it
                .mods
                .iter()
                .filter(|m| matches!(m.section, ModSection::Explicit | ModSection::Crafted))
                .map(|m| {
                    json!({
                        "line": m.text,
                        "familyId": Value::Null,
                        "modId": Value::Null,
                        "tier": Value::Null,
                        "values": [],
                    })
                })
                .collect();
            json!({
                "itemId": id,
                "name": item_display_name(&it),
                "rarity": format!("{:?}", it.rarity),
                "baseName": it.base_name,
                "itemLevel": it.item_level,
                "raw": render_item_raw(&it),
                "mods": mods,
            })
        });

        json!({
            "game": "poe2",
            "baseName": base_name,
            "itemType": item_type,
            "itemClass": item_type,
            "itemLevel": item_level,
            "magicOnly": magic_only,
            "availableSources": [{ "id": "base", "label": "Base" }],
            "activeSources": ["base"],
            "implicits": implicits,
            "families": families,
            "equipped": equipped,
        })
    }
}
