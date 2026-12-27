//! CAP-09 §4 overlay edits, wire JSON parsing, validation [`Plan`] construction and
//! non-destructive [`BuildDoc`] cloning.

use pob2_data::Diagnostic;
use pob2_model::{Attribute, BuildDoc, ConfigValue, Item, ModLine, ModSection};
use serde_json::Value as J;

use super::eval::Engine;
use crate::constants::GameData;
use crate::equipment::EquipOverrides;
use crate::fulldps::FullDpsSelection;
use crate::phase2::Phase2Options;
use crate::snapshot::{BaseSnapshot, TreeEdit};
use crate::CAP09;

// ---- Edits ------------------------------------------------------------------------------------

/// One CAP-09 §4 overlay edit. Node ids are tree hashes; socket groups are 1-based (PoB
/// `socketGroupList` order of the active skill set).
#[derive(Debug, Clone, PartialEq)]
pub enum OverlayEdit {
    /// `override.addNodes`: activate as-is (no pathing). `mode` 0 = both weapon sets, 1 = Weapon
    /// Set I, 2 = Weapon Set II.
    AddNodes { ids: Vec<u32>, mode: u8 },
    /// `override.removeNodes` (allocated nodes only).
    RemoveNodes { ids: Vec<u32> },
    /// Attribute choice of an attribute travel node.
    SetAttributeChoice { node: u32, attr: Attribute },
    /// Anoint preview: the Amulet's first enchant line becomes `Allocates <node name>` (an item
    /// replacement, so an existing anoint is replaced, never stacked). Without an equipped
    /// Amulet the node is granted directly (`TreeEdit::grant`).
    GrantPassive { node: u32 },
    /// `override.repSlotName` / `repItem`: PoB item text equipped in `slot`.
    ReplaceItem { slot: String, raw: String },
    /// Unequip the item in `slot` (used by gear slot auditing and what-if strip tests).
    RemoveItem { slot: String },
    /// `repRune`: the augment in socket `socket` of the item in `slot`.
    ///
    /// `socket` is **0-based** (Rust [`crate::item::ItemEdit::SetRune`] / [`EquipOverrides`]);
    /// the PoB oracle's Lua `index` is 1-based, so oracle `index = N` is `socket = N - 1`
    /// ([`edits_from_json`] maps it). `rune = "None"` empties the socket.
    ReplaceRune { slot: String, socket: usize, rune: String },
    ToggleFlask { slot: String },
    ToggleCharm { slot: String },
    /// Gem `index` (1-based) of `group`: rename / level / quality / enabled.
    SetGem { group: u32, index: u32, gem: Option<String>, level: Option<u32>, quality: Option<u32>, enabled: Option<bool> },
    /// Append a support gem to `group` (default level = the gem's natural maximum, quality 0).
    AddSupport { group: u32, gem: String, level: Option<u32> },
    /// Main socket group (BuildDoc selection and evaluation option, so Full DPS starts from the
    /// right weapon set too).
    SetMain { group: u32 },
    /// Exactly these 1-based groups in Full DPS.
    SetFullDps { groups: Vec<u32> },
    /// One ConfigTab input for this query (`None` resets it to the schema default).
    SetConfig { var: String, value: Option<ConfigValue> },
    /// One custom modifier line for this query.
    AddCustomMod { line: String },
}

