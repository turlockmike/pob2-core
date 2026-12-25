//! GGG in-game Build Planner `.build` JSON import and export (CAP-02 §6.3, §7).
//!
//! A `.build` file (`Documents/My Games/Path of Exile 2/BuildPlanner/*.build`, also served by
//! poe.ninja) is a planner skeleton:
//!
//! ```json
//! { "name": "...", "author": "...", "ascendancy": "Mercenary3",
//!   "passives": [{ "id": "attributes107" }, { "id": "ailments38", "weapon_set": 1 }],
//!   "skills": [{ "id": "Metadata/Items/Gem/SkillGemFrostBomb",
//!                "support_skills": [{ "id": "Metadata/Items/Gems/SupportGemSpellEcho" }] }] }
//! ```
//!
//! Passives are tree `stringId`s (not hashes) and gems are gem `gameId`s, which GGG writes with
//! either the `Metadata/Items/Gem/` or `Metadata/Items/Gems/` prefix. There is no gear, gem level
//! or configuration; the import says so with an `import.ggg_build_partial` info diagnostic.
//! Input the importer cannot map is kept (unresolved passives in `passthrough`, unresolved gems
//! disabled with their raw id) and reported, so export can write it back (C3).

use crate::doc::*;
use crate::error::{diag, ImportError};
use pob2_data::model::node_flags;
use pob2_data::{Diagnostic, Pack};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// `passthrough` parent / section name holding `.build` data the BuildDoc has no field for.
pub const PASSTHROUGH_SECTION: &str = "GggBuild";

const TOP_KEYS: [&str; 5] = ["name", "author", "ascendancy", "passives", "skills"];

/// `true` when `root` is a `.build` document: `passives` is an array and none of the GGG
/// character JSON keys (`character`, `class`, `equipment`) are present.
pub fn is_ggg_build(root: &Value) -> bool {
    let Some(obj) = root.as_object() else { return false };
    obj.get("passives").is_some_and(Value::is_array) && !obj.contains_key("character") && !obj.contains_key("class") && !obj.contains_key("equipment")
}

/// Gem id with the `Metadata/Items/Gems/` prefix folded to `Metadata/Items/Gem/`, so both
/// spellings GGG writes compare equal.
pub fn normalize_gem_id(id: &str) -> String {
    match id.trim().strip_prefix("Metadata/Items/Gems/") {
        Some(rest) => format!("Metadata/Items/Gem/{rest}"),
        None => id.trim().to_owned(),
    }
}

/// Pack gems keyed by normalized `gameId`, then by normalized metadata id (first wins, pack order).
fn gem_index(pack: &Pack) -> HashMap<String, usize> {
    let gems = &pack.skills().gems;
    let mut idx = HashMap::with_capacity(gems.len() * 2);
    for (n, g) in gems.iter().enumerate() {
        idx.entry(normalize_gem_id(pack.str(g.game_id))).or_insert(n);
    }
    for (n, g) in gems.iter().enumerate() {
        idx.entry(normalize_gem_id(pack.str(g.id))).or_insert(n);
    }
    idx
}

/// Tree node `stringId` → hash for one tree version (empty when the version is not in the pack).
pub fn string_id_index<'p>(pack: &'p Pack, version: &str) -> HashMap<&'p str, u32> {
    pack.tree(version)
        .map(|t| t.nodes.iter().filter_map(|n| pack.opt_str(n.string_id).map(|s| (s, n.hash))).collect())
        .unwrap_or_default()
}

/// Resolve one tree `stringId` to its node hash.
pub fn node_hash_for_string_id(pack: &Pack, version: &str, string_id: &str) -> Option<u32> {
    pack.tree(version)?.nodes.iter().find(|n| pack.opt_str(n.string_id) == Some(string_id)).map(|n| n.hash)
}

