//! PoB2 XML import/export (CAP-02 §6.2, §7). Known elements and attributes map to typed
//! BuildDoc fields; everything else that is well formed is kept in `xml_extra` maps or in
//! [`Passthrough`] and written back on export, so `import(export(import(x))) == import(x)`.
//! Engine outputs (`PlayerStat`, `MinionStat`, `FullDPSSkill`) are never read back as inputs.

use crate::doc::*;
use crate::error::{diag, ImportError};
use crate::itemtext;
use crate::xmltree::{self, escape_attr, write_element};
use pob2_data::Diagnostic;
use std::collections::BTreeMap;

/// Section order PoB2 writes (sorted).
pub const SECTION_ORDER: [&str; 10] = ["Build", "Calcs", "Config", "Import", "Items", "Notes", "Party", "Skills", "Tree", "TreeView"];

fn section_rank(name: &str) -> usize {
    SECTION_ORDER.iter().position(|s| *s == name).unwrap_or(SECTION_ORDER.len())
}

struct Attrs {
    list: Vec<(String, String)>,
}

impl Attrs {
    fn of(el: &XmlElement) -> Attrs {
        Attrs { list: el.attrs.clone() }
    }
    fn take(&mut self, key: &str) -> Option<String> {
        let pos = self.list.iter().position(|(k, _)| k == key)?;
        Some(self.list.remove(pos).1)
    }
    fn take_u32(&mut self, key: &str) -> Option<u32> {
        self.take(key).and_then(|v| v.trim().parse().ok())
    }
    fn take_bool(&mut self, key: &str, default: bool) -> bool {
        match self.take(key).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        }
    }
    /// Remaining attributes; those not in `known` raise `import.unknown_attribute` (info).
    fn rest(self, known: &[&str], path: &str, diags: &mut Vec<Diagnostic>) -> XmlAttrs {
        let mut out = BTreeMap::new();
        for (k, v) in self.list {
            if !known.contains(&k.as_str()) {
                diags.push(diag::info(
                    "import.unknown_attribute",
                    format!("{path}@{k}"),
                    format!("unknown attribute {k:?} on {path}; preserved for export"),
                    path,
                ));
            }
            out.insert(k, v);
        }
        out
    }
}

fn parse_id_list(s: &str) -> Vec<u32> {
    s.split(|c: char| !c.is_ascii_digit()).filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect()
}

struct XCtx {
    doc: BuildDoc,
    diags: Vec<Diagnostic>,
}

impl XCtx {
    fn pass(&mut self, parent: &str, el: &XmlElement) {
        self.doc.passthrough.elements.push((parent.to_owned(), el.clone()));
    }
}

/// Parse PoB2 XML text into a BuildDoc (no pack resolution; see [`crate::resolve`]).
pub fn import(text: &str, source: SourceFormat) -> Result<BuildDoc, ImportError> {
    let root = xmltree::parse(text)?;
    match root.name.as_str() {
        "PathOfBuilding2" => {}
        "PathOfBuilding" => {
            return Err(ImportError::new(
                "import.poe1_build",
                "xml",
                "this is a Path of Building (PoE1) build; only PathOfBuilding2 is supported",
            ))
        }
        other => return Err(ImportError::new("import.unknown_format", "xml", format!("unknown XML root element <{other}>"))),
    }
    let mut cx = XCtx { doc: BuildDoc::empty(source, String::new()), diags: Vec::new() };
    cx.doc.passthrough.root_attrs = root.attrs.iter().cloned().collect();
    for el in root.elements() {
        match el.name.as_str() {
            "Build" => cx.build(el),
            "Tree" => cx.tree(el),
            "Items" => cx.items(el),
            "Skills" => cx.skills(el),
            "Config" => cx.config(el),
            _ => cx.pass("", el),
        }
    }
    // Root passthrough in canonical section order so export → import is a fixed point.
    let (mut roots, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut cx.doc.passthrough.elements).into_iter().partition(|(p, _)| p.is_empty());
    roots.sort_by_key(|(_, e)| section_rank(&e.name));
    cx.doc.passthrough.elements = roots.into_iter().chain(rest).collect();
    let XCtx { mut doc, diags } = cx;
    doc.diagnostics = diags;
    Ok(doc)
}

impl XCtx {
    fn build(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        let c = &mut self.doc.character;
        c.level = a.take_u32("level").map(|l| l.clamp(1, 100)).unwrap_or(1);
        c.target_version = a.take("targetVersion");
        c.class = a.take("className").unwrap_or_default();
        c.ascendancy = a.take("ascendClassName").filter(|s| !s.is_empty() && s != "None");
        c.level_auto = a.take_bool("characterLevelAutoMode", false);
        let main = a.take_u32("mainSkillIndex");
        let main2 = a.take_u32("mainSocketGroup");
        self.doc.selection.main_socket_group = main.or(main2).unwrap_or(1);
        c.xml_extra = a.rest(&["viewMode"], "Build", &mut self.diags);
        for child in el.elements() {
            match child.name.as_str() {
                "Spectre" => {
                    if let Some(id) = child.attr("id") {
                        self.doc.spectres.push(id.to_owned());
                    }
                }
                "BeastCompanion" => {
                    if let Some(id) = child.attr("id") {
                        self.doc.beasts.push(id.to_owned());
                    }
                }
                "PlayerStat" | "MinionStat" | "FullDPSSkill" => {}
                _ => self.pass("Build", child),
            }
        }
    }