impl OverlayEdit {
    /// The wire op name (`add_nodes`, `replace_item`, …).
    pub fn op(&self) -> &'static str {
        match self {
            OverlayEdit::AddNodes { .. } => "add_nodes",
            OverlayEdit::RemoveNodes { .. } => "remove_nodes",
            OverlayEdit::SetAttributeChoice { .. } => "set_attribute_choice",
            OverlayEdit::GrantPassive { .. } => "grant_passive",
            OverlayEdit::ReplaceItem { .. } => "replace_item",
            OverlayEdit::RemoveItem { .. } => "remove_item",
            OverlayEdit::ReplaceRune { .. } => "replace_rune",
            OverlayEdit::ToggleFlask { .. } => "toggle_flask",
            OverlayEdit::ToggleCharm { .. } => "toggle_charm",
            OverlayEdit::SetGem { .. } => "set_gem",
            OverlayEdit::AddSupport { .. } => "add_support",
            OverlayEdit::SetMain { .. } => "set_main",
            OverlayEdit::SetFullDps { .. } => "set_fulldps",
            OverlayEdit::SetConfig { .. } => "set_config",
            OverlayEdit::AddCustomMod { .. } => "add_custom_mod",
        }
    }

    /// `true` for the edits [`BaseSnapshot::evaluate_tree_delta_req`] answers.
    pub fn is_tree(&self) -> bool {
        matches!(self, OverlayEdit::AddNodes { .. } | OverlayEdit::RemoveNodes { .. } | OverlayEdit::SetAttributeChoice { .. })
    }

    /// `true` for the edits the item fast path can answer.
    pub fn is_item(&self) -> bool {
        match self {
            OverlayEdit::ReplaceItem { slot, .. } | OverlayEdit::ReplaceRune { slot, .. } => !crate::squire::is_squire_slot_prefix(slot),
            OverlayEdit::ToggleFlask { .. } | OverlayEdit::ToggleCharm { .. } => true,
            _ => false,
        }
    }
}

/// `overlay.invalid_edit` error.
fn invalid(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error("overlay.invalid_edit", CAP09, "overlay", msg)
}

/// Attribute from its wire name (`Str` / `Dex` / `Int` or the full name).
fn attribute(s: &str) -> Option<Attribute> {
    match s.trim().to_ascii_lowercase().as_str() {
        "str" | "strength" => Some(Attribute::Str),
        "dex" | "dexterity" => Some(Attribute::Dex),
        "int" | "intelligence" => Some(Attribute::Int),
        _ => None,
    }
}

/// JSON scalar → config value (`null` = reset).
fn config_value(v: &J) -> Result<Option<ConfigValue>, Diagnostic> {
    match v {
        J::Null => Ok(None),
        J::Bool(b) => Ok(Some(ConfigValue::Bool(*b))),
        J::Number(n) => Ok(Some(ConfigValue::Number(n.as_f64().unwrap_or(0.0)))),
        J::String(s) => Ok(Some(ConfigValue::String(s.clone()))),
        _ => Err(invalid(format!("config value {v} must be a scalar"))),
    }
}

