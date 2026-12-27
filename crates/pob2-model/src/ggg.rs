//! GGG Character API JSON importer (CAP-02 §6.1), mirroring the v0 fork's `Classes/ImportTab.lua`
//! (`ImportItemsAndSkills`, `ImportItem`, `ImportSocketedItems`, `ImportPassiveTreeAndJewels`,
//! `GuessMainSocketGroup`). Where the Lua silently skips input, this importer keeps it with an
//! unresolved marker and a diagnostic (C3).

use crate::doc::*;
use crate::error::{diag, ImportError};
use crate::ImportOptions;
use pob2_data::{strip_markup, Diagnostic, Pack};
use serde_json::Value;
use std::collections::BTreeMap;

/// `ImportTab.lua` `slotMap`.
pub fn map_inventory_slot(inventory_id: &str) -> Option<&'static str> {
    Some(match inventory_id {
        "Weapon" => "Weapon 1",
        "Offhand" => "Weapon 2",
        "Weapon2" => "Weapon 1 Swap",
        "Offhand2" => "Weapon 2 Swap",
        "Helm" => "Helmet",
        "BodyArmour" => "Body Armour",
        "Gloves" => "Gloves",
        "Boots" => "Boots",
        "Amulet" => "Amulet",
        "Ring" => "Ring 1",
        "Ring2" => "Ring 2",
        "Ring3" => "Ring 3",
        "Belt" => "Belt",
        "IncursionArmLeft" => "Arm 2",
        "IncursionArmRight" => "Arm 1",
        "IncursionLegLeft" => "Leg 2",
        "IncursionLegRight" => "Leg 1",
        _ => return None,
    })
}

/// `ItemsTab.lua` `characterRuneSlotList` order (GGG `Chakra` x ⇒ index).
pub const CHARACTER_RUNE_SLOTS: [&str; 5] =
    ["Helmet Rune #1", "Body Armour Rune #1", "Body Armour Rune #2", "Gloves Rune #1", "Boots Rune #1"];

/// Socketed item bases that are jewels (go to `<slot> Jewel Socket N`).
const JEWEL_BASES: [&str; 4] = ["Diamond", "Emerald", "Ruby", "Sapphire"];

/// `data.weaponTypeInfo` entries with `oneHand = true` (Energy Blade naming rule).
const ONE_HAND_TYPES: [&str; 11] = [
    "None",
    "Claw",
    "Dagger",
    "Spear",
    "Flail",
    "Wand",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Thrusting One Hand Sword",
    "Sceptre",
];

/// PoB `sanitiseText`: drop `<...>` markup and fold typographic dashes/bullets.
pub fn sanitise(text: &str) -> String {
    if text.is_ascii() && !text.contains('<') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '\u{2010}'..='\u{2015}' | '\u{2212}' => out.push('-'),
            '\u{2022}' => {
                if chars.peek() == Some(&' ') {
                    chars.next();
                }
            }
            'ä' => out.push('a'),
            'ö' | 'ó' => out.push('o'),
            'í' => out.push('i'),
            c => out.push(c),
        }
    }
    out
}

/// `Allocates <Notable>` lines (anoints, Megalomaniac) → node references (resolved later).
pub fn anoints_of(mods: &[ModLine]) -> Vec<NodeRef> {
    mods.iter()
        .filter(|m| matches!(m.section, ModSection::Enchant | ModSection::Implicit | ModSection::Explicit))
        .filter_map(|m| m.text.strip_prefix("Allocates "))
        .map(|name| NodeRef { name: name.trim().to_owned(), hash: None, res: Res::Unchecked })
        .collect()
}

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}
fn b(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}
fn i(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
}
fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
fn first_digits(s: &str) -> Option<u32> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}
fn first_number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse().ok()
}
/// First value string of a GGG property (`values[0][0]`).
fn prop_value(p: &Value) -> Option<&str> {
    p.get("values")?.as_array()?.first()?.as_array()?.first()?.as_str()
}
/// Mod line text: either a string or `{description, flags}`.
fn mod_text(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| s(v, "description"))
}

/// `(count, "Level from Gem")` style matcher: number before `suffix` (`"20 Levels from Gem (Max)"`).
fn number_before(text: &str, suffix_singular: &str, suffix_plural: &str) -> Option<i32> {
    let idx = text.find(suffix_plural).or_else(|| text.find(suffix_singular))?;
    let head = text[..idx].trim_end();
    let num: String = head.chars().rev().take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '+').collect();
    let num: String = num.chars().rev().collect();
    num.trim_start_matches('+').parse().ok()
}

struct Ctx<'p> {
    pack: &'p Pack,
    opts: &'p ImportOptions,
    tree_version: String,
    doc: BuildDoc,
    next_item_id: u32,
    /// (slot, item id) in import order.
    slots: Vec<ItemSlot>,
    rune_slots: Vec<RuneSlot>,
    diags: Vec<Diagnostic>,
}

/// Map a GGG character `metadata.version` string (e.g. `"1.0.1"`) to its pack
/// tree version label (`"1_0"`; an 0.x character gives `"0_5"`, which import refuses).
fn tree_version_from_game_version(version: &str) -> Option<String> {
    let mut parts = version.trim().split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor_raw = parts.next()?;
    let minor_digits: String = minor_raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    let minor: u32 = minor_digits.parse().ok()?;
    Some(format!("{major}_{minor}"))
}