    fn tree(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        let active = a.take_u32("activeSpec").unwrap_or(1).max(1);
        let rest = a.rest(&[], "Tree", &mut self.diags);
        if !rest.is_empty() {
            self.doc.passthrough.section_attrs.insert("Tree".into(), rest);
        }
        let specs: Vec<&XmlElement> = el.elements().filter(|e| e.name == "Spec").collect();
        let active_idx = if (active as usize) <= specs.len() { active as usize - 1 } else { 0 };
        self.doc.selection.active_spec = active_idx as u32 + 1;
        let mut spec_n = 0;
        for child in el.elements() {
            if child.name == "Spec" {
                if spec_n == active_idx {
                    self.spec(child);
                } else {
                    self.pass("Tree", child);
                }
                spec_n += 1;
            } else {
                self.pass("Tree", child);
            }
        }
    }

    fn spec(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        let p = &mut self.doc.passives;
        p.title = a.take("title");
        self.doc.tree_version = a.take("treeVersion").unwrap_or_default();
        let legacy_class = a.take_u32("classId");
        let internal_class = a.take_u32("classInternalId");
        p.class_id = internal_class.or(legacy_class);
        p.ascend_class_id = a.take_u32("ascendClassId");
        p.ascendancy_internal_id = a.take("ascendancyInternalId");
        p.secondary_ascend_class_id = a.take_u32("secondaryAscendClassId");
        for h in parse_id_list(&a.take("nodes").unwrap_or_default()) {
            p.nodes.insert(h, AllocNode { weapon_set: 0, res: Res::Unchecked });
        }
        if let Some(me) = a.take("masteryEffects") {
            for pair in me.split('}') {
                let ids = parse_id_list(pair);
                if let [node, effect] = ids[..] {
                    p.mastery_effects.insert(node, effect);
                }
            }
        }
        p.xml_extra = a.rest(&[], "Tree/Spec", &mut self.diags);
        for child in el.elements() {
            let name = child.name.as_str();
            if let Some(set) = name.strip_prefix("WeaponSet").and_then(|n| n.parse::<WeaponSet>().ok()) {
                for h in parse_id_list(child.attr("nodes").unwrap_or("")) {
                    match self.doc.passives.nodes.get_mut(&h) {
                        Some(n) => n.weapon_set = set,
                        None => self.diags.push(diag::info(
                            "import.unknown_node",
                            h.to_string(),
                            format!("{name} lists node {h}, which is not allocated; ignored as PoB does"),
                            format!("Tree/Spec/{name}"),
                        )),
                    }
                }
                continue;
            }
            match name {
                "Sockets" => {
                    for s in child.elements() {
                        let (node, item) = (s.attr("nodeId").and_then(|v| v.parse().ok()), s.attr("itemId").and_then(|v| v.parse().ok()));
                        match (s.name.as_str(), node, item) {
                            ("Socket", Some(node), Some(item)) if item > 0 => {
                                self.doc.passives.jewel_sockets.insert(node, item);
                            }
                            ("Socket", Some(_), Some(_)) => {}
                            _ => self.diags.push(diag::info(
                                "import.unknown_attribute",
                                s.name.as_str(),
                                "Sockets child without numeric nodeId/itemId ignored",
                                "Tree/Spec/Sockets",
                            )),
                        }
                    }
                }
                "Overrides" => {
                    for o in child.elements() {
                        match o.name.as_str() {
                            "AttributeOverride" => {
                                for (key, attr) in [("strNodes", Attribute::Str), ("dexNodes", Attribute::Dex), ("intNodes", Attribute::Int)] {
                                    for h in parse_id_list(o.attr(key).unwrap_or("")) {
                                        self.doc.passives.attribute_choices.insert(h, attr);
                                    }
                                }
                            }
                            "VariantOverride" => {
                                let node_id = o.attr("nodeId").or_else(|| o.attr("node")).and_then(|s| s.trim().parse::<u32>().ok());
                                // PoB2 writes `effectId`; the others are older spellings of ours.
                                let target = o
                                    .attr("effectId")
                                    .or_else(|| o.attr("variantId"))
                                    .or_else(|| o.attr("optionId"))
                                    .or_else(|| o.attr("variant"))
                                    .or_else(|| o.attr("name"))
                                    .or_else(|| o.attr("option"))
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        let t = o.text();
                                        let t = t.trim();
                                        (!t.is_empty()).then(|| t.to_owned())
                                    });
                                match (node_id, target) {
                                    (Some(id), Some(val)) => {
                                        self.doc.passives.node_overrides.insert(id, val);
                                    }
                                    _ => self.diags.push(diag::info(
                                        "import.unknown_attribute",
                                        "VariantOverride",
                                        "VariantOverride without valid nodeId and effectId/name ignored",
                                        "Tree/Spec/Overrides",
                                    )),
                                }
                            }
                            _ => {
                                self.diags.push(diag::info(
                                    "import.unknown_attribute",
                                    o.name.as_str(),
                                    "unexpected element in Overrides ignored (PoB ignores it too)",
                                    "Tree/Spec/Overrides",
                                ));
                            }
                        }
                    }
                }
                _ => self.pass("Tree/Spec", child),
            }
        }
    }

    fn items(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        self.doc.selection.active_item_set = a.take_u32("activeItemSet").unwrap_or(1);
        self.doc.selection.use_second_weapon_set = a.take_bool("useSecondWeaponSet", false);
        let rest = a.rest(&["showStatDifferences"], "Items", &mut self.diags);
        if !rest.is_empty() {
            self.doc.passthrough.section_attrs.insert("Items".into(), rest);
        }
        let mut item_n = 0;
        for child in el.elements() {
            match child.name.as_str() {
                "Item" => {
                    item_n += 1;
                    let path = format!("Items/Item[{item_n}]");
                    let mut ia = Attrs::of(child);
                    let id = match ia.take_u32("id").filter(|&id| id > 0 && !self.doc.items.contains_key(&id)) {
                        Some(id) => id,
                        None => {
                            let id = self.doc.items.keys().next_back().copied().unwrap_or(0) + 1;
                            self.diags.push(diag::warning(
                                "import.unknown_attribute",
                                path.as_str(),
                                format!("Item has a missing, invalid or duplicate id; assigned {id}"),
                                path.as_str(),
                            ));
                            id
                        }
                    };
                    let mut item = itemtext::parse(id, &child.text());
                    item.xml_extra = ia.rest(
                        &["variant", "variantAlt", "variantAlt2", "variantAlt3", "variantAlt4", "variantAlt5"],
                        &path,
                        &mut self.diags,
                    );
                    for sub in child.elements() {
                        self.pass(&format!("Items/Item@{id}"), sub);
                    }
                    self.doc.items.insert(id, item);
                }
                "ItemSet" => {
                    let idx = self.doc.item_sets.len() + 1;
                    let path = format!("Items/ItemSet[{idx}]");
                    let mut sa = Attrs::of(child);
                    let mut set = ItemSet {
                        id: sa.take_u32("id").unwrap_or(idx as u32),
                        title: sa.take("title"),
                        use_second_weapon_set: sa.take_bool("useSecondWeaponSet", false),
                        slots: Vec::new(),
                        rune_slots: Vec::new(),
                        xml_extra: BTreeMap::new(),
                    };
                    set.xml_extra = sa.rest(&[], &path, &mut self.diags);
                    for s in child.elements() {
                        match s.name.as_str() {
                            "Slot" => {
                                let mut sl = Attrs::of(s);
                                let name = sl.take("name").unwrap_or_default();
                                let item_id = sl.take_u32("itemId").unwrap_or(0);
                                let xml_extra = sl.rest(&["itemPbURL", "active", "note"], &format!("{path}/Slot"), &mut self.diags);
                                set.slots.push(ItemSlot { name, item_id, xml_extra });
                            }
                            "RuneSlot" => set.rune_slots.push(RuneSlot {
                                slot: s.attr("slotName").unwrap_or("").to_owned(),
                                rune: s.attr("runeName").unwrap_or("None").to_owned(),
                                res: Res::Unchecked,
                            }),
                            _ => self.pass(&path, s),
                        }
                    }
                    self.doc.item_sets.push(set);
                }
                _ => self.pass("Items", child),
            }
        }
    }

    fn skills(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        self.doc.selection.active_skill_set = a.take_u32("activeSkillSet").unwrap_or(1);
        let rest = a.rest(
            &["defaultGemLevel", "defaultGemQuality", "sortGemsByDPS", "showSupportGemTypes", "sortGemsByDPSField", "showLegacyGems"],
            "Skills",
            &mut self.diags,
        );
        if !rest.is_empty() {
            self.doc.passthrough.section_attrs.insert("Skills".into(), rest);
        }
        // Legacy saves put Skill elements directly under Skills: they form skill set 1.
        let legacy: Vec<&XmlElement> = el.elements().filter(|e| e.name == "Skill").collect();
        if !legacy.is_empty() {
            let mut set = SkillSet { id: 1, title: None, groups: Vec::new(), xml_extra: BTreeMap::new() };
            for (j, s) in legacy.iter().enumerate() {
                let g = self.group(s, 1, j + 1);
                set.groups.push(g);
            }
            self.doc.skill_sets.push(set);
        }
        for child in el.elements() {
            match child.name.as_str() {
                "Skill" => {}
                "SkillSet" => {
                    let idx = self.doc.skill_sets.len() + 1;
                    let path = format!("Skills/SkillSet[{idx}]");
                    let mut sa = Attrs::of(child);
                    let mut set = SkillSet {
                        id: sa.take_u32("id").unwrap_or(idx as u32),
                        title: sa.take("title"),
                        groups: Vec::new(),
                        xml_extra: BTreeMap::new(),
                    };
                    set.xml_extra = sa.rest(&[], &path, &mut self.diags);
                    let mut j = 0;
                    for s in child.elements() {
                        if s.name == "Skill" {
                            j += 1;
                            let g = self.group(s, idx, j);
                            set.groups.push(g);
                        } else {
                            self.pass(&path, s);
                        }
                    }
                    self.doc.skill_sets.push(set);
                }
                _ => self.pass("Skills", child),
            }
        }
    }

    fn group(&mut self, el: &XmlElement, set_idx: usize, idx: usize) -> SocketGroup {
        let path = format!("Skills/SkillSet[{set_idx}]/Skill[{idx}]");
        let mut a = Attrs::of(el);
        let mut g = SocketGroup {
            enabled: a.take_bool("enabled", true),
            include_in_full_dps: a.take_bool("includeInFullDPS", false),
            group_count: a.take_u32("groupCount"),
            label: a.take("label").unwrap_or_default(),
            slot: a.take("slot"),
            source: a.take("source"),
            origin: GroupOrigin::Gem,
            innate_slot: None,
            set1: a.take_bool("set1", true),
            set2: a.take_bool("set2", true),
            main_active_skill: a.take_u32("mainActiveSkill").unwrap_or(1),
            main_active_skill_calcs: a.take_u32("mainActiveSkillCalcs").unwrap_or(1),
            gems: Vec::new(),
            xml_extra: BTreeMap::new(),
        };
        if g.source.as_deref().is_some_and(|s| s.starts_with("Item")) {
            if let Some(slot) = &g.slot {
                g.origin = GroupOrigin::Item { slot: slot.clone() };
                g.innate_slot = Some(slot.clone());
            }
        }
        g.xml_extra = a.rest(&["removed", "removedSource", "removedSlot", "removedSkillId"], &path, &mut self.diags);
        let mut k = 0;
        for c in el.elements() {
            if c.name != "Gem" {
                self.pass(&path, c);
                continue;
            }
            k += 1;
            let gpath = format!("{path}/Gem[{k}]");
            let mut ga = Attrs::of(c);
            let mut gem = GemInstance {
                name_spec: ga.take("nameSpec").unwrap_or_default(),
                skill_id: ga.take("skillId"),
                gem_id: ga.take("gemId"),
                variant_id: ga.take("variantId"),
                resolved_gem: None,
                res: Res::Unchecked,
                support: false,
                level: ga.take_u32("level").unwrap_or(1),
                quality: ga.take_u32("quality").unwrap_or(0),
                enabled: ga.take_bool("enabled", true),
                enable_global1: ga.take_bool("enableGlobal1", true),
                enable_global2: ga.take_bool("enableGlobal2", true),
                count: ga.take_u32("count").unwrap_or(1),
                corrupted: ga.take_bool("corrupted", false),
                corrupt_level: ga.take("corruptLevel").and_then(|v| v.trim().parse().ok()),
                skill_minion: ga.take("skillMinion"),
                minion_res: Res::Unchecked,
                reservation: None,
                xml_extra: BTreeMap::new(),
            };
            gem.xml_extra = ga.rest(
                &[
                    "statSetIndex",
                    "statSetIndexCalcs",
                    "skillPart",
                    "skillPartCalcs",
                    "skillStageCount",
                    "skillStageCountCalcs",
                    "skillMineCount",
                    "skillMineCountCalcs",
                    "skillMinionCalcs",
                    "skillMinionItemSet",
                    "skillMinionItemSetCalcs",
                    "skillMinionSkill",
                    "skillMinionSkillCalcs",
                    "note",
                ],
                &gpath,
                &mut self.diags,
            );
            for sub in c.elements() {
                self.pass(&gpath, sub);
            }
            g.gems.push(gem);
        }
        g
    }

    fn config(&mut self, el: &XmlElement) {
        let mut a = Attrs::of(el);
        self.doc.selection.active_config_set = a.take_u32("activeConfigSet").unwrap_or(1);
        let rest = a.rest(&[], "Config", &mut self.diags);
        if !rest.is_empty() {
            self.doc.passthrough.section_attrs.insert("Config".into(), rest);
        }
        let legacy = el.elements().any(|e| matches!(e.name.as_str(), "Input" | "Placeholder" | "CustomModifierBlock"));
        if legacy {
            let set = self.config_set(el, 1, 1, true);
            self.doc.config.sets.push(set);
        }
        for child in el.elements() {
            match child.name.as_str() {
                "Input" | "Placeholder" | "CustomModifierBlock" => {}
                "ConfigSet" => {
                    let idx = self.doc.config.sets.len() + 1;
                    let mut sa = Attrs::of(child);
                    let id = sa.take_u32("id").unwrap_or(idx as u32);
                    let title = sa.take("title");
                    let path = format!("Config/ConfigSet[{idx}]");
                    let extra = sa.rest(&[], &path, &mut self.diags);
                    let mut set = self.config_set(child, id, idx, false);
                    set.title = title;
                    set.xml_extra = extra;
                    self.doc.config.sets.push(set);
                }
                _ => self.pass("Config", child),
            }
        }
    }

    fn config_set(&mut self, el: &XmlElement, id: u32, idx: usize, legacy: bool) -> ConfigSet {
        let path = format!("Config/ConfigSet[{idx}]");
        let mut set = ConfigSet {
            id,
            title: None,
            inputs: BTreeMap::new(),
            placeholders: BTreeMap::new(),
            custom_mods: Vec::new(),
            unresolved_vars: Vec::new(),
            xml_extra: BTreeMap::new(),
        };
        for c in el.elements() {
            match c.name.as_str() {
                "Input" | "Placeholder" => {
                    let Some(name) = c.attr("name") else {
                        self.diags.push(diag::info("import.unknown_attribute", c.name.as_str(), "config entry without name ignored", path.as_str()));
                        continue;
                    };
                    let value = if let Some(n) = c.attr("number") {
                        n.trim().parse::<f64>().ok().filter(|f| f.is_finite()).map(ConfigValue::Number).unwrap_or_else(|| ConfigValue::String(n.to_owned()))
                    } else if let Some(b) = c.attr("boolean") {
                        ConfigValue::Bool(b == "true")
                    } else {
                        ConfigValue::String(c.attr("string").unwrap_or("").to_owned())
                    };
                    let map = if c.name == "Input" { &mut set.inputs } else { &mut set.placeholders };
                    map.insert(name.to_owned(), value);
                }
                "CustomModifierBlock" => set.custom_mods.push(CustomModBlock {
                    title: c.attr("title").map(str::to_owned),
                    enabled: c.attr("enabled") != Some("false"),
                    text: c.text(),
                }),
                _ if legacy => {}
                _ => self.pass(&path, c),
            }
        }
        set
    }
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