/// The edits of one oracle / wire edit object (`{"op": "add_nodes", "ids": [..]}`, …). A
/// `set_config` with several inputs yields one [`OverlayEdit::SetConfig`] per input (sorted).
/// `replace_rune.index` is the oracle's 1-based socket ([`OverlayEdit::ReplaceRune`]).
pub fn edits_from_json(e: &J) -> Result<Vec<OverlayEdit>, Diagnostic> {
    let op = e.get("op").or_else(|| e.get("kind")).and_then(J::as_str).unwrap_or("");
    let u32_of = |k: &str| e.get(k).and_then(J::as_u64).map(|v| v as u32).ok_or_else(|| invalid(format!("{op} needs {k}")));
    let str_of = |k: &str| e.get(k).and_then(J::as_str).map(str::to_string).ok_or_else(|| invalid(format!("{op} needs {k}")));
    let ids = || -> Result<Vec<u32>, Diagnostic> {
        let a = e.get("ids").and_then(J::as_array).ok_or_else(|| invalid(format!("{op} needs ids")))?;
        a.iter().map(|v| v.as_u64().map(|x| x as u32).or_else(|| v.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| invalid(format!("bad node id {v}")))).collect()
    };
    let one = |x: OverlayEdit| Ok(vec![x]);
    match op {
        "add_nodes" => one(OverlayEdit::AddNodes { ids: ids()?, mode: e.get("mode").and_then(J::as_u64).unwrap_or(0) as u8 }),
        "remove_nodes" => one(OverlayEdit::RemoveNodes { ids: ids()? }),
        "set_attribute_choice" => {
            let a = str_of("attr").or_else(|_| str_of("choice"))?;
            one(OverlayEdit::SetAttributeChoice { node: u32_of("node")?, attr: attribute(&a).ok_or_else(|| invalid(format!("choice must be Str, Dex or Int, got {a:?}")))? })
        }
        "grant_passive" => one(OverlayEdit::GrantPassive { node: u32_of("node")? }),
        "replace_item" => one(OverlayEdit::ReplaceItem { slot: str_of("slot")?, raw: str_of("raw").or_else(|_| str_of("item"))? }),
        "remove_item" => one(OverlayEdit::RemoveItem { slot: str_of("slot")? }),
        "replace_rune" => {
            let index = u32_of("index")?;
            let socket = (index as usize).checked_sub(1).ok_or_else(|| invalid("replace_rune index is 1-based"))?;
            one(OverlayEdit::ReplaceRune { slot: str_of("slot")?, socket, rune: str_of("rune")? })
        }
        "toggle_flask" => one(OverlayEdit::ToggleFlask { slot: str_of("slot")? }),
        "toggle_charm" => one(OverlayEdit::ToggleCharm { slot: str_of("slot")? }),
        "set_gem" => one(OverlayEdit::SetGem {
            group: u32_of("group")?,
            index: u32_of("index")?,
            gem: e.get("gem").or_else(|| e.get("name")).and_then(J::as_str).map(str::to_string),
            level: e.get("level").and_then(J::as_u64).map(|v| v as u32),
            quality: e.get("quality").and_then(J::as_u64).map(|v| v as u32),
            enabled: e.get("enabled").and_then(J::as_bool),
        }),
        "add_support" => one(OverlayEdit::AddSupport { group: u32_of("group")?, gem: str_of("name").or_else(|_| str_of("gem"))?, level: e.get("level").and_then(J::as_u64).map(|v| v as u32) }),
        "set_main" => one(OverlayEdit::SetMain { group: u32_of("group")? }),
        "set_fulldps" => one(OverlayEdit::SetFullDps { groups: e.get("groups").and_then(J::as_array).map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect()).ok_or_else(|| invalid("set_fulldps needs groups"))? }),
        "set_config" => {
            let input = e.get("input").or_else(|| e.get("config")).and_then(J::as_object).ok_or_else(|| invalid("set_config needs input"))?;
            input.iter().map(|(k, v)| Ok(OverlayEdit::SetConfig { var: k.clone(), value: config_value(v)? })).collect()
        }
        "add_custom_mod" => one(OverlayEdit::AddCustomMod { line: str_of("line")? }),
        other => Err(invalid(format!("unknown edit op {other}"))),
    }
}

// ---- Overlay Plan -----------------------------------------------------------------------------

/// The validated overlay: its tree edit, the equivalent equipment overrides, option edits and
/// the facts that pick the evaluation path. The edited BuildDoc is built on demand.
#[derive(Debug, Default)]
pub(super) struct Plan<'e> {
    pub(super) edits: &'e [OverlayEdit],
    pub(super) tree_edit: TreeEdit,
    pub(super) overrides: EquipOverrides,
    /// The overrides alone express every item edit and the tree is unchanged by them.
    pub(super) item_fast: bool,
    /// An item edit changes what the tree reads (granted passives, point mods, jewels).
    pub(super) item_tree_change: bool,
    pub(super) has_item: bool,
    /// Gem / support / main / Full DPS / config / custom mod / anoint edits.
    pub(super) has_general: bool,
    pub(super) config_changed: bool,
    pub(super) main: Option<u32>,
    pub(super) selection: Option<FullDpsSelection>,
    pub(super) overrides_cfg: Vec<(String, Option<ConfigValue>)>,
    pub(super) custom_lines: Vec<String>,
    /// Item id the edited BuildDoc's next new item gets.
    pub(super) next_id: u32,
}

/// `true` when two items' tree facts (granted passives, point mods) are equal and neither is a
/// jewel slot: the effective tree cannot change by swapping them.
fn tree_neutral(eng: &Engine<'_>, slot: &str, old: &Item, new: &Item) -> bool {
    if slot.starts_with("Jewel ") {
        return false;
    }
    let g = &eng.tree.ctx.graph;
    let (a, b) = (pob2_tree::jewel::item_facts(eng.pack, g, eng.parser, old, slot), pob2_tree::jewel::item_facts(eng.pack, g, eng.parser, new, slot));
    let points = |f: &pob2_tree::jewel::ItemFacts| f.mods.iter().any(|m| m.name == "ExtraPoints" || m.name == "PassivePointsToWeaponSetPoints");
    a.granted == b.granted && !points(&a) && !points(&b) && a.from_nothing == b.from_nothing && a.alternate_class_start == b.alternate_class_start
}