/// Import GGG character JSON (`{"character": {...}}` or the bare character object).
pub fn import(text: &str, pack: &Pack, opts: &ImportOptions) -> Result<BuildDoc, ImportError> {
    let root: Value = serde_json::from_str(text).map_err(|e| {
        ImportError::new("import.json_malformed", "json", format!("invalid JSON: {e}")).at(format!("line {} column {}", e.line(), e.column()))
    })?;
    let ch = match root.get("character") {
        Some(c) if c.is_object() => c,
        _ => &root,
    };
    if !ch.is_object() || ch.get("class").is_none() || (ch.get("passives").is_none() && ch.get("equipment").is_none()) {
        return Err(ImportError::new(
            "import.unknown_format",
            "json",
            "JSON is not a GGG character (expected an object with class, passives and equipment)",
        ));
    }
    match s(ch, "realm") {
        Some("poe2") => {}
        Some(other) => {
            return Err(ImportError::new("import.wrong_realm", "character", format!("character realm is {other:?}, expected \"poe2\""))
                .at("character.realm"))
        }
        None => {
            return Err(ImportError::new("import.wrong_realm", "character", "character has no realm; expected \"poe2\"").at("character.realm"))
        }
    }
    let game_version = ch.get("metadata").and_then(|m| s(m, "version")).map(str::to_owned);
    let tree_version = game_version
        .as_deref()
        .and_then(tree_version_from_game_version)
        .filter(|v| pack.tree(v).is_some())
        .unwrap_or_else(|| pack.header().latest_tree_version.clone());
    let mut doc = BuildDoc::empty(SourceFormat::GggJson, tree_version.clone());
    doc.game_version = game_version;
    let mut ctx = Ctx { pack, opts, tree_version, doc, next_item_id: 1, slots: Vec::new(), rune_slots: Vec::new(), diags: Vec::new() };
    ctx.character(ch);
    for (n, item) in arr(ch, "equipment").iter().enumerate() {
        ctx.item(item, None, format!("equipment[{n}]"));
    }
    for (n, item) in arr(ch, "jewels").iter().enumerate() {
        ctx.item(item, None, format!("jewels[{n}]"));
    }
    if let Some(p) = ch.get("passives") {
        ctx.passives(p);
    }
    ctx.skills(arr(ch, "skills"));

    let Ctx { mut doc, slots, rune_slots, diags, .. } = ctx;
    doc.item_sets.push(ItemSet {
        id: 1,
        title: None,
        use_second_weapon_set: false,
        slots,
        rune_slots,
        xml_extra: BTreeMap::new(),
    });
    let faces = crate::quest::broken_boss_faces(&doc.config.quest_stats);
    doc.config.sets.push(ConfigSet {
        id: 1,
        title: None,
        inputs: BTreeMap::new(),
        placeholders: faces.map(|n| ("configBossFaceBroken".to_string(), crate::doc::ConfigValue::Number(n))).into_iter().collect(),
        custom_mods: Vec::new(),
        unresolved_vars: Vec::new(),
        xml_extra: BTreeMap::new(),
    });
    doc.diagnostics = diags;
    crate::resolve::resolve(&mut doc, pack);
    Ok(doc)
}