struct W {
    out: String,
}

impl W {
    fn open(&mut self, depth: usize, name: &str, attrs: &[(&str, String)], extra: &XmlAttrs, empty: bool) {
        for _ in 0..depth {
            self.out.push('\t');
        }
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs.iter().map(|(k, v)| (*k, v.as_str())).chain(extra.iter().map(|(k, v)| (k.as_str(), v.as_str()))) {
            self.out.push(' ');
            self.out.push_str(k);
            self.out.push_str("=\"");
            escape_attr(v, &mut self.out);
            self.out.push('"');
        }
        self.out.push_str(if empty { "/>\n" } else { ">\n" });
    }
    fn close(&mut self, depth: usize, name: &str) {
        for _ in 0..depth {
            self.out.push('\t');
        }
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
    }
    fn text_elem(&mut self, depth: usize, name: &str, attrs: &[(&str, String)], text: &str) {
        for _ in 0..depth {
            self.out.push('\t');
        }
        let mut tmp = W { out: String::new() };
        tmp.open(0, name, attrs, &BTreeMap::new(), false);
        self.out.push_str(tmp.out.trim_end_matches('\n'));
        xmltree::escape_text(text, &mut self.out);
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
    }
    fn pass(&mut self, doc: &BuildDoc, parent: &str, depth: usize) {
        for e in doc.passthrough.children_of(parent) {
            write_element(e, depth, &mut self.out);
        }
    }
}