/// Import a `.build` document. Errors only when the text is not JSON or not a `.build` object
/// (`import.json_malformed`, `import.unknown_format`); everything else becomes diagnostics.
pub fn import(text: &str, pack: &Pack) -> Result<BuildDoc, ImportError> {
    let root: Value = serde_json::from_str(text).map_err(|e| {
        ImportError::new("import.json_malformed", "json", format!("invalid JSON: {e}")).at(format!("line {} column {}", e.line(), e.column()))
    })?;
    if !is_ggg_build(&root) {
        return Err(ImportError::new(
            "import.unknown_format",
            "json",
            "JSON is not a GGG Build Planner .build (expected an object with a passives array and no character/equipment)",
        ));
    }
    let version = pack.header().latest_tree_version.clone();
    let mut doc = BuildDoc::empty(SourceFormat::GggBuild, version.clone());
    let mut d: Vec<Diagnostic> = Vec::new();
    let mut extra = XmlAttrs::new();

    for (k, v) in root.as_object().into_iter().flatten() {
        if !TOP_KEYS.contains(&k.as_str()) {
            d.push(diag::info("import.unknown_attribute", k.as_str(), format!("unknown .build key {k:?} ({}) not imported", kind(v)), k.as_str()));
        }
    }
    doc.character.name = str_field(&root, "name", "name", &mut d);
    if let Some(a) = str_field(&root, "author", "author", &mut d) {
        extra.insert("author".into(), a);
    }
    doc.character.level = 1;
    doc.character.level_auto = true;
    character(&mut doc, pack, &version, str_field(&root, "ascendancy", "ascendancy", &mut d), &mut d);

    let by_sid = string_id_index(pack, &version);
    let mut unresolved_passives = 0usize;
    for (n, p) in root.get("passives").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
        let loc = format!("passives[{n}]");
        let Some(sid) = p.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            d.push(diag::warning("import.unknown_node", format!("{}", p.get("id").unwrap_or(&Value::Null)), "passive entry has no string id; skipped", format!("{loc}.id")));
            continue;
        };
        let ws = weapon_set(p, &loc, &mut d);
        let add_text = p.get("additional_text").and_then(Value::as_str).map(str::trim);
        for k in p.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| *k != "id" && *k != "weapon_set" && *k != "additional_text") {
            d.push(diag::info("import.unknown_attribute", k.as_str(), format!("unknown passive key {k:?} not imported"), format!("{loc}.{k}")));
        }
        match by_sid.get(sid) {
            Some(&hash) => {
                if let Some(prev) = doc.passives.nodes.get(&hash) {
                    if prev.weapon_set != ws {
                        d.push(diag::warning(
                            "import.unknown_node",
                            sid,
                            format!("passive {sid:?} listed twice (weapon sets {} and {ws}); keeping {ws}", prev.weapon_set),
                            loc.as_str(),
                        ));
                    }
                }
                doc.passives.nodes.insert(hash, AllocNode { weapon_set: ws, res: Res::Resolved });
                if let Some(attr) = add_text.and_then(|t| t.strip_prefix("Allocate ")).and_then(Attribute::from_name) {
                    doc.passives.attribute_choices.insert(hash, attr);
                }
            }
            None => {
                unresolved_passives += 1;
                d.push(diag::warning("import.unknown_node", sid, format!("passive {sid:?} is not a node stringId in tree {version}; kept for export"), loc.as_str()));
                let mut el = XmlElement::new("Passive");
                el.attrs.push(("id".into(), sid.to_owned()));
                if ws != 0 {
                    el.attrs.push(("weapon_set".into(), ws.to_string()));
                }
                doc.passthrough.elements.push((PASSTHROUGH_SECTION.into(), el));
            }
        }
    }

    let gems = gem_index(pack);
    let mut groups = Vec::new();
    match root.get("skills") {
        None | Some(Value::Null) => {}
        Some(Value::Array(skills)) => {
            for (n, sk) in skills.iter().enumerate() {
                let loc = format!("skills[{n}]");
                if !sk.is_object() {
                    d.push(diag::warning("import.unknown_gem", kind(sk), format!("skill entry is {}, expected an object; skipped", kind(sk)), loc.as_str()));
                    continue;
                }
                for k in sk.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| *k != "id" && *k != "support_skills") {
                    d.push(diag::info("import.unknown_attribute", k.as_str(), format!("unknown skill key {k:?} not imported"), format!("{loc}.{k}")));
                }
                let mut list = vec![gem(pack, &gems, sk, false, &loc, &mut d)];
                match sk.get("support_skills") {
                    None | Some(Value::Null) => {}
                    Some(Value::Array(sups)) => {
                        for (k, sup) in sups.iter().enumerate() {
                            list.push(gem(pack, &gems, sup, true, &format!("{loc}.support_skills[{k}]"), &mut d));
                        }
                    }
                    Some(other) => d.push(diag::warning(
                        "import.unknown_gem",
                        kind(other),
                        format!("support_skills is {}, expected an array; supports skipped", kind(other)),
                        format!("{loc}.support_skills"),
                    )),
                }
                groups.push(group(list));
            }
        }
        Some(other) => d.push(diag::warning("import.unknown_gem", kind(other), format!("skills is {}, expected an array; skipped", kind(other)), "skills")),
    }
    // PoB `GuessMainSocketGroup`: first group with the most gems (1-based).
    let mut best = (0usize, 1u32);
    for (n, g) in groups.iter().enumerate() {
        if g.gems.len() > best.0 {
            best = (g.gems.len(), n as u32 + 1);
        }
    }
    doc.selection.main_socket_group = best.1;
    doc.selection.main_group_guessed = true;
    if !groups.is_empty() {
        d.push(diag::info(
            "import.main_group_guessed",
            format!("group {}", best.1),
            format!("main socket group {} guessed as the first largest group ({} gems)", best.1, best.0),
            "skills",
        ));
    }
    let gem_count: usize = groups.iter().map(|g| g.gems.len()).sum();
    doc.skill_sets.push(SkillSet { id: 1, title: None, groups, xml_extra: BTreeMap::new() });
    doc.item_sets.push(ItemSet { id: 1, title: None, use_second_weapon_set: false, slots: Vec::new(), rune_slots: Vec::new(), xml_extra: BTreeMap::new() });
    doc.config.sets.push(ConfigSet {
        id: 1,
        title: None,
        inputs: BTreeMap::new(),
        placeholders: BTreeMap::new(),
        custom_mods: Vec::new(),
        unresolved_vars: Vec::new(),
        xml_extra: BTreeMap::new(),
    });
    let mut info = diag::info(
        "import.ggg_build_partial",
        doc.character.name.clone().unwrap_or_default(),
        "a .build file carries only ascendancy, passives (with weapon sets) and skill/support gem ids; \
         gear, jewels, attribute choices, character level, gem levels/quality and configuration are not in it \
         (level 1 with auto-level, gems at their natural max level)",
        "",
    );
    info.data = Some(serde_json::json!({
        "passives": doc.passives.nodes.len() + unresolved_passives,
        "passives_resolved": doc.passives.nodes.len(),
        "passives_unresolved": unresolved_passives,
        "skill_groups": doc.skill_sets[0].groups.len(),
        "gems": gem_count,
    }));
    d.push(info);
    if !extra.is_empty() {
        doc.passthrough.section_attrs.insert(PASSTHROUGH_SECTION.into(), extra);
    }
    doc.diagnostics = d;
    crate::resolve::resolve(&mut doc, pack);
    Ok(doc)
}