impl Ctx<'_> {
    fn character(&mut self, ch: &Value) {
        let c = &mut self.doc.character;
        c.name = s(ch, "name").map(str::to_owned);
        c.league = s(ch, "league").map(str::to_owned);
        c.realm = s(ch, "realm").map(str::to_owned);
        c.level = i(ch, "level").map(|l| l.clamp(1, 100) as u32).unwrap_or(1);
        c.level_auto = false;
        c.target_version = Some("0_1".into());
        let class_str = s(ch, "class").unwrap_or("").to_owned();
        c.ggg_class = Some(class_str.clone());
        let version = self.tree_version.clone();
        let p = &mut self.doc.passives;
        if let Some((class, asc)) = self.pack.ascendancy(&version, &class_str) {
            c.class = self.pack.str(class.name).to_owned();
            c.class_res = Res::Resolved;
            c.ascendancy = Some(self.pack.str(asc.name).to_owned());
            c.ascendancy_res = Res::Resolved;
            p.class_id = Some(class.integer_id);
            p.ascend_class_id = Some(asc.index);
            p.ascendancy_internal_id = self.pack.opt_str(asc.internal_id).map(str::to_owned);
            return;
        }
        let base = class_str.trim_end_matches(|ch: char| ch.is_ascii_digit());
        match self.pack.class(&version, base) {
            Some(class) => {
                c.class = base.to_owned();
                c.class_res = Res::Resolved;
                p.class_id = Some(class.integer_id);
                p.ascend_class_id = Some(0);
                c.ascendancy_res = Res::Resolved;
                if base.len() != class_str.len() {
                    c.ascendancy_res = Res::Unresolved;
                    self.diags.push(diag::warning(
                        "import.unknown_ascendancy",
                        class_str.as_str(),
                        format!("unknown ascendancy {class_str:?}; imported as {base} without ascendancy"),
                        "character.class",
                    ));
                }
            }
            None => {
                c.class = base.to_owned();
                c.class_res = Res::Unresolved;
                c.ascendancy_res = Res::Unresolved;
                self.diags.push(diag::error(
                    "import.unknown_class",
                    class_str.as_str(),
                    format!("class {class_str:?} is not in tree {version}"),
                    "character.class",
                ));
            }
        }
    }

    fn alloc_item_id(&mut self) -> u32 {
        let id = self.next_item_id;
        self.next_item_id += 1;
        id
    }

    /// `ImportTab.lua` `ImportItem`. `slot` is given for socketed jewels.
    fn item(&mut self, data: &Value, slot: Option<String>, loc: String) {
        let inv = s(data, "inventoryId").unwrap_or("");
        let x = i(data, "x").unwrap_or(0);
        let mut jewel_node: Option<u32> = None;
        let slot = match slot {
            Some(s) => Some(s),
            None => match inv {
                "Chakra" => {
                    let base = s(data, "baseType").unwrap_or("").to_owned();
                    match usize::try_from(x).ok().and_then(|x| CHARACTER_RUNE_SLOTS.get(x)) {
                        Some(slot) => {
                            self.rune_slots.push(RuneSlot { slot: (*slot).to_owned(), rune: base, res: Res::Unchecked });
                        }
                        None => self.diags.push(diag::warning(
                            "import.unknown_slot",
                            format!("Chakra x={x}"),
                            format!("character rune slot index {x} is unknown; rune {base:?} not slotted"),
                            loc.as_str(),
                        )),
                    }
                    return;
                }
                "PassiveJewels" => {
                    let node = self
                        .pack
                        .tree(&self.tree_version)
                        .and_then(|t| usize::try_from(x).ok().and_then(|x| t.jewel_slots.get(x)).copied());
                    match node {
                        Some(n) => {
                            jewel_node = Some(n);
                            Some(format!("Jewel {n}"))
                        }
                        None => {
                            self.diags.push(diag::warning(
                                "import.unknown_jewel_socket",
                                format!("PassiveJewels x={x}"),
                                format!("jewel slot index {x} is not in tree {}; jewel kept unassigned", self.tree_version),
                                loc.as_str(),
                            ));
                            None
                        }
                    }
                }
                "Flask" => Some(if x > 1 { format!("Charm {}", x - 1) } else { format!("Flask {}", x + 1) }),
                "Weapon2" | "Offhand2" if self.opts.ignore_weapon_swap => {
                    self.diags.push(diag::info(
                        "import.unknown_slot",
                        inv,
                        "weapon-swap item ignored (ignore_weapon_swap)",
                        loc.as_str(),
                    ));
                    return;
                }
                other => match map_inventory_slot(other) {
                    Some(s) => Some(s.to_owned()),
                    None => {
                        self.diags.push(diag::info(
                            "import.unknown_slot",
                            other,
                            format!("inventory {other:?} is not a build slot; item kept unassigned"),
                            loc.as_str(),
                        ));
                        None
                    }
                },
            },
        };

        let mut item = self.build_item(data, slot.as_deref(), &loc);
        let id = self.alloc_item_id();
        item.id = id;
        if let Some(n) = jewel_node {
            self.doc.passives.jewel_sockets.insert(n, id);
        } else if let Some(slot) = slot {
            self.slots.push(ItemSlot { name: slot, item_id: id, xml_extra: BTreeMap::new() });
        }
        self.doc.items.insert(id, item);
    }

    fn build_item(&mut self, data: &Value, slot: Option<&str>, loc: &str) -> Item {
        let frame = i(data, "frameType").unwrap_or(-1);
        let mut rarity = match Rarity::from_frame_type(frame) {
            Some(r) => r,
            None => {
                self.diags.push(diag::warning(
                    "import.unknown_rarity",
                    format!("frameType {frame}"),
                    format!("frameType {frame} has no PoB rarity; imported as NORMAL"),
                    format!("{loc}.frameType"),
                ));
                Rarity::Normal
            }
        };
        let name = sanitise(s(data, "name").unwrap_or(""));
        let type_line = sanitise(s(data, "typeLine").unwrap_or(""));
        let mut title = None;
        let mut prefix = None;
        let mut suffix = None;
        let mut clear_mods = false;
        let mut base_name;
        if !name.is_empty() {
            title = Some(name);
            base_name = type_line.replace("Synthesised ", "");
            if base_name == "Two-Toned Boots" {
                base_name = "Two-Toned Boots (Armour/Energy Shield)".into();
            }
        } else {
            let mut full = type_line.clone();
            if full.contains("Energy Blade") {
                let one_hand = arr(data, "properties")
                    .iter()
                    .filter_map(|p| s(p, "name"))
                    .any(|n| ONE_HAND_TYPES.contains(&strip_markup(n).as_ref()));
                full = if one_hand { "Energy Blade One Handed".into() } else { "Energy Blade Two Handed".into() };
                rarity = Rarity::Normal;
                clear_mods = true;
            }
            match crate::resolve::longest_base_in(self.pack, &full) {
                Some((bn, pos)) => {
                    let p = &full[..pos];
                    let sfx = &full[pos + bn.len()..];
                    prefix = (!p.is_empty()).then(|| p.to_owned());
                    suffix = (!sfx.is_empty()).then(|| sfx.to_owned());
                    base_name = bn.to_owned();
                }
                None => match full.find("Two-Toned Boots") {
                    Some(pos) => {
                        let p = &full[..pos];
                        let sfx = &full[pos + "Two-Toned Boots".len()..];
                        prefix = (!p.is_empty()).then(|| p.to_owned());
                        suffix = (!sfx.is_empty()).then(|| sfx.to_owned());
                        base_name = "Two-Toned Boots (Armour/Energy Shield)".into();
                    }
                    None => base_name = full,
                },
            }
        }
        let base_quality = self.pack.base(&base_name).and_then(|b| b.quality).is_some();
        let mut item = Item {
            id: 0,
            unique_id: s(data, "id").map(str::to_owned),
            rarity,
            title,
            base_name,
            name_prefix: prefix,
            name_suffix: suffix,
            base_res: Res::Unchecked,
            unique_res: Res::Unchecked,
            item_level: i(data, "ilvl").filter(|&l| l > 0).map(|l| l as u32),
            quality: base_quality.then_some(0),
            catalyst: None,
            catalyst_quality: None,
            rune_sockets: 0,
            jewel_sockets: 0,
            runes: Vec::new(),
            mods: Vec::new(),
            flags: ItemFlags {
                corrupted: b(data, "corrupted"),
                double_corrupted: b(data, "doubleCorrupted"),
                sanctified: b(data, "sanctified"),
                fractured: b(data, "fractured"),
                desecrated: b(data, "desecrated"),
                mirrored: b(data, "duplicated") || b(data, "mirrored"),
                mutated: b(data, "mutated"),
            },
            level_req: None,
            class_restriction: None,
            charm_limit: None,
            radius: None,
            limit: None,
            anoints: Vec::new(),
            socketed_gems: Vec::new(),
            properties: Vec::new(),
            flavour: Vec::new(),
            raw: None,
            xml_extra: BTreeMap::new(),
        };

        for p in arr(data, "properties") {
            let pname = strip_markup(s(p, "name").unwrap_or("")).into_owned();
            let first = prop_value(p);
            match pname.as_str() {
                "Quality" => item.quality = first.and_then(first_digits),
                "Radius" => item.radius = first.map(str::to_owned),
                "Limited to" => item.limit = first.and_then(first_digits),
                "Evasion Rating" if item.base_name == "Two-Toned Boots (Armour/Energy Shield)" => {
                    item.base_name = "Two-Toned Boots (Armour/Evasion)".into();
                }
                "Energy Shield" if item.base_name == "Two-Toned Boots (Armour/Evasion)" => {
                    item.base_name = "Two-Toned Boots (Evasion/Energy Shield)".into();
                }
                _ => {}
            }
            let values = p
                .get("values")
                .and_then(Value::as_array)
                .map(|vs| vs.iter().filter_map(|v| v.get(0).and_then(Value::as_str)).map(|v| strip_markup(v).into_owned()).collect())
                .unwrap_or_default();
            item.properties.push(Property { name: pname, values });
        }

        for sock in arr(data, "sockets") {
            if s(sock, "type") == Some("jewel") {
                item.jewel_sockets += 1;
            } else {
                item.rune_sockets += 1;
            }
        }

        let socketed = arr(data, "socketedItems");
        for (n, si) in socketed.iter().enumerate() {
            let base = s(si, "baseType").unwrap_or("");
            let is_gem = i(si, "frameType") == Some(4) || si.get("support").is_some() || si.get("gemSockets").is_some();
            if JEWEL_BASES.contains(&base) {
                let socket = i(si, "socket").unwrap_or(0);
                let mut idx = socket + 1;
                let sockets = arr(data, "sockets");
                for k in 0..=socket.max(0) as usize {
                    if sockets.get(k).is_some_and(|sk| s(sk, "type") != Some("jewel")) {
                        idx -= 1;
                    }
                }
                let parent = slot.unwrap_or("Unassigned");
                self.item(si, Some(format!("{parent} Jewel Socket {idx}")), format!("{loc}.socketedItems[{n}]"));
            } else if is_gem {
                item.socketed_gems.push(sanitise(s(si, "typeLine").unwrap_or(base)));
            } else {
                item.runes.push(RuneRef { name: base.to_owned(), res: Res::Unchecked });
            }
        }

        if socketed.is_empty() {
            for req in arr(data, "requirements") {
                let v = prop_value(req);
                match s(req, "name") {
                    Some("Level") => item.level_req = v.and_then(first_digits),
                    Some("Class:") => item.class_restriction = v.map(str::to_owned),
                    Some("Charm Slots:") => item.charm_limit = v.and_then(first_digits),
                    _ => {}
                }
            }
        }

        if !clear_mods {
            let mut push_lines = |section: ModSection, list: &[Value], use_flags: bool| {
                for m in list {
                    let Some(text) = mod_text(m) else { continue };
                    let flags = m.get("flags");
                    let flag = |k: &str| flags.and_then(|f| f.get(k)).and_then(Value::as_bool).unwrap_or(false);
                    let sec = if use_flags && flag("fractured") {
                        ModSection::Fractured
                    } else if use_flags && flag("crafted") {
                        ModSection::Crafted
                    } else if use_flags && flag("desecrated") {
                        ModSection::Desecrated
                    } else {
                        section
                    };
                    for line in text.split('\n') {
                        let line = line.trim_end_matches('\r');
                        if line.is_empty() {
                            continue;
                        }
                        let mut ml = ModLine::new(sec, strip_markup(line).into_owned());
                        ml.mutated = use_flags && flag("mutated");
                        item.mods.push(ml);
                    }
                }
            };
            push_lines(ModSection::Rune, arr(data, "runeMods"), false);
            push_lines(ModSection::Enchant, arr(data, "enchantMods"), false);
            push_lines(ModSection::Implicit, arr(data, "implicitMods"), false);
            push_lines(ModSection::Explicit, arr(data, "explicitMods"), true);
            push_lines(ModSection::Fractured, arr(data, "fracturedMods"), false);
            push_lines(ModSection::Crafted, arr(data, "craftedMods"), false);
            push_lines(ModSection::Desecrated, arr(data, "desecratedMods"), false);
            push_lines(ModSection::Corrupted, arr(data, "corruptedMods"), false);
            push_lines(ModSection::Utility, arr(data, "utilityMods"), false);
        } else {
            push_lines_rune_only(&mut item, data);
        }

        for g in arr(data, "grantedSkills") {
            let level = prop_value(g).unwrap_or("unknown");
            let line = format!("{}: {}", strip_markup(s(g, "name").unwrap_or("")), strip_markup(level));
            item.mods.push(ModLine::new(ModSection::Implicit, line));
        }

        for f in arr(data, "flavourText") {
            let Some(text) = f.as_str() else { continue };
            for line in text.split('\n') {
                let line = line.trim_end_matches('\r');
                item.flavour.push(line.to_owned());
                // PoB keeps flavour lines that are real mods: only `<tag>{text}` lines qualify
                // ("This item can be anointed by Cassia").
                if let (Some(a), Some(z)) = (line.find('{'), line.find('}')) {
                    if z > a + 1 {
                        item.mods.push(ModLine::new(ModSection::Explicit, line[a + 1..z].to_owned()));
                    }
                }
            }
        }
        item.anoints = anoints_of(&item.mods);
        item
    }

    fn passives(&mut self, p: &Value) {
        let ps = &mut self.doc.passives;
        for h in arr(p, "hashes") {
            if let Some(h) = h.as_u64().and_then(|h| u32::try_from(h).ok()) {
                ps.nodes.insert(h, AllocNode { weapon_set: 0, res: Res::Unchecked });
            }
        }
        if let Some(spec) = p.get("specialisations").and_then(Value::as_object) {
            for (set, ids) in spec {
                let ws: WeaponSet = set.strip_prefix("set").and_then(|n| n.get(..1)).and_then(|n| n.parse().ok()).unwrap_or(0);
                for id in ids.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    if let Some(h) = id.as_u64().and_then(|h| u32::try_from(h).ok()) {
                        ps.nodes.insert(h, AllocNode { weapon_set: ws, res: Res::Unchecked });
                    }
                }
            }
        }
        if let Some(ov) = p.get("skill_overrides").and_then(Value::as_object) {
            for (k, info) in ov {
                let Ok(id) = k.parse::<u32>() else {
                    self.diags.push(diag::warning(
                        "import.unknown_node",
                        k.as_str(),
                        "skill_overrides key is not a node id",
                        format!("passives.skill_overrides.{k}"),
                    ));
                    continue;
                };
                let name = s(info, "name").unwrap_or("");
                match Attribute::from_name(name) {
                    Some(a) => {
                        ps.attribute_choices.insert(id, a);
                    }
                    None => {
                        ps.node_overrides.insert(id, name.to_owned());
                    }
                }
            }
        }
        if let Some(jd) = p.get("jewel_data").and_then(Value::as_object) {
            for (k, v) in jd {
                if let Ok(idx) = k.parse::<u32>() {
                    ps.jewel_hints.insert(
                        idx,
                        JewelHint { kind: s(v, "type").map(str::to_owned), radius: v.get("radius").and_then(Value::as_f64) },
                    );
                }
            }
        }
        if let Some(me) = p.get("mastery_effects").and_then(Value::as_object) {
            for (k, v) in me {
                let effect = v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()));
                if let (Ok(node), Some(effect)) = (k.parse::<u32>(), effect.and_then(|e| u32::try_from(e).ok())) {
                    ps.mastery_effects.insert(node, effect);
                }
            }
        }
        ps.secondary_ascend_class_id = Some(i(p, "alternate_ascendancy").unwrap_or(0).max(0) as u32);
        self.doc.config.quest_stats = arr(p, "quest_stats").iter().filter_map(Value::as_str).map(|q| strip_markup(q).into_owned()).collect();
    }

    /// `funcGetGemInstance`.
    fn gem(&mut self, data: &Value, loc: &str) -> GemInstance {
        let support = b(data, "support");
        let type_line = sanitise(s(data, "typeLine").unwrap_or(""));
        let lookup_name = if support { format!("{type_line} Support") } else { type_line.clone() };
        let gem = if type_line.starts_with("Spectre:") {
            self.pack.gem("Metadata/Items/Gems/SkillGemSummonSpectre")
        } else if type_line.starts_with("Companion:") {
            self.pack.gem("Metadata/Items/Gems/SkillGemSummonBeast")
        } else {
            self.pack.gem_for_base_name(&lookup_name)
        };
        let pack = self.pack;
        let mut g = GemInstance {
            name_spec: gem.map(|g| pack.str(g.name).to_owned()).unwrap_or_else(|| type_line.clone()),
            gem_id: gem.map(|g| pack.str(g.game_id).to_owned()),
            variant_id: gem.map(|g| pack.str(g.variant_id).to_owned()),
            skill_id: gem.map(|g| pack.str(g.granted_effect_id).to_owned()),
            resolved_gem: gem.map(|g| pack.str(g.id).to_owned()),
            res: Res::from_bool(gem.is_some()),
            support,
            level: 1,
            quality: 0,
            enabled: true,
            enable_global1: true,
            enable_global2: true,
            count: 1,
            corrupted: b(data, "corrupted"),
            corrupt_level: None,
            skill_minion: None,
            minion_res: Res::Unchecked,
            reservation: None,
            xml_extra: BTreeMap::new(),
        };
        if gem.is_none() {
            g.enabled = false;
            self.diags.push(diag::error(
                "import.unknown_gem",
                lookup_name.as_str(),
                format!("no gem with base name {lookup_name:?} in the pack; kept disabled"),
                format!("{loc}.typeLine"),
            ));
        }
        let props = arr(data, "properties");
        for (n, p) in props.iter().enumerate() {
            let pname = s(p, "name").unwrap_or("");
            if pname == "Level" {
                let next = props.get(n + 1).and_then(prop_value).and_then(|v| number_before(v, "Level from Gem", "Levels from Gem"));
                g.level = match next {
                    Some(l) => l.max(0) as u32,
                    None => prop_value(p).and_then(first_digits).unwrap_or(1),
                };
                g.corrupt_level = Some(
                    props
                        .get(n + 2)
                        .and_then(prop_value)
                        .and_then(|v| number_before(v, "Level from Corruption", "Levels from Corruption"))
                        .unwrap_or(0),
                );
            } else if strip_markup(pname) == "Quality" {
                g.quality = prop_value(p).and_then(first_digits).unwrap_or(0);
            } else if pname == "Reservation" {
                g.reservation = prop_value(p).and_then(first_number);
            }
        }
        if let Some(name) = type_line.strip_prefix("Spectre: ") {
            self.pick_minion(&mut g, name, false, loc);
        } else if let Some(name) = type_line.strip_prefix("Companion: ") {
            self.pick_minion(&mut g, name, true, loc);
        }
        g
    }

    /// Built-in PoE2 1.0.1 Spectres added after the base 1.0.0 pack export (e.g. Act 6
    /// `Serrated Vermin` / `Nettle Ant`), used when the base pack lacks the monster entry.
    fn builtin_1_0_1_spectre(name: &str) -> Option<(&'static str, &'static str)> {
        match name.trim().to_ascii_lowercase().as_str() {
            "serrated vermin" => Some(("Metadata/Monsters/NettleAnt/NettleAntMonster_", "Serrated Vermin")),
            "nettle ant" => Some(("Metadata/Monsters/NettleAnt/NettleAnt__", "Nettle Ant")),
            _ => None,
        }
    }

    /// Spectre / companion by name + reservation (Lua compares `spectreReservation` /
    /// `companionReservation` exactly; ties resolve by metadata id order).
    fn pick_minion(&mut self, g: &mut GemInstance, name: &str, companion: bool, loc: &str) {
        let cands = self.pack.spectres_by_name(name);
        let res_of = |m: &pob2_data::model::Monster| if companion { m.companion_reservation } else { m.spectre_reservation };
        let exact = cands.iter().find(|m| g.reservation.is_some() && res_of(m) == g.reservation);
        let chosen = match exact {
            Some(m) => Some((self.pack.str(m.id).to_owned(), self.pack.str(m.name).to_owned())),
            None => {
                let first = cands.first().copied();
                let what = if companion { "companion" } else { "spectre" };
                match first {
                    Some(m) => {
                        self.diags.push(diag::warning(
                            "import.unknown_spectre",
                            name,
                            format!(
                                "no {what} named {name:?} with reservation {:?}; picked {} by name",
                                g.reservation,
                                self.pack.str(m.id)
                            ),
                            format!("{loc}.typeLine"),
                        ));
                        Some((self.pack.str(m.id).to_owned(), self.pack.str(m.name).to_owned()))
                    }
                    None => match Self::builtin_1_0_1_spectre(name) {
                        Some((id, display)) => Some((id.to_owned(), display.to_owned())),
                        None => {
                            self.diags.push(diag::error(
                                "import.unknown_spectre",
                                name,
                                format!("no {what} named {name:?} in the pack"),
                                format!("{loc}.typeLine"),
                            ));
                            None
                        }
                    },
                }
            }
        };
        match chosen {
            Some((id, display)) => {
                let list = if companion { &mut self.doc.beasts } else { &mut self.doc.spectres };
                if !list.contains(&id) {
                    list.push(id.clone());
                }
                // PoB renames `Spectre: {0}` to `Spectre: <minion name>` once the minion is
                // selected (CalcDefence.lua "for socket group"); the oracle's groups show that name.
                if g.name_spec.contains("{0}") {
                    g.name_spec = g.name_spec.replace("{0}", &display).trim_end().to_owned();
                }
                g.skill_minion = Some(id);
                g.minion_res = Res::Resolved;
            }
            None => g.minion_res = Res::Unresolved,
        }
    }

    fn skills(&mut self, skills: &[Value]) {
        let mut groups = Vec::new();
        for (n, sd) in skills.iter().enumerate() {
            let loc = format!("skills[{n}]");
            let top = self.gem(sd, &loc);
            let mut gems = vec![top];
            for (k, other) in arr(sd, "socketedItems").iter().enumerate() {
                gems.push(self.gem(other, &format!("{loc}.socketedItems[{k}]")));
            }
            // A skill without an id whose gem sits in an equipped item's socketedItems is the
            // item-granted skill (moonlaif: sceptre's Skeletal Warrior).
            let mut origin = GroupOrigin::Gem;
            let mut slot = None;
            if sd.get("id").is_none() {
                let tl = sanitise(s(sd, "typeLine").unwrap_or(""));
                if let Some(sl) = self.slots.iter().find(|sl| self.doc.items.get(&sl.item_id).is_some_and(|it| it.socketed_gems.contains(&tl))) {
                    origin = GroupOrigin::Item { slot: sl.name.clone() };
                    slot = Some(sl.name.clone());
                }
            }
            groups.push(SocketGroup {
                label: String::new(),
                enabled: true,
                include_in_full_dps: false,
                group_count: None,
                slot,
                source: None,
                innate_slot: match &origin {
                    GroupOrigin::Item { slot } => Some(slot.clone()),
                    GroupOrigin::Gem => None,
                },
                origin,
                set1: true,
                set2: true,
                main_active_skill: 1,
                main_active_skill_calcs: 1,
                gems,
                xml_extra: BTreeMap::new(),
            });
        }
        // GuessMainSocketGroup: first group with the most gems (1-based).
        let mut best = (0usize, 1u32);
        for (n, g) in groups.iter().enumerate() {
            if g.gems.len() > best.0 {
                best = (g.gems.len(), n as u32 + 1);
            }
        }
        self.doc.selection.main_socket_group = best.1;
        self.doc.selection.main_group_guessed = true;
        if !groups.is_empty() {
            self.diags.push(diag::info(
                "import.main_group_guessed",
                format!("group {}", best.1),
                format!("main socket group {} guessed as the first largest group ({} gems)", best.1, best.0),
                "skills",
            ));
        }
        self.doc.skill_sets.push(SkillSet { id: 1, title: None, groups, xml_extra: BTreeMap::new() });
    }
}