fn opt(k: &'static str, v: &Option<String>) -> Option<(&'static str, String)> {
    v.as_ref().map(|v| (k, v.clone()))
}
fn opt_n<T: ToString>(k: &'static str, v: Option<T>) -> Option<(&'static str, String)> {
    v.map(|v| (k, v.to_string()))
}
fn join_ids<'a>(ids: impl Iterator<Item = &'a u32>) -> String {
    ids.map(u32::to_string).collect::<Vec<_>>().join(",")
}

/// Write `doc` as PoB2 XML (section order Build, Calcs, Config, Import, Items, Notes, Party,
/// Skills, Tree, TreeView, then unknown sections).
pub fn export(doc: &BuildDoc) -> String {
    let mut w = W { out: String::with_capacity(64 * 1024) };
    w.out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    w.open(0, "PathOfBuilding2", &[], &doc.passthrough.root_attrs, false);
    let roots: Vec<&XmlElement> = doc.passthrough.children_of("").collect();
    let mut written = vec![false; roots.len()];
    for section in SECTION_ORDER {
        match section {
            "Build" => export_build(&mut w, doc),
            "Config" => export_config(&mut w, doc),
            "Items" => export_items(&mut w, doc),
            "Skills" => export_skills(&mut w, doc),
            "Tree" => export_tree(&mut w, doc),
            _ => {}
        }
        for (n, e) in roots.iter().enumerate() {
            if !written[n] && e.name == section {
                write_element(e, 1, &mut w.out);
                written[n] = true;
            }
        }
    }
    for (n, e) in roots.iter().enumerate() {
        if !written[n] {
            write_element(e, 1, &mut w.out);
        }
    }
    w.close(0, "PathOfBuilding2");
    w.out
}