/// The equipped item of `slot` in the active item set.
fn slot_item<'d>(doc: &'d BuildDoc, slot: &str) -> Option<(u32, &'d Item)> {
    let id = doc.active_item_set()?.slot(slot).filter(|id| *id != 0)?;
    doc.items.get(&id).map(|it| (id, it))
}

/// The equipped item of `slot` in the Squire item set.
fn squire_slot_item<'d>(doc: &'d BuildDoc, slot: &str) -> Option<(u32, &'d Item)> {
    let id = doc.squire_item_set()?.slot(slot).filter(|id| *id != 0)?;
    doc.items.get(&id).map(|it| (id, it))
}

/// Parse raw PoB or PoE2 Ctrl+C clipboard item text for a `replace_item` edit, resolving magic
/// / normal affix-wrapped base names against `game.bases` (CAP-02 §6.2, §8).
fn parse_replacement_item(game: &GameData, id: u32, raw: &str) -> Item {
    let mut item = pob2_model::itemtext::parse(id, raw);
    if game.base(&item.base_name).is_none() && !item.rarity.has_title() {
        let full = item.display_name();
        let best = game
            .bases
            .keys()
            .filter(|bn| !bn.is_empty() && bn.len() <= full.len())
            .filter_map(|bn| full.find(bn.as_str()).map(|pos| (bn.as_str(), pos)))
            .max_by_key(|(bn, _)| bn.len());
        if let Some((bn, pos)) = best {
            let p = &full[..pos];
            let s = &full[pos + bn.len()..];
            item.name_prefix = (!p.is_empty()).then(|| p.to_owned());
            item.name_suffix = (!s.is_empty()).then(|| s.to_owned());
            item.base_name = bn.to_owned();
        }
    }
    item
}