/// Energy Blade items keep only their rune lines (PoB clears implicit and explicit mods).
fn push_lines_rune_only(item: &mut Item, data: &Value) {
    for m in arr(data, "runeMods") {
        if let Some(t) = mod_text(m) {
            for line in t.split('\n').filter(|l| !l.trim().is_empty()) {
                item.mods.push(ModLine::new(ModSection::Rune, strip_markup(line.trim_end_matches('\r')).into_owned()));
            }
        }
    }
}

/// Merge user-configured state from `existing` onto a freshly imported GGG character `incoming`
/// without losing settings that GGG's character API does not store:
/// - `<Config>` sets & active config set (e.g. `conditionEnemyArmourBroken`, `conditionEnemyShocked`, custom mods)
/// - Per-skill `include_in_full_dps`, `group_count`, `main_active_skill`, active gem `count`, and
///   skill-part/minion-skill `xml_extra` attributes
/// - `selection.main_socket_group` (re-matched by active gem + minion identity)
/// - `"Squire"` [`ItemSet`] and its referenced [`Item`]s (with item/set ID collision remapping)
/// - `import_meta` fallback (`last_realm` / `last_character_name`) when `incoming` omits them.
///
/// Returns `true` if any field on `incoming` was updated.
pub fn merge_character_sync(existing: &BuildDoc, incoming: &mut BuildDoc) -> bool {
    let group_key_of = |g: &SocketGroup| -> Option<(String, Option<String>)> {
        g.gems.iter().find(|x| !x.support).map(|x| {
            let id = x
                .skill_id
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| x.name_spec.clone());
            (id.to_ascii_lowercase(), x.skill_minion.clone())
        })
    };

    let mut mutated = false;

    if existing.config.sets.iter().any(|cs| !cs.inputs.is_empty() || !cs.custom_mods.is_empty()) {
        incoming.config.sets = existing.config.sets.clone();
        incoming.selection.active_config_set = existing.selection.active_config_set;
        mutated = true;
    }

    if incoming.passthrough.elements.is_empty() && !existing.passthrough.elements.is_empty() {
        incoming.passthrough.elements = existing.passthrough.elements.clone();
        mutated = true;
    }
    let (inc_name, inc_realm) = incoming.import_link();
    let (old_name, old_realm) = existing.import_link();
    if let Some(name) = inc_name.or(old_name) {
        let realm = inc_realm.or(old_realm).unwrap_or_else(|| "pc".into());
        incoming.set_import_link(Some(&name), Some(&realm));
        mutated = true;
    }

    let prev_main_key = existing
        .groups()
        .get(existing.selection.main_socket_group.saturating_sub(1) as usize)
        .and_then(group_key_of);

    #[allow(clippy::type_complexity)]
    let mut prev_group_prefs: Vec<(
        (String, Option<String>),
        bool,
        Option<u32>,
        u32,
        u32,
        u32,
        BTreeMap<String, String>,
    )> = Vec::new();
    for g in existing.groups() {
        if let Some(k) = group_key_of(g) {
            let active_gem = g.gems.iter().find(|x| !x.support);
            let active_count = active_gem.map(|x| x.count).unwrap_or(1);
            let mut extra_keep = BTreeMap::new();
            if let Some(ag) = active_gem {
                for ek in ["skillMinionSkill", "skillMinionSkillCalcs", "skillPart", "skillStageCount"] {
                    if let Some(ev) = ag.xml_extra.get(ek) {
                        extra_keep.insert(ek.to_string(), ev.clone());
                    }
                }
            }
            prev_group_prefs.push((
                k,
                g.include_in_full_dps,
                g.group_count,
                g.main_active_skill,
                g.main_active_skill_calcs,
                active_count,
                extra_keep,
            ));
        }
    }

    if !prev_group_prefs.is_empty() {
        let active_ss = incoming.selection.active_skill_set;
        if let Some(ss) = incoming.skill_sets.iter_mut().find(|s| s.id == active_ss) {
            let mut used = vec![false; prev_group_prefs.len()];
            for (gi, g) in ss.groups.iter_mut().enumerate() {
                let Some(gk) = group_key_of(g) else { continue };
                let found = prev_group_prefs
                    .iter()
                    .enumerate()
                    .find(|(i, p)| !used[*i] && p.0 == gk)
                    .or_else(|| {
                        prev_group_prefs
                            .iter()
                            .enumerate()
                            .find(|(i, p)| !used[*i] && p.0 .0 == gk.0)
                    });
                if let Some((pi, (_, inc_full, grp_cnt, main_sk, main_sk_c, gem_cnt, extra_keep))) = found {
                    used[pi] = true;
                    g.include_in_full_dps = *inc_full;
                    g.group_count = *grp_cnt;
                    g.main_active_skill = *main_sk;
                    g.main_active_skill_calcs = *main_sk_c;
                    if let Some(ag) = g.gems.iter_mut().find(|x| !x.support) {
                        if *gem_cnt > 1 {
                            ag.count = *gem_cnt;
                        }
                        for (ek, ev) in extra_keep {
                            ag.xml_extra.entry(ek.clone()).or_insert_with(|| ev.clone());
                        }
                    }
                    if prev_main_key.as_ref() == Some(&gk) {
                        incoming.selection.main_socket_group = (gi + 1) as u32;
                        incoming.selection.main_group_guessed = false;
                    }
                    mutated = true;
                }
            }
        }
    }

    // Preserve the "Squire" ItemSet (and its referenced items) across GGG character syncs,
    // remapping any ItemId or ItemSet id that collides with freshly imported player items/sets.
    if incoming.squire_item_set().is_none() {
        if let Some(existing_squire) = existing.squire_item_set() {
            let mut id_map: BTreeMap<u32, u32> = BTreeMap::new();
            let mut next_item_id = incoming.items.keys().next_back().copied().unwrap_or(0) + 1;
            let mut remapped_slots = Vec::with_capacity(existing_squire.slots.len());

            for slot in &existing_squire.slots {
                let new_item_id = if slot.item_id == 0 {
                    0
                } else if let Some(&mapped) = id_map.get(&slot.item_id) {
                    mapped
                } else if let Some(orig_item) = existing.items.get(&slot.item_id) {
                    let assigned = if !incoming.items.contains_key(&slot.item_id) {
                        slot.item_id
                    } else {
                        while incoming.items.contains_key(&next_item_id) {
                            next_item_id += 1;
                        }
                        let id = next_item_id;
                        next_item_id += 1;
                        id
                    };
                    let mut cloned = orig_item.clone();
                    cloned.id = assigned;
                    incoming.items.insert(assigned, cloned);
                    id_map.insert(slot.item_id, assigned);
                    assigned
                } else if !incoming.items.contains_key(&slot.item_id) {
                    slot.item_id
                } else {
                    0
                };
                remapped_slots.push(ItemSlot {
                    name: slot.name.clone(),
                    item_id: new_item_id,
                    xml_extra: slot.xml_extra.clone(),
                });
            }

            let new_set_id = if incoming.item_sets.iter().all(|s| s.id != existing_squire.id) {
                existing_squire.id
            } else {
                incoming.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1
            };

            incoming.item_sets.push(ItemSet {
                id: new_set_id,
                title: existing_squire.title.clone().or_else(|| Some("Squire".into())),
                use_second_weapon_set: existing_squire.use_second_weapon_set,
                slots: remapped_slots,
                rune_slots: existing_squire.rune_slots.clone(),
                xml_extra: existing_squire.xml_extra.clone(),
            });

            // Keep any Summon Squire gem in the active skill set pointing at the preserved ItemSet id.
            let active_ss = incoming.selection.active_skill_set;
            let ss_idx = incoming
                .skill_sets
                .iter()
                .position(|s| s.id == active_ss)
                .or_else(|| (!incoming.skill_sets.is_empty()).then_some(0));
            if let Some(idx) = ss_idx {
                for group in &mut incoming.skill_sets[idx].groups {
                    for gem in &mut group.gems {
                        if is_squire_gem(gem) {
                            gem.xml_extra.insert("skillMinionItemSet".into(), new_set_id.to_string());
                        }
                    }
                }
            }

            mutated = true;
        }
    }

    mutated
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_gem(name: &str, skill_id: &str, minion: Option<&str>, count: u32) -> GemInstance {
        GemInstance {
            name_spec: name.into(),
            gem_id: None,
            variant_id: None,
            skill_id: Some(skill_id.into()),
            resolved_gem: None,
            res: Res::Unresolved,
            support: false,
            level: 18,
            quality: 20,
            enabled: true,
            enable_global1: true,
            enable_global2: true,
            count,
            corrupted: false,
            corrupt_level: None,
            skill_minion: minion.map(str::to_string),
            minion_res: Res::Unresolved,
            reservation: None,
            xml_extra: BTreeMap::new(),
        }
    }

    fn mk_group(gem: GemInstance, full_dps: bool, main_active: u32) -> SocketGroup {
        SocketGroup {
            label: String::new(),
            enabled: true,
            include_in_full_dps: full_dps,
            group_count: Some(1),
            slot: None,
            source: None,
            origin: GroupOrigin::Gem,
            innate_slot: None,
            set1: true,
            set2: true,
            main_active_skill: main_active,
            main_active_skill_calcs: main_active,
            gems: vec![gem],
            xml_extra: BTreeMap::new(),
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(sanitise("A\u{2013}B <b>x</b>"), "A-B x");
        assert_eq!(number_before("20 Levels from Gem (Max)", "Level from Gem", "Levels from Gem"), Some(20));
        assert_eq!(number_before("+1 Level from Corruption", "Level from Corruption", "Levels from Corruption"), Some(1));
        assert_eq!(number_before("-1 Level from Corruption", "Level from Corruption", "Levels from Corruption"), Some(-1));
        assert_eq!(first_digits("+20%"), Some(20));
        assert_eq!(first_number("84 [Spirit]"), Some(84.0));
        assert_eq!(map_inventory_slot("Helm"), Some("Helmet"));
        let m = vec![ModLine::new(ModSection::Enchant, "Allocates Warlord Leader")];
        assert_eq!(anoints_of(&m)[0].name, "Warlord Leader");
        assert_eq!(tree_version_from_game_version("0.5.5g").as_deref(), Some("0_5"));
        assert_eq!(tree_version_from_game_version("1.0.0").as_deref(), Some("1_0"));
        assert_eq!(tree_version_from_game_version(""), None);
    }

    #[test]
    fn merge_character_sync_preserves_config_and_minion_counts() {
        let mut existing = BuildDoc::empty(SourceFormat::Xml, "1_0");
        let mut inputs = BTreeMap::new();
        inputs.insert("conditionEnemyArmourBroken".into(), ConfigValue::Bool(true));
        existing.config.sets = vec![ConfigSet {
            id: 1,
            title: Some("Default".into()),
            inputs,
            placeholders: BTreeMap::new(),
            custom_mods: Vec::new(),
            unresolved_vars: Vec::new(),
            xml_extra: BTreeMap::new(),
        }];
        existing.selection.active_config_set = 1;
        existing.selection.active_skill_set = 1;
        existing.selection.main_socket_group = 1;
        let mut vg_old = mk_gem("Spectre: Vaal Guard", "SummonSpectrePlayer", Some("VaalGuard"), 4);
        vg_old.xml_extra.insert("skillMinionSkill".into(), "2".into());
        existing.skill_sets = vec![SkillSet {
            id: 1,
            title: None,
            groups: vec![mk_group(vg_old, true, 2)],
            xml_extra: BTreeMap::new(),
        }];

        let mut incoming = BuildDoc::empty(SourceFormat::GggJson, "1_0");
        incoming.selection.active_skill_set = 1;
        incoming.selection.main_socket_group = 1;
        incoming.selection.main_group_guessed = true;
        let g_other = mk_group(mk_gem("Pain Offering", "PainOfferingPlayer", None, 1), false, 1);
        let g_new = mk_group(mk_gem("Spectre: Vaal Guard", "SummonSpectrePlayer", Some("VaalGuard"), 1), false, 1);
        incoming.skill_sets = vec![SkillSet {
            id: 1,
            title: None,
            groups: vec![g_other, g_new],
            xml_extra: BTreeMap::new(),
        }];

        assert!(merge_character_sync(&existing, &mut incoming));
        assert_eq!(incoming.config.sets.len(), 1);
        assert_eq!(
            incoming.config.sets[0].inputs.get("conditionEnemyArmourBroken"),
            Some(&ConfigValue::Bool(true))
        );
        assert_eq!(incoming.selection.main_socket_group, 2);
        assert!(!incoming.selection.main_group_guessed);
        let synced = &incoming.skill_sets[0].groups[1];
        assert!(synced.include_in_full_dps);
        assert_eq!(synced.main_active_skill, 2);
        assert_eq!(synced.gems[0].count, 4);
        assert_eq!(synced.gems[0].xml_extra.get("skillMinionSkill").map(String::as_str), Some("2"));
    }

    #[test]
    fn import_link_roundtrips_through_pob_xml() {
        let xml = "<PathOfBuilding2>\n\t<Build level=\"85\" className=\"Witch\"/>\n\t<Import lastRealm=\"PC\" lastCharacterName=\"spectre_build\"/>\n</PathOfBuilding2>";
        let mut doc = crate::pob_xml::import(xml, SourceFormat::Xml).unwrap();
        assert_eq!(doc.import_link(), (Some("spectre_build".into()), Some("pc".into())));
        doc.set_import_link(Some("example_minion_witch"), Some("pc"));
        let exported = crate::export_xml(&doc);
        let reparsed = crate::pob_xml::import(&exported, SourceFormat::Xml).unwrap();
        assert_eq!(reparsed.import_link(), (Some("example_minion_witch".into()), Some("pc".into())));
    }

    #[test]
    fn merge_character_sync_preserves_squire_item_set_and_remaps_colliding_ids() {
        let mut existing = BuildDoc::empty(SourceFormat::Xml, "1_0");
        existing.items.insert(
            1,
            crate::itemtext::parse(1, "Rarity: RARE\nOld Player Weapon\nQuarterstaff\nImplicits: 0\n+10 to Strength"),
        );
        existing.item_sets.push(ItemSet {
            id: 1,
            title: None,
            use_second_weapon_set: false,
            slots: vec![ItemSlot { name: "Weapon 1".into(), item_id: 1, xml_extra: BTreeMap::new() }],
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        existing.skill_sets.push(SkillSet {
            id: 1,
            title: None,
            groups: vec![mk_group(mk_gem("Summon Squire", "SquireCompanionPlayer", None, 1), true, 1)],
            xml_extra: BTreeMap::new(),
        });

        let squire_json = r#"{
          "schema": "squire-gear/1",
          "slots": {
            "weapon": { "name": "Duality", "base": "Runemastered Warding Quarterstaff", "rarity": "UNIQUE", "phys_min": 300, "phys_max": 500, "aps": 1.5, "crit_chance": 10.0 },
            "body": { "name": "Irongrasp", "base": "Knight Armour", "rarity": "UNIQUE", "armour": 400, "str": 100, "iron_will": true }
          }
        }"#;
        // Attaches Squire items at IDs 2 and 3 in ItemSet id 2.
        assert_eq!(crate::attach_squire_gear_json(&mut existing, squire_json).unwrap(), 2);

        // Freshly imported GGG character already occupies item IDs 1, 2, 3 and ItemSet id 1 (and even 2 to test set ID remap).
        let mut incoming = BuildDoc::empty(SourceFormat::GggJson, "1_0");
        for id in 1..=3u32 {
            incoming.items.insert(
                id,
                crate::itemtext::parse(
                    id,
                    &format!("Rarity: RARE\nFresh Player Item {id}\nVermeil Circlet\nImplicits: 0\n+{id}0 to maximum Life"),
                ),
            );
        }
        incoming.item_sets.push(ItemSet {
            id: 1,
            title: None,
            use_second_weapon_set: false,
            slots: vec![
                ItemSlot { name: "Weapon 1".into(), item_id: 1, xml_extra: BTreeMap::new() },
                ItemSlot { name: "Body Armour".into(), item_id: 2, xml_extra: BTreeMap::new() },
                ItemSlot { name: "Helmet".into(), item_id: 3, xml_extra: BTreeMap::new() },
            ],
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        incoming.item_sets.push(ItemSet {
            id: 2,
            title: Some("Alt Player".into()),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        incoming.skill_sets.push(SkillSet {
            id: 1,
            title: None,
            groups: vec![mk_group(mk_gem("Summon Squire", "SquireCompanionPlayer", None, 1), false, 1)],
            xml_extra: BTreeMap::new(),
        });

        assert!(merge_character_sync(&existing, &mut incoming));

        // Fresh player items 1..=3 must remain untouched.
        assert_eq!(incoming.items[&1].title.as_deref(), Some("Fresh Player Item 1"));
        assert_eq!(incoming.items[&2].title.as_deref(), Some("Fresh Player Item 2"));
        assert_eq!(incoming.items[&3].title.as_deref(), Some("Fresh Player Item 3"));

        // Squire ItemSet preserved with remapped ItemSet id (3) and non-colliding item IDs (4, 5).
        let squire_set = incoming.squire_item_set().expect("squire ItemSet preserved");
        assert_eq!(squire_set.id, 3);
        assert_eq!(squire_set.title.as_deref(), Some("Squire"));
        let wep_id = squire_set.slot("Weapon 1").expect("Squire weapon slot");
        let body_id = squire_set.slot("Body Armour").expect("Squire body slot");
        assert!(wep_id > 3 && body_id > 3 && wep_id != body_id);
        assert_eq!(incoming.items[&wep_id].title.as_deref(), Some("Duality"));
        assert_eq!(incoming.items[&wep_id].id, wep_id);
        assert_eq!(incoming.items[&body_id].title.as_deref(), Some("Irongrasp"));
        assert_eq!(incoming.items[&body_id].id, body_id);

        // Summon Squire gem updated to point at the remapped ItemSet id.
        assert_eq!(
            incoming.skill_sets[0].groups[0].gems[0]
                .xml_extra
                .get("skillMinionItemSet")
                .map(String::as_str),
            Some("3")
        );

        // Verify XML round-trip after sync.
        let xml = crate::export_xml(&incoming);
        let reparsed = crate::pob_xml::import(&xml, SourceFormat::Xml).unwrap();
        let rp_squire = reparsed.squire_item_set().expect("squire set survives XML round-trip");
        assert_eq!(rp_squire.id, 3);
        assert_eq!(reparsed.items[&rp_squire.slot("Weapon 1").unwrap()].title.as_deref(), Some("Duality"));
    }
}