fn section_extra<'a>(doc: &'a BuildDoc, name: &str) -> &'a XmlAttrs {
    static EMPTY: XmlAttrs = BTreeMap::new();
    doc.passthrough.section_attrs.get(name).unwrap_or(&EMPTY)
}

fn export_build(w: &mut W, doc: &BuildDoc) {
    let c = &doc.character;
    let mut attrs: Vec<(&str, String)> = vec![("level", c.level.to_string())];
    attrs.extend(opt("targetVersion", &c.target_version));
    if !c.class.is_empty() {
        attrs.push(("className", c.class.clone()));
    }
    attrs.push(("ascendClassName", c.ascendancy.clone().unwrap_or_else(|| "None".into())));
    attrs.push(("mainSocketGroup", doc.selection.main_socket_group.to_string()));
    attrs.push(("characterLevelAutoMode", c.level_auto.to_string()));
    w.open(1, "Build", &attrs, &c.xml_extra, false);
    for id in &doc.spectres {
        w.open(2, "Spectre", &[("id", id.clone())], &BTreeMap::new(), true);
    }
    for id in &doc.beasts {
        w.open(2, "BeastCompanion", &[("id", id.clone())], &BTreeMap::new(), true);
    }
    w.pass(doc, "Build", 2);
    w.close(1, "Build");
}