/// Validate `edits` against the snapshot and build the [`Plan`].
pub(super) fn plan<'e>(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &'e [OverlayEdit]) -> Result<Plan<'e>, Diagnostic> {
    let doc = &snap.doc;
    let g = &eng.tree.ctx.graph;
    let node = |h: u32| g.index(h).map(|i| g.node(i)).ok_or_else(|| Diagnostic::error("sweep.unknown_node", CAP09, h.to_string(), format!("no passive node {h}")));
    let ngroups = doc.groups().len() as u32;
    let group = |gi: u32| if gi == 0 || gi > ngroups { Err(invalid(format!("no socket group {gi}"))) } else { Ok(()) };
    let mut p = Plan { edits, item_fast: true, next_id: doc.items.keys().next_back().copied().unwrap_or(0) + 1, ..Default::default() };
    let mut replacements = 0;
    for e in edits {
        match e {
            OverlayEdit::AddNodes { ids, mode } => {
                for &h in ids {
                    node(h)?;
                    p.tree_edit.add.retain(|&x| x != h);
                    p.tree_edit.add_mode.retain(|&(x, _)| x != h);
                    if *mode == 0 {
                        p.tree_edit.add.push(h);
                    } else {
                        p.tree_edit.add_mode.push((h, (*mode).min(2)));
                    }
                }
            }
            OverlayEdit::RemoveNodes { ids } => {
                for &h in ids {
                    node(h)?;
                    let added_here = p.tree_edit.add.contains(&h) || p.tree_edit.add_mode.iter().any(|&(x, _)| x == h);
                    if !doc.passives.nodes.contains_key(&h) && !added_here {
                        return Err(invalid(format!("node {h} is not allocated")));
                    }
                    p.tree_edit.add.retain(|&x| x != h);
                    p.tree_edit.add_mode.retain(|&(x, _)| x != h);
                    if doc.passives.nodes.contains_key(&h) && !p.tree_edit.remove.contains(&h) {
                        p.tree_edit.remove.push(h);
                    }
                }
            }
            OverlayEdit::SetAttributeChoice { node: h, attr } => {
                if !node(*h)?.is_attribute {
                    return Err(invalid(format!("node {h} is not an attribute node")));
                }
                p.tree_edit.attr.push((*h, *attr));
            }
            OverlayEdit::GrantPassive { node: h } => {
                replacements += 1;
                if node(*h)?.recipe.is_empty() {
                    return Err(invalid(format!("node {h} has no Instill recipe")));
                }
                p.has_general = true;
                if slot_item(doc, "Amulet").is_none() {
                    p.tree_edit.grant.push(*h);
                } else {
                    p.item_tree_change = true;
                }
            }
            OverlayEdit::ReplaceItem { slot, raw } => {
                replacements += 1;
                if crate::squire::is_squire_slot_prefix(slot) {
                    if crate::squire::strip_squire_slot(slot).is_none() {
                        return Err(invalid(format!("unknown Squire slot {slot}")));
                    }
                    if raw.trim().is_empty() {
                        return Err(invalid(format!("empty replacement item for {slot}")));
                    }
                    p.has_item = true;
                    p.has_general = true;
                    p.item_fast = false;
                } else {
                    p.has_item = true;
                    let item = parse_replacement_item(eng.game, p.next_id, raw);
                    if eng.game.base(&item.base_name).is_none() {
                        return Err(Diagnostic::error("overlay.unknown_item", CAP09, slot.clone(), "unknown item base in replacement item"));
                    }
                    let drops_tree_change = offhand_drops(eng, snap, slot, &item).iter().any(|s| slot_item(doc, s).is_some_and(|(_, off)| tree_neutral_new(eng, s, off)));
                    match slot_item(doc, slot) {
                        Some((_, old)) if !drops_tree_change && tree_neutral(eng, slot, old, &item) => p.overrides.replace_item = Some((slot.clone(), item)),
                        Some(_) => {
                            p.item_tree_change = true;
                            p.item_fast = false;
                        }
                        None => {
                            p.item_tree_change = drops_tree_change || tree_neutral_new(eng, slot, &item);
                            p.item_fast = false;
                        }
                    }
                }
            }
            OverlayEdit::RemoveItem { slot } => {
                p.has_item = true;
                p.has_general = true;
                p.item_fast = false;
                if let Some((_, old)) = slot_item(doc, slot) {
                    if tree_neutral_new(eng, slot, old) {
                        p.item_tree_change = true;
                    }
                }
            }
            OverlayEdit::ReplaceRune { slot, socket, rune } => {
                replacements += 1;
                if crate::squire::is_squire_slot_prefix(slot) {
                    let sq_slot = crate::squire::strip_squire_slot(slot).ok_or_else(|| invalid(format!("unknown Squire slot {slot}")))?;
                    let (_, it) = squire_slot_item(doc, sq_slot).ok_or_else(|| invalid(format!("no item in slot {slot}")))?;
                    crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }).map_err(|d| invalid(format!("{slot} has no rune socket {}: {}", socket + 1, d.message)))?;
                    p.has_item = true;
                    p.has_general = true;
                    p.item_fast = false;
                } else {
                    p.has_item = true;
                    let (_, it) = slot_item(doc, slot).ok_or_else(|| invalid(format!("no item in slot {slot}")))?;
                    crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }).map_err(|d| invalid(format!("{slot} has no rune socket {}: {}", socket + 1, d.message)))?;
                    p.overrides.replace_rune = Some((slot.clone(), *socket, rune.clone()));
                }
            }
            OverlayEdit::ToggleFlask { slot } | OverlayEdit::ToggleCharm { slot } => {
                p.has_item = true;
                let flask = matches!(e, OverlayEdit::ToggleFlask { .. });
                let prefix = if flask { "Flask" } else { "Charm" };
                if !slot.starts_with(prefix) || slot_item(doc, slot).is_none() {
                    return Err(invalid(format!("no {} in slot {slot}", prefix.to_lowercase())));
                }
                let list = if flask { &mut p.overrides.toggle_flask } else { &mut p.overrides.toggle_charm };
                match list.iter().position(|s| s == slot) {
                    Some(i) => {
                        list.remove(i);
                    }
                    None => list.push(slot.clone()),
                }
            }
            OverlayEdit::SetGem { group: gi, index, gem, .. } => {
                group(*gi)?;
                let n = doc.groups()[*gi as usize - 1].gems.len() as u32;
                if *index == 0 || *index > n {
                    return Err(invalid(format!("socket group {gi} has no gem {index}")));
                }
                if let Some(name) = gem.as_deref().filter(|s| !s.trim().is_empty()) {
                    if eng.cat.gem_for_display_name(name.trim()).is_none() {
                        return Err(invalid(format!("unknown gem {}", name.trim())));
                    }
                }
                p.has_general = true;
            }
            OverlayEdit::AddSupport { group: gi, gem, .. } => {
                group(*gi)?;
                if eng.cat.support_for_display_name(gem.trim()).is_none() {
                    return Err(invalid(format!("unknown gem {}", gem.trim())));
                }
                p.has_general = true;
            }
            OverlayEdit::SetMain { group: gi } => {
                group(*gi)?;
                p.main = Some(*gi);
                p.has_general = true;
            }
            OverlayEdit::SetFullDps { groups } => {
                for &gi in groups {
                    group(gi)?;
                }
                p.selection = Some(FullDpsSelection::Groups(groups.clone()));
                p.has_general = true;
            }
            OverlayEdit::SetConfig { var, value } => {
                p.overrides_cfg.push((var.clone(), value.clone()));
                p.config_changed = true;
                p.has_general = true;
            }
            OverlayEdit::AddCustomMod { line } => {
                if line.trim().is_empty() {
                    return Err(invalid("add_custom_mod needs a non-empty line"));
                }
                p.custom_lines.push(line.trim().to_string());
                p.config_changed = true;
                p.has_general = true;
            }
        }
    }
    if replacements > 1 {
        return Err(invalid("one item/rune/anoint replacement per overlay"));
    }
    Ok(p)
}