/// JSON type name for diagnostics.
fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Optional string field; a non-string value is reported and ignored.
fn str_field(v: &Value, key: &str, loc: &str, d: &mut Vec<Diagnostic>) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => {
            d.push(diag::warning("import.unknown_attribute", key, format!("{key} is {}, expected a string; ignored", kind(other)), loc));
            None
        }
    }
}

/// `weapon_set`: absent/null ⇒ 0 (both sets); 1 or 2 ⇒ that set; anything else ⇒ 0 + diagnostic.
fn weapon_set(p: &Value, loc: &str, d: &mut Vec<Diagnostic>) -> WeaponSet {
    match p.get("weapon_set") {
        None | Some(Value::Null) => 0,
        Some(v) => match v.as_u64() {
            Some(n @ 1..=2) => n as WeaponSet,
            _ => {
                d.push(diag::warning(
                    "import.unknown_node",
                    v.to_string(),
                    format!("weapon_set {v} is not 1 or 2; node allocated for both weapon sets"),
                    format!("{loc}.weapon_set"),
                ));
                0
            }
        },
    }
}

/// `ascendancy` (`Mercenary3` internal id, an ascendancy name, or a bare class name) → character.
fn character(doc: &mut BuildDoc, pack: &Pack, version: &str, asc: Option<String>, d: &mut Vec<Diagnostic>) {
    let raw = asc.unwrap_or_default();
    let c = &mut doc.character;
    let p = &mut doc.passives;
    c.ggg_class = Some(raw.clone()).filter(|r| !r.is_empty());
    c.target_version = Some("0_1".into());
    if raw.is_empty() {
        c.class_res = Res::Unresolved;
        c.ascendancy_res = Res::Unresolved;
        d.push(diag::error("import.unknown_class", "", "the .build has no ascendancy; class unknown", "ascendancy"));
        return;
    }
    if let Some((class, a)) = pack.ascendancy(version, &raw) {
        c.class = pack.str(class.name).to_owned();
        c.class_res = Res::Resolved;
        c.ascendancy = Some(pack.str(a.name).to_owned());
        c.ascendancy_res = Res::Resolved;
        p.class_id = Some(class.integer_id);
        p.ascend_class_id = Some(a.index);
        p.ascendancy_internal_id = pack.opt_str(a.internal_id).map(str::to_owned);
        return;
    }
    // `Witch3b` → `Witch`: the class is the text before the ascendancy number.
    let base = raw.split(|ch: char| ch.is_ascii_digit()).next().unwrap_or("");
    match pack.class(version, base).or_else(|| pack.class(version, &raw)) {
        Some(class) => {
            c.class = pack.str(class.name).to_owned();
            c.class_res = Res::Resolved;
            c.ascendancy_res = Res::Resolved;
            p.class_id = Some(class.integer_id);
            p.ascend_class_id = Some(0);
            if pack.class(version, &raw).is_none() {
                c.ascendancy_res = Res::Unresolved;
                d.push(diag::warning(
                    "import.unknown_ascendancy",
                    raw.as_str(),
                    format!("unknown ascendancy {raw:?}; imported as {} without ascendancy", c.class),
                    "ascendancy",
                ));
            }
        }
        None => {
            c.class = base.to_owned();
            c.class_res = Res::Unresolved;
            c.ascendancy_res = Res::Unresolved;
            d.push(diag::error("import.unknown_class", raw.as_str(), format!("ascendancy/class {raw:?} is not in tree {version}"), "ascendancy"));
        }
    }
}