fn config_value_attr(v: &ConfigValue) -> (&'static str, String) {
    match v {
        ConfigValue::Bool(b) => ("boolean", b.to_string()),
        ConfigValue::Number(n) => ("number", n.to_string()),
        ConfigValue::String(s) => ("string", s.clone()),
    }
}

fn export_config(w: &mut W, doc: &BuildDoc) {
    w.open(1, "Config", &[("activeConfigSet", doc.selection.active_config_set.to_string())], section_extra(doc, "Config"), false);
    for (n, set) in doc.config.sets.iter().enumerate() {
        let mut attrs = vec![("id", set.id.to_string())];
        attrs.extend(opt("title", &set.title));
        w.open(2, "ConfigSet", &attrs, &set.xml_extra, false);
        for (k, v) in &set.inputs {
            w.open(3, "Input", &[("name", k.clone()), config_value_attr(v)], &BTreeMap::new(), true);
        }
        for (k, v) in &set.placeholders {
            w.open(3, "Placeholder", &[("name", k.clone()), config_value_attr(v)], &BTreeMap::new(), true);
        }
        for b in &set.custom_mods {
            let mut attrs = Vec::new();
            attrs.extend(opt("title", &b.title));
            attrs.push(("enabled", b.enabled.to_string()));
            if b.text.trim().is_empty() {
                w.open(3, "CustomModifierBlock", &attrs, &BTreeMap::new(), true);
            } else {
                w.text_elem(3, "CustomModifierBlock", &attrs, &b.text);
            }
        }
        w.pass(doc, &format!("Config/ConfigSet[{}]", n + 1), 3);
        w.close(2, "ConfigSet");
    }
    w.pass(doc, "Config", 2);
    w.close(1, "Config");
}

fn export_items(w: &mut W, doc: &BuildDoc) {
    let attrs = vec![
        ("activeItemSet", doc.selection.active_item_set.to_string()),
        ("useSecondWeaponSet", doc.selection.use_second_weapon_set.to_string()),
    ];
    w.open(1, "Items", &attrs, section_extra(doc, "Items"), false);
    for (id, item) in &doc.items {
        let raw = itemtext::build(item);
        let path = format!("Items/Item@{id}");
        let subs: Vec<&XmlElement> = doc.passthrough.children_of(&path).collect();
        let mut tmp = W { out: String::new() };
        tmp.open(0, "Item", &[("id", id.to_string())], &item.xml_extra, false);
        w.out.push_str("\t\t");
        w.out.push_str(tmp.out.trim_end_matches('\n'));
        xmltree::escape_text(&raw, &mut w.out);
        for e in subs {
            let mut s = String::new();
            write_element(e, 0, &mut s);
            w.out.push_str(s.trim_end_matches('\n'));
        }
        w.out.push_str("</Item>\n");
    }
    for (n, set) in doc.item_sets.iter().enumerate() {
        let mut attrs = vec![("id", set.id.to_string())];
        attrs.extend(opt("title", &set.title));
        attrs.push(("useSecondWeaponSet", set.use_second_weapon_set.to_string()));
        w.open(2, "ItemSet", &attrs, &set.xml_extra, false);
        for s in &set.slots {
            w.open(3, "Slot", &[("name", s.name.clone()), ("itemId", s.item_id.to_string())], &s.xml_extra, true);
        }
        for r in &set.rune_slots {
            w.open(3, "RuneSlot", &[("slotName", r.slot.clone()), ("runeName", r.rune.clone())], &BTreeMap::new(), true);
        }
        w.pass(doc, &format!("Items/ItemSet[{}]", n + 1), 3);
        w.close(2, "ItemSet");
    }
    w.pass(doc, "Items", 2);
    w.close(1, "Items");
}