/// Off-hand slots PoB drops when `item` replaces `slot` (CalcSetup `overrideTwoHand`, mirrored
/// by [`EquipOverrides`] in `equipment_state`): a two-hander replacing `Weapon 1*` drops every
/// incompatible `Weapon 2*` item, judged with the tree flags of the weapon set that equips it.
/// The edited BuildDoc removes those slots so a fresh evaluation of it (`debug_verify`, the
/// general path) equals the item fast path and the oracle.
fn offhand_drops(eng: &Engine<'_>, snap: &BaseSnapshot, slot: &str, item: &Item) -> Vec<String> {
    let Some(rt) = eng.game.base(&item.base_name).filter(|b| eng.game.weapon_types.get(&b.item_type).is_some_and(|w| !w.one_hand)).map(|b| b.item_type.as_str()) else {
        return Vec::new();
    };
    if !slot.starts_with("Weapon 1") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for off_slot in ["Weapon 2", "Weapon 2 Swap"] {
        let Some((_, off_item)) = slot_item(&snap.doc, off_slot) else { continue };
        let ws = if off_slot.ends_with("Swap") { 2 } else { 1 };
        let Some(set) = snap.sets.iter().find(|s| s.weapon_set == ws) else { continue };
        let flag = |f: &str| set.equipment.tree_flags.get(f).copied().unwrap_or(false);
        let off = eng.game.base(&off_item.base_name).map(|b| b.item_type.as_str()).unwrap_or("");
        let allowed = (flag("LordOfTheWilds") && rt == "Talisman" && off == "Sceptre" && !off_item.rarity.is_unique())
            || (flag("InstrumentsOfPower") && rt == "Staff" && off == "Focus")
            || (flag("GiantsBlood") && off != "Quiver" && matches!(rt, "Two Hand Sword" | "Two Hand Axe" | "Two Hand Mace"))
            || (rt == "Bow" && off == "Quiver");
        if !allowed {
            out.push(off_slot.to_string());
        }
    }
    out
}

/// A new item in an empty slot changes the tree when it grants passives or points.
fn tree_neutral_new(eng: &Engine<'_>, slot: &str, item: &Item) -> bool {
    let f = pob2_tree::jewel::item_facts(eng.pack, &eng.tree.ctx.graph, eng.parser, item, slot);
    slot.starts_with("Jewel ")
        || !f.granted.is_empty()
        || f.mods.iter().any(|m| m.name == "ExtraPoints" || m.name == "PassivePointsToWeaponSetPoints")
        || !f.from_nothing.is_empty()
        || f.alternate_class_start.is_some()
}