/// One `.build` gem entry (`{"id": "Metadata/Items/Gem/..."}`) → GemInstance. `in_support_list`
/// is only the fallback support flag for unresolved gems; resolved gems take the pack's flag
/// (a skill gem listed under `support_skills`, e.g. Tornado under Cast on Dodge, stays active).
fn gem(pack: &Pack, idx: &HashMap<String, usize>, v: &Value, in_support_list: bool, loc: &str, d: &mut Vec<Diagnostic>) -> GemInstance {
    let raw = v.get("id").and_then(Value::as_str).map(str::trim).unwrap_or("").to_owned();
    if let Some(o) = v.as_object() {
        for k in o.keys().filter(|k| *k != "id") {
            d.push(diag::info("import.unknown_attribute", k.as_str(), format!("unknown gem key {k:?} not imported"), format!("{loc}.{k}")));
        }
    }
    let found = idx.get(&normalize_gem_id(&raw)).and_then(|&i| pack.skills().gems.get(i)).filter(|_| !raw.is_empty());
    let mut g = GemInstance {
        name_spec: found.map(|g| pack.str(g.name).to_owned()).unwrap_or_else(|| raw.rsplit('/').next().unwrap_or("").to_owned()),
        gem_id: Some(found.map(|g| pack.str(g.game_id).to_owned()).unwrap_or_else(|| raw.clone())).filter(|s| !s.is_empty()),
        variant_id: found.map(|g| pack.str(g.variant_id).to_owned()),
        skill_id: found.map(|g| pack.str(g.granted_effect_id).to_owned()),
        resolved_gem: found.map(|g| pack.str(g.id).to_owned()),
        res: Res::from_bool(found.is_some()),
        support: found.map(|g| g.support).unwrap_or(in_support_list),
        level: found.map(|g| g.natural_max_level.clamp(1.0, 40.0) as u32).unwrap_or(1),
        quality: 0,
        enabled: found.is_some(),
        enable_global1: true,
        enable_global2: true,
        count: 1,
        corrupted: false,
        corrupt_level: None,
        skill_minion: None,
        minion_res: Res::Unchecked,
        reservation: None,
        xml_extra: BTreeMap::new(),
    };
    if found.is_none() {
        g.enabled = false;
        let shown = if raw.is_empty() { v.get("id").map(Value::to_string).unwrap_or_else(|| "missing".into()) } else { raw.clone() };
        d.push(diag::error("import.unknown_gem", shown.as_str(), format!("gem {shown:?} is not in the pack; kept disabled"), format!("{loc}.id")));
    }
    g
}