/// PoB2 `Skill@source` of a group. An innate (item-granted) group whose stored `Item:<id>:<name>`
/// string no longer names the item equipped in its [`SocketGroup::innate_slot`] (after a
/// `replace_item` swap, or a GGG import that never had one) is re-pointed at the current item, so
/// PoB2 keeps the group and its supports on load. Consistent strings round-trip unchanged.
fn innate_source(doc: &BuildDoc, g: &SocketGroup) -> Option<String> {
    let Some(slot) = g.innate() else { return g.source.clone() };
    let equipped = doc.active_item_set().and_then(|set| set.slots.iter().find(|s| s.name == slot)).and_then(|s| doc.items.get(&s.item_id).map(|it| (s.item_id, it)));
    let Some((id, item)) = equipped else { return g.source.clone() };
    let stored_id = g.source.as_deref().and_then(|s| s.strip_prefix("Item:")).and_then(|r| r.split(':').next()).and_then(|n| n.trim().parse::<u32>().ok());
    if stored_id == Some(id) {
        return g.source.clone();
    }
    Some(format!("Item:{id}:{}", item.display_name()))
}

fn export_skills(w: &mut W, doc: &BuildDoc) {
    w.open(1, "Skills", &[("activeSkillSet", doc.selection.active_skill_set.to_string())], section_extra(doc, "Skills"), false);
    for (si, set) in doc.skill_sets.iter().enumerate() {
        let mut attrs = vec![("id", set.id.to_string())];
        attrs.extend(opt("title", &set.title));
        w.open(2, "SkillSet", &attrs, &set.xml_extra, false);
        for (gi, g) in set.groups.iter().enumerate() {
            let path = format!("Skills/SkillSet[{}]/Skill[{}]", si + 1, gi + 1);
            let mut attrs: Vec<(&str, String)> = vec![
                ("enabled", g.enabled.to_string()),
                ("includeInFullDPS", g.include_in_full_dps.to_string()),
            ];
            attrs.extend(opt_n("groupCount", g.group_count));
            attrs.push(("label", g.label.clone()));
            attrs.extend(opt("slot", &g.slot));
            attrs.extend(opt("source", &innate_source(doc, g)));
            attrs.push(("set1", g.set1.to_string()));
            attrs.push(("set2", g.set2.to_string()));
            attrs.push(("mainActiveSkill", g.main_active_skill.to_string()));
            attrs.push(("mainActiveSkillCalcs", g.main_active_skill_calcs.to_string()));
            w.open(3, "Skill", &attrs, &g.xml_extra, false);
            for (ki, gem) in g.gems.iter().enumerate() {
                let gpath = format!("{path}/Gem[{}]", ki + 1);
                let mut ga: Vec<(&str, String)> = vec![("nameSpec", gem.name_spec.clone())];
                ga.extend(opt("skillId", &gem.skill_id));
                ga.extend(opt("gemId", &gem.gem_id));
                ga.extend(opt("variantId", &gem.variant_id));
                ga.push(("level", gem.level.to_string()));
                ga.push(("quality", gem.quality.to_string()));
                ga.push(("enabled", gem.enabled.to_string()));
                ga.push(("enableGlobal1", gem.enable_global1.to_string()));
                ga.push(("enableGlobal2", gem.enable_global2.to_string()));
                ga.push(("count", gem.count.to_string()));
                ga.extend(opt("skillMinion", &gem.skill_minion));
                ga.push(("corrupted", gem.corrupted.to_string()));
                ga.extend(opt_n("corruptLevel", gem.corrupt_level));
                let subs = doc.passthrough.children_of(&gpath).count();
                w.open(4, "Gem", &ga, &gem.xml_extra, subs == 0);
                if subs > 0 {
                    w.pass(doc, &gpath, 5);
                    w.close(4, "Gem");
                }
            }
            w.pass(doc, &path, 4);
            w.close(3, "Skill");
        }
        w.pass(doc, &format!("Skills/SkillSet[{}]", si + 1), 3);
        w.close(2, "SkillSet");
    }
    w.pass(doc, "Skills", 2);
    w.close(1, "Skills");
}