impl Plan<'_> {
    /// The edited evaluation options and Full DPS selection.
    pub(super) fn options(&self, snap: &BaseSnapshot) -> (Phase2Options, FullDpsSelection) {
        let mut opts = snap.opts.clone();
        if let Some(m) = self.main {
            opts.main_socket_group = Some(m);
        }
        for (k, v) in &self.overrides_cfg {
            opts.build.overrides.values.insert(k.clone(), v.clone());
        }
        opts.build.overrides.extra_custom_lines.extend(self.custom_lines.iter().cloned());
        (opts, self.selection.clone().unwrap_or_else(|| snap.fulldps_sel.clone()))
    }

    /// Clone of the snapshot's BuildDoc with every non-tree edit applied (edited items get new
    /// ids, so the snapshot's parsed item table stays valid for it).
    pub(super) fn edited_doc(&self, eng: &Engine<'_>, snap: &BaseSnapshot) -> BuildDoc {
        let mut doc = snap.doc.clone();
        let mut next = self.next_id;
        let mut resolve = false;
        let set_index = doc.item_sets.iter().position(|s| s.id == doc.selection.active_item_set).unwrap_or(0);
        let put = |doc: &mut BuildDoc, slot: &str, item: Item| {
            let id = item.id;
            doc.items.insert(id, item);
            if doc.item_sets.is_empty() {
                doc.item_sets.push(pob2_model::ItemSet { id: doc.selection.active_item_set.max(1), title: None, use_second_weapon_set: false, slots: Vec::new(), rune_slots: Vec::new(), xml_extra: Default::default() });
            }
            let last = doc.item_sets.len() - 1;
            let set = &mut doc.item_sets[set_index.min(last)];
            match set.slots.iter_mut().find(|s| s.name == slot) {
                Some(s) => s.item_id = id,
                None => set.slots.push(pob2_model::ItemSlot { name: slot.to_string(), item_id: id, xml_extra: Default::default() }),
            }
        };
        let put_squire = |doc: &mut BuildDoc, sq_slot: &str, item: Item| {
            let id = item.id;
            doc.items.insert(id, item);
            let set = doc.ensure_squire_item_set();
            match set.slots.iter_mut().find(|s| s.name == sq_slot) {
                Some(s) => s.item_id = id,
                None => set.slots.push(pob2_model::ItemSlot { name: sq_slot.to_string(), item_id: id, xml_extra: Default::default() }),
            }
        };
        let skill_set = doc.skill_sets.iter().position(|s| s.id == doc.selection.active_skill_set).unwrap_or(0);
        for e in self.edits {
            match e {
                OverlayEdit::ReplaceItem { slot, raw } => {
                    let item = parse_replacement_item(eng.game, next, raw);
                    next += 1;
                    if let Some(sq_slot) = crate::squire::strip_squire_slot(slot) {
                        put_squire(&mut doc, sq_slot, item);
                    } else {
                        let drops = offhand_drops(eng, snap, slot, &item);
                        put(&mut doc, slot, item);
                        if let Some(set) = doc.item_sets.get_mut(set_index) {
                            set.slots.retain(|s| !drops.contains(&s.name));
                        }
                    }
                }
                OverlayEdit::RemoveItem { slot } => {
                    if let Some(sq_slot) = crate::squire::strip_squire_slot(slot) {
                        let set = doc.ensure_squire_item_set();
                        set.slots.retain(|s| s.name != sq_slot);
                    } else if let Some(node) = slot.strip_prefix("Jewel ").and_then(|s| s.parse::<u32>().ok()) {
                        doc.passives.jewel_sockets.remove(&node);
                        if let Some(set) = doc.item_sets.get_mut(set_index) {
                            set.slots.retain(|s| s.name != *slot);
                        }
                    } else if let Some(set) = doc.item_sets.get_mut(set_index) {
                        set.slots.retain(|s| s.name != *slot);
                    }
                }
                OverlayEdit::ReplaceRune { slot, socket, rune } => {
                    if let Some(sq_slot) = crate::squire::strip_squire_slot(slot) {
                        if let Some((_, it)) = squire_slot_item(&doc, sq_slot) {
                            if let Ok(mut it) = crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }) {
                                it.id = next;
                                next += 1;
                                put_squire(&mut doc, sq_slot, it);
                            }
                        }
                    } else if let Some((_, it)) = slot_item(&doc, slot) {
                        if let Ok(mut it) = crate::item::edit_item(it, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }) {
                            it.id = next;
                            next += 1;
                            put(&mut doc, slot, it);
                        }
                    }
                }
                OverlayEdit::GrantPassive { node } => {
                    if let Some((_, it)) = slot_item(&doc, "Amulet") {
                        let g = &eng.tree.ctx.graph;
                        let name = g.index(*node).map(|i| g.node(i).name.clone()).unwrap_or_default();
                        let mut it = it.clone();
                        it.id = next;
                        next += 1;
                        it.raw = None;
                        let line = format!("Allocates {name}");
                        match it.mods.iter_mut().find(|m| m.section == ModSection::Enchant) {
                            Some(m) => *m = ModLine::new(ModSection::Enchant, line),
                            None => it.mods.insert(0, ModLine::new(ModSection::Enchant, line)),
                        }
                        it.anoints = vec![pob2_model::NodeRef { name, hash: Some(*node), res: pob2_model::Res::Resolved }];
                        put(&mut doc, "Amulet", it);
                    }
                }
                OverlayEdit::ToggleFlask { slot } | OverlayEdit::ToggleCharm { slot } => {
                    if let Some(s) = doc.item_sets.get_mut(set_index).and_then(|set| set.slots.iter_mut().find(|s| s.name == *slot)) {
                        let on = s.xml_extra.get("active").is_some_and(|v| v == "true");
                        s.xml_extra.insert("active".into(), (!on).to_string());
                    }
                }
                OverlayEdit::SetGem { group, index, gem, level, quality, enabled } => {
                    if let Some(x) = doc.skill_sets.get_mut(skill_set).and_then(|s| s.groups.get_mut(*group as usize - 1)).and_then(|g| g.gems.get_mut(*index as usize - 1)) {
                        if let Some(name) = gem.as_deref().filter(|s| !s.trim().is_empty()) {
                            x.name_spec = name.trim().to_string();
                            x.gem_id = eng.cat.gem_for_display_name(name.trim()).map(|f| f.id.clone());
                            x.variant_id = None;
                            x.skill_id = None;
                            x.resolved_gem = None;
                            x.res = pob2_model::Res::Unchecked;
                            resolve = true;
                        }
                        if let Some(l) = level {
                            x.level = *l;
                        }
                        if let Some(q) = quality {
                            x.quality = *q;
                        }
                        if let Some(on) = enabled {
                            x.enabled = *on;
                        }
                    }
                }
                OverlayEdit::AddSupport { group, gem, level } => {
                    let found = eng.cat.support_for_display_name(gem.trim());
                    let lvl = level.unwrap_or_else(|| found.map_or(20, |g| g.natural_max_level.max(1)));
                    if let Some(g) = doc.skill_sets.get_mut(skill_set).and_then(|s| s.groups.get_mut(*group as usize - 1)) {
                        let mut x = new_support(gem.trim(), lvl);
                        x.gem_id = found.map(|f| f.id.clone());
                        g.gems.push(x);
                        resolve = true;
                    }
                }
                OverlayEdit::SetMain { group } => {
                    doc.selection.main_socket_group = *group;
                    doc.selection.main_group_guessed = false;
                }
                _ => {}
            }
        }
        if resolve {
            let n = doc.diagnostics.len();
            pob2_model::resolve::resolve(&mut doc, eng.pack);
            doc.diagnostics.truncate(n);
        }
        doc
    }
}

/// A new support gem instance (enabled, quality 0).
fn new_support(name: &str, level: u32) -> pob2_model::GemInstance {
    pob2_model::GemInstance {
        name_spec: name.to_string(),
        gem_id: None,
        variant_id: None,
        skill_id: None,
        resolved_gem: None,
        res: pob2_model::Res::Unchecked,
        support: true,
        level,
        quality: 0,
        enabled: true,
        enable_global1: true,
        enable_global2: true,
        count: 1,
        corrupted: false,
        corrupt_level: None,
        skill_minion: None,
        minion_res: pob2_model::Res::Unchecked,
        reservation: None,
        xml_extra: Default::default(),
    }
}