/// Socket group around `.build` gems (the skill first, then its supports in file order).
fn group(gems: Vec<GemInstance>) -> SocketGroup {
    SocketGroup {
        label: String::new(),
        enabled: true,
        include_in_full_dps: false,
        group_count: None,
        slot: None,
        source: None,
        origin: GroupOrigin::Gem,
        innate_slot: None,
        set1: true,
        set2: true,
        main_active_skill: 1,
        main_active_skill_calcs: 1,
        gems,
        xml_extra: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct OutBuild {
    name: String,
    author: String,
    ascendancy: String,
    passives: Vec<OutPassive>,
    skills: Vec<OutSkill>,
}

#[derive(Serialize)]
struct OutPassive {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    weapon_set: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_text: Option<String>,
}

/// Strip `{` and `}` braces from `.build` text fields so GGG's in-game BuildPlanner parser
/// never breaks on embedded template/markup braces.
pub fn sanitize_build_text(s: &str) -> String {
    if !s.contains('{') && !s.contains('}') {
        return s.to_owned();
    }
    s.chars().filter(|&c| c != '{' && c != '}').collect()
}

#[derive(Serialize)]
struct OutSkill {
    id: String,
    support_skills: Vec<OutGem>,
}

#[derive(Serialize)]
struct OutGem {
    id: String,
}

/// Export `doc` as `.build` JSON (see [`export_with_diagnostics`]).
pub fn export(doc: &BuildDoc, pack: &Pack) -> String {
    export_with_diagnostics(doc, pack).0
}

/// Export `doc` as deterministic, pretty-printed `.build` JSON (2-space indent, keys in GGG's
/// order: name, author, ascendancy, passives, skills). Passives are sorted by node hash with
/// unresolved `.build` passives from `passthrough` appended; `weapon_set` is written only for
/// weapon-set nodes. Class-start roots, nodes without a `stringId`,
/// item-granted socket groups and gems without an id are left out with a diagnostic.
pub fn export_with_diagnostics(doc: &BuildDoc, pack: &Pack) -> (String, Vec<Diagnostic>) {
    let mut d = Vec::new();
    let version = doc.tree_version.as_str();
    let tree = pack.tree(version);
    let ascendancy = doc
        .passives
        .ascendancy_internal_id
        .clone()
        .or_else(|| {
            let a = doc.character.ascendancy.as_deref().filter(|a| !a.is_empty() && *a != "None")?;
            pack.ascendancy(version, a).and_then(|(_, a)| pack.opt_str(a.internal_id)).map(str::to_owned)
        })
        .or_else(|| doc.character.ggg_class.clone().filter(|_| doc.source == SourceFormat::GggBuild))
        .unwrap_or_else(|| doc.character.class.clone());

    let mut passives = Vec::with_capacity(doc.passives.nodes.len());
    for (&hash, a) in &doc.passives.nodes {
        let node = tree.and_then(|t| t.node(hash));
        match node.and_then(|n| pack.opt_str(n.string_id).map(|s| (n, s))) {
            // The class root is implied by the ascendancy; the ascendancy start node is written
            // (GGG's own files list it, e.g. moon_blaster's AscendancyMercenary3 start).
            Some((n, _)) if n.has(node_flags::CLASS_START) => {}
            Some((n, sid)) => {
                let additional_text = if let Some(attr) = doc.passives.attribute_choices.get(&hash) {
                    Some(format!("Allocate {}", attr.name()))
                } else if n.has(node_flags::ATTRIBUTE) {
                    Some("Allocate Strength".to_owned())
                } else {
                    None
                };
                passives.push(OutPassive {
                    id: sanitize_build_text(sid),
                    weapon_set: Some(a.weapon_set).filter(|w| (1..=2).contains(w)),
                    additional_text: additional_text.map(|t| sanitize_build_text(&t)),
                });
            }
            None => d.push(diag::warning(
                "export.unknown_node",
                hash.to_string(),
                format!("node {hash} has no stringId in tree {version}; left out of the .build"),
                format!("passives.nodes.{hash}"),
            )),
        }
    }
    for el in doc.passthrough.children_of(PASSTHROUGH_SECTION).filter(|e| e.name == "Passive") {
        if let Some(id) = el.attr("id") {
            passives.push(OutPassive {
                id: sanitize_build_text(id),
                weapon_set: el.attr("weapon_set").and_then(|w| w.parse().ok()).filter(|w| (1..=2).contains(w)),
                additional_text: el.attr("additional_text").map(sanitize_build_text),
            });
        }
    }

    let mut skills = Vec::new();
    for (gi, g) in doc.groups().iter().enumerate() {
        if g.origin != GroupOrigin::Gem {
            d.push(diag::info("export.item_skill_skipped", g.label.as_str(), "item-granted socket group has no .build form; left out", format!("groups[{gi}]")));
            continue;
        }
        let mut ids = Vec::new();
        for (ki, gem) in g.gems.iter().enumerate() {
            match gem_id_for_export(pack, gem) {
                Some(id) => ids.push(id),
                None => d.push(diag::warning(
                    "export.unknown_gem",
                    gem.name_spec.as_str(),
                    format!("gem {:?} has no gem id; left out of the .build", gem.name_spec),
                    format!("groups[{gi}].gems[{ki}]"),
                )),
            }
        }
        let mut it = ids.into_iter();
        if let Some(first) = it.next() {
            skills.push(OutSkill { id: first, support_skills: it.map(|id| OutGem { id }).collect() });
        }
    }

    let out = OutBuild {
        name: sanitize_build_text(&doc.character.name.clone().unwrap_or_default()),
        author: sanitize_build_text(
            &doc.passthrough
                .section_attrs
                .get(PASSTHROUGH_SECTION)
                .and_then(|a| a.get("author"))
                .cloned()
                .unwrap_or_default(),
        ),
        ascendancy: sanitize_build_text(&ascendancy),
        passives,
        skills,
    };
    (serde_json::to_string_pretty(&out).expect("plain structs always serialize"), d)
}

/// Gem `gameId` (the id GGG writes), from the resolved pack gem, else the gem id as imported.
fn gem_id_for_export(pack: &Pack, gem: &GemInstance) -> Option<String> {
    if let Some(g) = gem.resolved_gem.as_deref().and_then(|id| pack.gem(id)) {
        return Some(pack.str(g.game_id).to_owned());
    }
    gem.gem_id.clone().filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gem_ids_normalize_both_prefixes() {
        assert_eq!(normalize_gem_id("Metadata/Items/Gems/SupportGemPierce"), "Metadata/Items/Gem/SupportGemPierce");
        assert_eq!(normalize_gem_id(" Metadata/Items/Gem/SupportGemPierce "), "Metadata/Items/Gem/SupportGemPierce");
        assert_eq!(normalize_gem_id("Other/Gems/X"), "Other/Gems/X");
    }

    #[test]
    fn build_detection_is_distinct_from_character_json() {
        assert!(is_ggg_build(&json!({"ascendancy": "Mercenary3", "passives": [], "skills": []})));
        assert!(is_ggg_build(&json!({"passives": [{"id": "x"}]})));
        assert!(!is_ggg_build(&json!({"class": "Witch3", "passives": {"hashes": []}, "equipment": []})));
        assert!(!is_ggg_build(&json!({"class": "Witch3", "passives": [], "equipment": []})));
        assert!(!is_ggg_build(&json!({"character": {"passives": []}, "passives": []})));
        assert!(!is_ggg_build(&json!({"skills": []})));
        assert!(!is_ggg_build(&json!([1, 2])));
    }

    #[test]
    fn weapon_set_values() {
        let mut d = Vec::new();
        assert_eq!(weapon_set(&json!({"id": "a"}), "p", &mut d), 0);
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": null}), "p", &mut d), 0);
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": 1}), "p", &mut d), 1);
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": 2}), "p", &mut d), 2);
        assert!(d.is_empty());
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": 3}), "p", &mut d), 0);
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": "1"}), "p", &mut d), 0);
        assert_eq!(weapon_set(&json!({"id": "a", "weapon_set": -1}), "p", &mut d), 0);
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|x| x.code == "import.unknown_node" && x.location.as_deref() == Some("p.weapon_set")));
    }

    #[test]
    fn field_kinds_and_strings() {
        let mut d = Vec::new();
        assert_eq!(str_field(&json!({"name": "x"}), "name", "name", &mut d).as_deref(), Some("x"));
        assert_eq!(str_field(&json!({"name": null}), "name", "name", &mut d), None);
        assert_eq!(str_field(&json!({}), "name", "name", &mut d), None);
        assert!(d.is_empty());
        assert_eq!(str_field(&json!({"name": 5}), "name", "name", &mut d), None);
        assert_eq!(d.len(), 1);
        assert_eq!(kind(&json!([])), "an array");
        assert_eq!(kind(&json!(true)), "a boolean");
        assert_eq!(kind(&Value::Null), "null");
    }

    #[test]
    fn sanitize_build_text_strips_braces_without_altering_clean_text() {
        assert_eq!(sanitize_build_text("Clean Build Name"), "Clean Build Name");
        assert_eq!(sanitize_build_text("Build {v1.0} [Minion]"), "Build v1.0 [Minion]");
        assert_eq!(sanitize_build_text("{{nested}}"), "nested");
    }

    #[test]
    fn export_emits_additional_text_on_attribute_passives_and_sanitizes_braces() {
        let pack_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
        if !pack_path.is_file() {
            return;
        }
        let pack = Pack::open(&pack_path).unwrap();
        let ver = pack.header().latest_tree_version.clone();
        let tree = pack.tree(&ver).unwrap();
        let attr_node = tree
            .nodes
            .iter()
            .find(|n| n.has(node_flags::ATTRIBUTE) && pack.opt_str(n.string_id).is_some())
            .expect("pack has an attribute travel node");
        let sid = pack.opt_str(attr_node.string_id).unwrap().to_owned();

        let mut doc = BuildDoc::empty(SourceFormat::Xml, ver);
        doc.character.name = Some("Spectre {1.0} Build".into());
        doc.character.class = "Witch".into();
        doc.passthrough
            .section_attrs
            .entry(PASSTHROUGH_SECTION.into())
            .or_default()
            .insert("author".into(), "Tester {alpha}".into());
        doc.passives.nodes.insert(attr_node.hash, AllocNode { weapon_set: 0, res: Res::Resolved });
        doc.passives.attribute_choices.insert(attr_node.hash, Attribute::Int);

        let (json_out, _) = export_with_diagnostics(&doc, &pack);
        let parsed: Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed["name"], "Spectre 1.0 Build");
        assert_eq!(parsed["author"], "Tester alpha");
        let p0 = parsed["passives"].as_array().unwrap().iter().find(|p| p["id"] == sid).unwrap();
        assert_eq!(p0["additional_text"], "Allocate Intelligence");

        // Round-trip import restores attribute choice without unknown_attribute warning.
        let re = import(&json_out, &pack).unwrap();
        assert_eq!(re.passives.attribute_choices.get(&attr_node.hash), Some(&Attribute::Int));
        assert!(!re.diagnostics.iter().any(|d| d.code == "import.unknown_attribute"));
    }
}