fn export_tree(w: &mut W, doc: &BuildDoc) {
    w.open(1, "Tree", &[("activeSpec", doc.selection.active_spec.to_string())], section_extra(doc, "Tree"), false);
    let others: Vec<&XmlElement> = doc.passthrough.children_of("Tree").collect();
    let active_pos = doc.selection.active_spec.saturating_sub(1) as usize;
    let mut spec_seen = 0;
    let mut active_written = false;
    for e in &others {
        if e.name == "Spec" {
            if spec_seen == active_pos && !active_written {
                export_spec(w, doc);
                active_written = true;
            }
            spec_seen += 1;
        }
        write_element(e, 2, &mut w.out);
    }
    if !active_written {
        export_spec(w, doc);
    }
    w.close(1, "Tree");
}

fn export_spec(w: &mut W, doc: &BuildDoc) {
    let p = &doc.passives;
    let mut attrs: Vec<(&str, String)> = Vec::new();
    attrs.extend(opt("title", &p.title));
    attrs.push(("treeVersion", doc.tree_version.clone()));
    attrs.extend(opt_n("classId", p.class_id));
    attrs.extend(opt_n("ascendClassId", p.ascend_class_id));
    attrs.extend(opt_n("classInternalId", p.class_id));
    attrs.extend(opt("ascendancyInternalId", &p.ascendancy_internal_id));
    attrs.extend(opt_n("secondaryAscendClassId", p.secondary_ascend_class_id));
    attrs.push(("nodes", join_ids(p.nodes.keys())));
    let mastery: Vec<String> = p.mastery_effects.iter().map(|(n, e)| format!("{{{n},{e}}}")).collect();
    attrs.push(("masteryEffects", mastery.join(",")));
    w.open(2, "Spec", &attrs, &p.xml_extra, false);
    w.pass(doc, "Tree/Spec", 3);
    for set in 1..=2u8 {
        let ids: Vec<&u32> = p.nodes.iter().filter(|(_, n)| n.weapon_set == set).map(|(h, _)| h).collect();
        if !ids.is_empty() {
            w.open(3, &format!("WeaponSet{set}"), &[("nodes", join_ids(ids.into_iter()))], &BTreeMap::new(), true);
        }
    }
    if p.jewel_sockets.is_empty() {
        w.open(3, "Sockets", &[], &BTreeMap::new(), true);
    } else {
        w.open(3, "Sockets", &[], &BTreeMap::new(), false);
        for (node, item) in &p.jewel_sockets {
            w.open(4, "Socket", &[("nodeId", node.to_string()), ("itemId", item.to_string())], &BTreeMap::new(), true);
        }
        w.close(3, "Sockets");
    }
    let list = |a: Attribute| join_ids(p.attribute_choices.iter().filter(|(_, &x)| x == a).map(|(h, _)| h));
    w.open(3, "Overrides", &[], &BTreeMap::new(), false);
    w.open(
        4,
        "AttributeOverride",
        &[("strNodes", list(Attribute::Str)), ("dexNodes", list(Attribute::Dex)), ("intNodes", list(Attribute::Int))],
        &BTreeMap::new(),
        true,
    );
    for (node_id, val) in &p.node_overrides {
        let attr_key = if val.parse::<u32>().is_ok() { "effectId" } else { "name" };
        w.open(
            4,
            "VariantOverride",
            &[("nodeId", node_id.to_string()), (attr_key, val.clone())],
            &BTreeMap::new(),
            true,
        );
    }
    w.close(3, "Overrides");
    w.close(2, "Spec");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_override_parses_and_roundtrips() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
  <Build level="80" className="Duelist" ascendClassName="Knight" mainSocketGroup="1"/>
  <Tree activeSpec="1">
    <Spec treeVersion="1_0" classId="3" ascendClassId="2" nodes="12345,67890">
      <Overrides>
        <AttributeOverride strNodes="111" dexNodes="222" intNodes=""/>
        <VariantOverride nodeId="12345" variantId="99901"/>
        <VariantOverride nodeId="67890" name="Campaign Reward B"/>
      </Overrides>
    </Spec>
  </Tree>
</PathOfBuilding2>"#;
        let doc = import(xml, SourceFormat::Xml).expect("xml imports cleanly");
        assert_eq!(doc.passives.node_overrides.get(&12345).map(String::as_str), Some("99901"));
        assert_eq!(doc.passives.node_overrides.get(&67890).map(String::as_str), Some("Campaign Reward B"));
        let exported = export(&doc);
        assert!(exported.contains(r#"<VariantOverride nodeId="12345" effectId="99901"/>"#), "{exported}");
        assert!(exported.contains(r#"<VariantOverride nodeId="67890" name="Campaign Reward B"/>"#), "{exported}");
        let doc2 = import(&exported, SourceFormat::Xml).expect("round-trip re-import");
        assert_eq!(doc2.passives.node_overrides, doc.passives.node_overrides);
    }
}
