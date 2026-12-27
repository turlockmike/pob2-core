//! Equipment state for one weapon set (docs/specs/CAP-05 §5 `equipment_state`, §6.1, §6.3,
//! §6.4), a port of the item part of PoB2 `calcs.initEnv`: slot order, weapon-set skip and
//! ` Swap` stripping, the `Ring 3` gate, jewel sockets, item disablers, flask / charm
//! collection, augment counters and limits, item counters and conditions, registered
//! special-item hooks (Kalandra's Touch, Necromantic Talisman, The Iron Mass, Focus effect),
//! Spirit / charm-slot contributions and hypothetical overlays (replace an item or augment,
//! toggle a flask or charm) that never mutate the BuildDoc.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::{BuildDoc, Item, Rarity};
use pob2_mods::{Mod, ModDB, ModKind, ModParser, ModValue, QueryConfig, TagKind};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::item::{parse_item, scale_mods, GrantedSkill, ParsedItem, ResolvedItem};
use crate::tree::{query_relevant, TreeInput};
use crate::CAP05;

/// Fixed slot order (`itemsTab.orderedSlots` for the equipment slots).
pub const SLOT_ORDER: [&str; 22] = [
    "Weapon 1", "Weapon 2", "Weapon 1 Swap", "Weapon 2 Swap", "Helmet", "Body Armour", "Gloves", "Boots", "Amulet", "Ring 1", "Ring 2", "Ring 3", "Belt",
    "Charm 1", "Charm 2", "Charm 3", "Flask 1", "Flask 2", "Arm 1", "Arm 2", "Leg 1", "Leg 2",
];

/// Every stat `equipment_state` reads from the tree / config mod lists: the flag DBs hold only
/// these (plus the `Condition:` / `Multiplier:` mods their tags may read).
const QUERIED_STATS: [&str; 13] = [
    "AdditionalRingSlot", "GiantsBlood", "InstrumentsOfPower", "LordOfTheWilds", "CanUseBonded", "SocketRunesOnCharacter", "CannotGainSpiritFromEquipment", "CanNotUseHelm", "CanNotUseBody", "CanNotUseOtherRings", "EffectOfBonusesFromFocus",
    "EffectOfBonusesFromWand", "WildwoodEmpowermentsFromCharms",
];

/// Item hooks the engine implements natively (CAP-05 §6.4).
pub const REGISTERED_HOOKS: [&str; 4] = ["Kalandra's Touch", "Necromantic Talisman", "The Iron Mass", "Focus"];

/// Per-query equipment overlays (CAP-05 §5 swap operations, oracle `override.*`).
#[derive(Debug, Clone, Default)]
pub struct EquipOverrides {
    /// `override.repSlotName` / `repItem`.
    pub replace_item: Option<(String, Item)>,
    /// `(slot, socket index, augment)` — rune replacement on the slot's item.
    pub replace_rune: Option<(String, usize, String)>,
    /// `override.repRune` on a character rune slot.
    pub replace_character_rune: Option<(String, String)>,
    pub toggle_flask: Vec<String>,
    pub toggle_charm: Vec<String>,
}

/// Inputs of `equipment_state` besides the BuildDoc and tree.
#[derive(Debug, Clone, Default)]
pub struct EquipmentOptions {
    /// Active weapon set (1 or 2).
    pub weapon_set: u8,
    /// Optional item quality cap (PoE2 `1.0.0` enforces 50%).
    pub quality_cap: Option<f64>,
    pub overrides: EquipOverrides,
}

/// One equipped slot in the env (`env.player.itemList`, flasks and charms included).
#[derive(Debug, Clone)]
pub struct EquippedSlot {
    /// Env slot name (` Swap` stripped for the active set II).
    pub slot: String,
    /// BuildDoc slot name.
    pub source_slot: String,
    pub slot_num: Option<u32>,
    pub item: ResolvedItem,
    pub parsed: Arc<ParsedItem>,
    /// Flask / charm activation.
    pub active: bool,
    /// Effect scale applied to the item's mods (jewel socket effects).
    pub scale: f64,
}

/// One requirement row (`env.requirementsTableItems`).
#[derive(Debug, Clone, PartialEq)]
pub struct RequirementRow {
    pub slot: String,
    pub item: String,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
}

/// CAP-05 `EquipmentState`.
#[derive(Debug, Clone, Default)]
pub struct EquipmentState {
    pub weapon_set: u8,
    /// `env.player.itemList` (non-flask, non-charm items).
    pub items: Vec<EquippedSlot>,
    pub flasks: Vec<EquippedSlot>,
    pub charms: Vec<EquippedSlot>,
    /// `env.itemModDB` mods.
    pub item_mods: Vec<Mod>,
    pub multipliers: BTreeMap<String, f64>,
    pub conditions: BTreeMap<String, bool>,
    /// Mods `initEnv` adds straight to `env.modDB` (`CharmLimit`, item Spirit).
    pub player_mods: Vec<Mod>,
    /// Necromantic Talisman amulet mods (minion-side, CAP-07).
    pub talisman_mods: Vec<Mod>,
    /// The Iron Mass weapon mods (minion-side, CAP-07).
    pub iron_mass_mods: Vec<Mod>,
    pub requirements: Vec<RequirementRow>,
    /// Granted skills of every slot, including the inactive weapon set.
    pub granted_skills: Vec<(String, GrantedSkill)>,
    pub can_use_bonded: bool,
    /// Flags read from the tree mod list.
    pub tree_flags: BTreeMap<String, bool>,
    /// Pre-resolved Summon Squire gear (from `doc.squire_item_set()` via the shared item pipeline).
    pub squire_gear: Option<crate::squire::SquireGear>,
    pub diagnostics: Vec<Diagnostic>,
}

impl EquipmentState {
    /// Equipped item by env slot name.
    pub fn item(&self, slot: &str) -> Option<&ResolvedItem> {
        self.items.iter().find(|s| s.slot == slot).map(|s| &s.item)
    }

    /// Equipped slot entry by env slot name.
    pub fn slot(&self, slot: &str) -> Option<&EquippedSlot> {
        self.items.iter().find(|s| s.slot == slot)
    }

    /// Active flasks in slot order.
    pub fn active_flasks(&self) -> impl Iterator<Item = &EquippedSlot> {
        self.flasks.iter().filter(|f| f.active)
    }

    /// Active charms in slot order.
    pub fn active_charms(&self) -> impl Iterator<Item = &EquippedSlot> {
        self.charms.iter().filter(|c| c.active)
    }
}

/// Slot number of a slot name (`slot.slotNum`): trailing digit for weapons, rings, flasks,
/// charms and limbs, the node id for `Jewel <id>`, else `None`.
pub fn slot_num(slot: &str) -> Option<u32> {
    if let Some(id) = slot.strip_prefix("Jewel ") {
        return id.parse().ok();
    }
    let core = slot.trim_end_matches(" Swap");
    if ["Weapon ", "Ring ", "Flask ", "Charm ", "Arm ", "Leg "].iter().any(|p| core.starts_with(p)) {
        return core.rsplit(' ').next().and_then(|d| d.parse().ok());
    }
    None
}

/// Weapon set of a slot (`slot.weaponSet`): 1 for `Weapon 1|2`, 2 for the swap slots.
pub fn slot_weapon_set(slot: &str) -> Option<u8> {
    if slot.starts_with("Weapon ") {
        Some(if slot.ends_with(" Swap") { 2 } else { 1 })
    } else {
        None
    }
}

/// `validate_slot(item, slot)`: the item's base may be equipped in the slot.
#[allow(clippy::result_large_err)]
pub fn validate_slot(game: &GameData, item: &Item, slot: &str) -> Result<(), Diagnostic> {
    let bad = |m: String| Diagnostic::error("item.slot_invalid", CAP05, slot, m);
    let Some(base) = game.base(&item.base_name) else { return Err(bad(format!("unknown base {:?}", item.base_name))) };
    let t = base.item_type.as_str();
    let core = slot.trim_end_matches(" Swap");
    let ok = match core {
        "Weapon 1" => base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff"),
        "Weapon 2" => base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff" | "Focus" | "Quiver") || crate::item::is_shield_type(t),
        "Ring 1" | "Ring 2" | "Ring 3" => t == "Ring",
        "Flask 1" | "Flask 2" => t == "Flask",
        "Charm 1" | "Charm 2" | "Charm 3" => t == "Charm",
        s if s.starts_with("Jewel") => t == "Jewel",
        s => s == t,
    };
    if ok {
        Ok(())
    } else {
        Err(bad(format!("{} ({t}) cannot be equipped in {slot}", item.display_name())))
    }
}

/// Mod copy with a new source label (`modLib.setSource`).
fn with_source(m: &Mod, source: &str) -> Mod {
    let mut m = m.clone();
    m.source_label = Some(source.to_string());
    m
}

/// `ScaleAddList(list, scale)` into `out`.
fn scale_add_list(out: &mut Vec<Mod>, list: &[Mod], scale: f64) {
    if scale == 1.0 {
        out.extend(list.iter().cloned());
    } else {
        out.extend(scale_mods(list, scale));
    }
}

/// Mods with a `SocketedIn` tag are filtered by several hooks.
fn has_socketed_in(m: &Mod) -> bool {
    m.tags.iter().any(|t| t.kind == Some(TagKind::SocketedIn))
}

/// `ModList:MergeMod`: numeric BASE/INC/MORE with equal params are summed into one entry.
fn merge_mod(list: &mut Vec<Mod>, m: Mod) {
    if matches!(m.kind, ModKind::Base | ModKind::Inc | ModKind::More) {
        if let Some(n) = m.number() {
            if let Some(e) = list.iter_mut().find(|e| e.name == m.name && e.kind == m.kind && e.flags == m.flags && e.keyword_flags == m.keyword_flags && e.tags == m.tags && e.number().is_some()) {
                e.value = ModValue::Number(e.number().unwrap_or(0.0) + n);
                return;
            }
        }
    }
    list.push(m);
}

/// Bump an item-DB multiplier.
fn bump(map: &mut BTreeMap<String, f64>, key: &str, by: f64) {
    *map.entry(key.to_string()).or_insert(0.0) += by;
}

/// Equipped item ids by slot: the active item set plus tree jewel sockets.
fn slot_items(doc: &BuildDoc) -> Vec<(String, u32, bool)> {
    let mut out = Vec::new();
    if let Some(set) = doc.active_item_set() {
        let mut ordered: Vec<&pob2_model::ItemSlot> = set.slots.iter().filter(|s| s.item_id != 0).collect();
        ordered.sort_by_key(|s| SLOT_ORDER.iter().position(|o| *o == s.name).unwrap_or(SLOT_ORDER.len()));
        for s in ordered {
            let active = s.xml_extra.get("active").is_some_and(|v| v == "true");
            out.push((s.name.clone(), s.item_id, active));
        }
    }
    for (node, item) in &doc.passives.jewel_sockets {
        if *item != 0 {
            out.push((format!("Jewel {node}"), *item, false));
        }
    }
    out
}

/// Slot-independent parse of every item a BuildDoc equips (CAP-05 §4, §10.6): built once per
/// BuildDoc revision and shared by every `equipment_state_parsed` query, so a query (or an
/// overlay) never re-parses an unchanged item. A failed parse keeps its diagnostic, reported
/// when the slot is resolved.
#[derive(Debug, Clone, Default)]
pub struct ParsedItemTable {
    items: BTreeMap<u32, Result<Arc<ParsedItem>, Diagnostic>>,
}

impl ParsedItemTable {
    /// Parse result of item `id`, if the table holds it.
    pub fn get(&self, id: u32) -> Option<&Result<Arc<ParsedItem>, Diagnostic>> {
        self.items.get(&id)
    }

    /// Number of parsed items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// `true` when no item is parsed.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Parse every item equipped by the active item set and the tree jewel sockets once.
pub fn parse_build_items(game: &GameData, parser: &ModParser, doc: &BuildDoc) -> ParsedItemTable {
    let mut table = ParsedItemTable::default();
    let level = doc.character.level;
    for (_, item_id, _) in slot_items(doc) {
        if table.items.contains_key(&item_id) {
            continue;
        }
        if let Some(item) = doc.items.get(&item_id) {
            table.items.insert(item_id, parse_item(game, parser, item, level).map(Arc::new));
        }
    }
    table
}

/// The BuildDoc-wide inputs every equipment query and overlay shares.
#[derive(Debug, Clone, Copy)]
pub struct EquipContext<'a> {
    pub game: &'a GameData,
    pub parser: &'a ModParser,
    pub doc: &'a BuildDoc,
    /// `parse_build_items(game, parser, doc)` for this BuildDoc revision.
    pub items: &'a ParsedItemTable,
    pub tree: &'a TreeInput,
    pub config: &'a ConfigContext,
}

impl EquipContext<'_> {
    /// `equipment_state_parsed` with these inputs.
    pub fn state(&self, opts: &EquipmentOptions) -> EquipmentState {
        equipment_state_parsed(self.game, self.parser, self.doc, self.items, self.tree, self.config, opts)
    }
}

/// One slot kept by pass 1 of `equipment_state_parsed`.
#[derive(Debug, Clone)]
struct ChosenSlot {
    /// Env slot name (` Swap` stripped for the active set II).
    env_slot: String,
    /// BuildDoc slot name.
    source_slot: String,
    slot_num: Option<u32>,
    parsed: Arc<ParsedItem>,
    active: bool,
}

/// CAP-05 §5 `equipment_state`: parse the BuildDoc's items, then resolve every slot for the
/// active weapon set (`parse_build_items` + `equipment_state_parsed`).
pub fn equipment_state(game: &GameData, parser: &ModParser, doc: &BuildDoc, tree: &TreeInput, config: &ConfigContext, opts: &EquipmentOptions) -> EquipmentState {
    let table = parse_build_items(game, parser, doc);
    equipment_state_parsed(game, parser, doc, &table, tree, config, opts)
}

/// CAP-05 §5 `equipment_state` over a pre-parsed item table: resolve every slot for the active
/// weapon set. Only an overlay's replaced or rune-edited item is parsed here; an item missing
/// from `items` (a stale table) is parsed on the spot.
#[allow(clippy::too_many_arguments)]
pub fn equipment_state_parsed(game: &GameData, parser: &ModParser, doc: &BuildDoc, items: &ParsedItemTable, tree: &TreeInput, config: &ConfigContext, opts: &EquipmentOptions) -> EquipmentState {
    let mut st = EquipmentState { weapon_set: opts.weapon_set.max(1), ..Default::default() };
    let level = doc.character.level;
    // A traced DB (tree mods): a what-if snapshot records the item setup's reads (CAP-09 §6.2).
    let tree_db = tree.flag_db_for(&QUERIED_STATS);
    debug_assert!(tree_db.is_traced());
    // Config flags: a DB only when a config mod carries one of the queried stats (otherwise
    // every flag query on it is false).
    let cfg_db = config.player_mods.iter().any(|m| QUERIED_STATS.contains(&m.name.as_str())).then(|| {
        let mut db = ModDB::new();
        db.add_list(config.player_mods.iter().filter(|m| query_relevant(m, &QUERIED_STATS)).cloned());
        db
    });
    let flag = |name: &str| tree.flag(&tree_db, name) || cfg_db.as_ref().is_some_and(|db| db.flag(&QueryConfig::new(), &[name]));
    for f in ["AdditionalRingSlot", "GiantsBlood", "InstrumentsOfPower", "LordOfTheWilds", "CanUseBonded", "SocketRunesOnCharacter", "CannotGainSpiritFromEquipment"] {
        st.tree_flags.insert(f.to_string(), flag(f));
    }
    st.can_use_bonded = tree.flag(&tree_db, "CanUseBonded");
    let no_spirit = tree.flag(&tree_db, "CannotGainSpiritFromEquipment");
    let mut augment_counts: BTreeMap<String, u32> = BTreeMap::new();

    // Character rune slots (GGG Chakra inventory).
    if st.tree_flags["SocketRunesOnCharacter"] {
        if let Some(set) = doc.active_item_set() {
            for rs in &set.rune_slots {
                let name = match &opts.overrides.replace_character_rune {
                    Some((slot, rune)) if *slot == rs.slot => rune.clone(),
                    _ => rs.rune.clone(),
                };
                if name == "None" || name.is_empty() {
                    continue;
                }
                *augment_counts.entry(name.clone()).or_insert(0) += 1;
                let entry = game.rune(&name).and_then(|m| m.iter().find(|(k, _)| k.contains("chakra") || k.contains("character")).map(|(_, v)| v));
                match entry {
                    Some(e) => {
                        for l in &e.lines {
                            let r = parser.parse(l);
                            if r.is_parsed() && r.extra.is_none() {
                                st.item_mods.extend(r.mods.iter().map(|m| with_source(m, &format!("Rune:{}", rs.slot))));
                            }
                        }
                    }
                    None => st.diagnostics.push(Diagnostic::warning("item.unknown_rune_for_slot", CAP05, &rs.slot, format!("augment {name:?} has no character-slot entry"))),
                }
            }
        }
    }

    // Pass 1: resolve the item of every slot, collect granted skills, skip per rules.
    let ignore_limits = config.flag("ignoreJewelLimits");
    let mut jewel_limits: BTreeMap<String, u32> = BTreeMap::new();
    let mut chosen: Vec<ChosenSlot> = Vec::new();
    for (source_slot, item_id, active) in slot_items(doc) {
        if source_slot == "Ring 3" && !st.tree_flags["AdditionalRingSlot"] {
            st.diagnostics.push(Diagnostic::info("item.ring3_inactive", CAP05, &source_slot, "Ring 3 is ignored without AdditionalRingSlot"));
            continue;
        }
        // `true` when the slot's item differs from the BuildDoc's (overlay): parsed here.
        let mut fresh = false;
        let mut item: Cow<'_, Item> = match &opts.overrides.replace_item {
            Some((slot, it)) if *slot == source_slot => {
                fresh = true;
                Cow::Borrowed(it)
            }
            _ => match doc.items.get(&item_id) {
                Some(it) => Cow::Borrowed(it),
                None => {
                    st.diagnostics.push(Diagnostic::warning("item.slot_invalid", CAP05, &source_slot, format!("item id {item_id} is not in the build")));
                    continue;
                }
            },
        };
        if let Some((slot, socket, rune)) = &opts.overrides.replace_rune {
            if *slot == source_slot {
                match crate::item::edit_item(&item, &crate::item::ItemEdit::SetRune { socket: *socket, rune: rune.clone() }) {
                    Ok(e) => {
                        item = Cow::Owned(e);
                        fresh = true;
                    }
                    Err(d) => st.diagnostics.push(d),
                }
            }
        }
        // Off-hand compatibility when an overlay puts a two-hander in Weapon 1.
        if let Some((rep_slot, rep)) = &opts.overrides.replace_item {
            let rep_base = game.base(&rep.base_name);
            let two_hand = rep_base.is_some_and(|b| game.weapon_types.get(&b.item_type).is_some_and(|w| !w.one_hand));
            if two_hand && rep_slot.starts_with("Weapon 1") && source_slot.starts_with("Weapon 2") {
                let rt = rep_base.map(|b| b.item_type.as_str()).unwrap_or("");
                let off = game.base(&item.base_name).map(|b| b.item_type.as_str()).unwrap_or("");
                let allowed = (st.tree_flags["LordOfTheWilds"] && rt == "Talisman" && off == "Sceptre" && !item.rarity.is_unique())
                    || (st.tree_flags["InstrumentsOfPower"] && rt == "Staff" && off == "Focus")
                    || (st.tree_flags["GiantsBlood"] && off != "Quiver" && matches!(rt, "Two Hand Sword" | "Two Hand Axe" | "Two Hand Mace"))
                    || (rt == "Bow" && off == "Quiver");
                if !allowed {
                    st.diagnostics.push(Diagnostic::warning("item.offhand_blocked", CAP05, &source_slot, "off-hand dropped: incompatible with the two-handed weapon in Weapon 1"));
                    continue;
                }
            }
        }
        let parsed = match (fresh, items.get(item_id)) {
            (false, Some(Ok(p))) => Arc::clone(p),
            (false, Some(Err(d))) => {
                st.diagnostics.push(d.clone());
                continue;
            }
            _ => match parse_item(game, parser, &item, level) {
                Ok(p) => Arc::new(p),
                Err(d) => {
                    st.diagnostics.push(d);
                    continue;
                }
            },
        };
        for gs in &parsed.granted_skills {
            st.granted_skills.push((source_slot.clone(), gs.clone()));
        }
        if let Some(ws) = slot_weapon_set(&source_slot) {
            if ws != st.weapon_set {
                continue;
            }
        }
        let env_slot = if st.weapon_set == 2 { source_slot.replace(" Swap", "") } else { source_slot.clone() };
        if let Some(node) = env_slot.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok()) {
            if !tree.is_allocated(node) {
                st.diagnostics.push(Diagnostic::info("item.jewel_socket_unavailable", CAP05, &env_slot, "jewel socket node is not allocated"));
                continue;
            }
            if let (Some(limit), false) = (parsed.limit, ignore_limits) {
                let key = if parsed.base.sub_type.as_deref() == Some("Timeless") { "Historic".to_string() } else { parsed.title.clone().unwrap_or_default() };
                let n = jewel_limits.entry(key.clone()).or_insert(0);
                if *n >= limit {
                    st.diagnostics.push(Diagnostic::warning("item.jewel_limit_exceeded", CAP05, &env_slot, format!("jewel limit {limit} for {key:?} exceeded; jewel disabled")));
                    continue;
                }
                *n += 1;
            }
        }
        let num = slot_num(&source_slot);
        chosen.push(ChosenSlot { env_slot, source_slot, slot_num: num, parsed, active });
    }
    // Off-hand sanity for the saved build: reported, kept (the oracle keeps it).
    let two_hander = chosen.iter().find(|c| c.env_slot == "Weapon 1").and_then(|c| game.weapon_types.get(&c.parsed.base.item_type)).is_some_and(|w| !w.one_hand);
    if two_hander && chosen.iter().any(|c| c.env_slot == "Weapon 2") {
        st.diagnostics.push(Diagnostic::info("item.offhand_blocked", CAP05, "Weapon 2", "off-hand equipped with a two-handed weapon; kept as the oracle does for saved builds"));
    }
    // Every chosen slot's item resolved once (pure in `parsed`, slot number and bonded state);
    // kept index-aligned with `chosen`.
    let mut resolved: Vec<ResolvedItem> = chosen.iter().map(|c| c.parsed.resolve_with_cap(c.slot_num, st.can_use_bonded, opts.quality_cap)).collect();

    // Item disablers (`CanNotUseHelm`, `CanNotUseBody` / The Bringer of Rain,
    // `CanNotUseOtherRings` / Thief's Torment, and general `DisablesItem` tags).
    if !config.flag("ignoreItemDisablers") {
        let mut disablers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut disabled: BTreeMap<String, String> = BTreeMap::new();
        let mut forced_disabled: Vec<String> = Vec::new();
        let add_disabler = |src: &str, target: String, disablers: &mut BTreeMap<String, Vec<String>>, disabled: &mut BTreeMap<String, String>| {
            if target.is_empty() || target == src {
                return;
            }
            let entry = disablers.entry(src.to_string()).or_default();
            if !entry.contains(&target) {
                entry.push(target.clone());
            }
            disabled.entry(target).or_insert_with(|| src.to_string());
        };
        if flag("CanNotUseHelm") {
            forced_disabled.push("Helmet".into());
        }
        if flag("CanNotUseBody") {
            forced_disabled.push("Body Armour".into());
        }
        if flag("CanNotUseOtherRings") {
            for rslot in ["Ring 2", "Ring 3"] {
                forced_disabled.push(rslot.into());
            }
        }
        for (ChosenSlot { env_slot: slot, slot_num: snum, .. }, r) in chosen.iter().zip(&resolved) {
            for m in &r.mods {
                // Respect `SlotNumber` tag so slot-specific disablers (e.g. Ring 1 vs Ring 2)
                // only fire when equipped in that slot number.
                if let Some(sn_tag) = m.tags.iter().find(|t| t.kind == Some(TagKind::SlotNumber)) {
                    if let Some(req_num) = sn_tag.num("num") {
                        if *snum != Some(req_num as u32) {
                            continue;
                        }
                    }
                }
                if m.name == "CanNotUseOtherRings" {
                    for rslot in ["Ring 1", "Ring 2", "Ring 3"] {
                        if rslot != slot.as_str() {
                            add_disabler(slot, rslot.to_string(), &mut disablers, &mut disabled);
                        }
                    }
                    continue;
                }
                if m.name == "CanNotUseBody" && !m.tags.iter().any(|t| t.kind == Some(TagKind::DisablesItem)) {
                    add_disabler(slot, "Body Armour".to_string(), &mut disablers, &mut disabled);
                    continue;
                }
                if let Some(t) = m.tags.iter().find(|t| t.kind == Some(TagKind::DisablesItem)) {
                    let target = t.str("slotName").unwrap_or("").to_string();
                    if let Some(ex) = t.str("excludeItemType") {
                        if chosen.iter().any(|c| c.env_slot == target && c.parsed.base.item_type == ex) {
                            continue;
                        }
                    }
                    add_disabler(slot, target, &mut disablers, &mut disabled);
                    // Thief's Torment (`CanNotUseRightRing`/`CanNotUseLeftRing`) also disables Ring 3
                    // when Ritualist's `AdditionalRingSlot` is active.
                    if matches!(m.name.as_str(), "CanNotUseRightRing" | "CanNotUseLeftRing") && slot.starts_with("Ring ") {
                        for rslot in ["Ring 1", "Ring 2", "Ring 3"] {
                            if rslot != slot.as_str() {
                                add_disabler(slot, rslot.to_string(), &mut disablers, &mut disabled);
                            }
                        }
                    }
                }
            }
        }
        let mut visited: BTreeMap<String, bool> = BTreeMap::new();
        let mut true_disabled: Vec<String> = forced_disabled;
        for start in disablers.keys() {
            if visited.contains_key(start) {
                continue;
            }
            let mut slot = start.clone();
            let mut chain = vec![slot.clone()];
            while let Some(prev) = disabled.get(&slot) {
                if chain.contains(prev) {
                    break;
                }
                slot = prev.clone();
                chain.push(slot.clone());
            }
            let mut queue = std::collections::VecDeque::new();
            queue.push_back(slot);
            while let Some(cur) = queue.pop_front() {
                if visited.insert(cur.clone(), true).is_some() {
                    continue;
                }
                if let Some(targets) = disablers.get(&cur) {
                    for next in targets {
                        if !true_disabled.contains(next) {
                            true_disabled.push(next.clone());
                        }
                        visited.insert(next.clone(), true);
                        if let Some(after) = disablers.get(next) {
                            for a in after {
                                if !visited.contains_key(a) {
                                    queue.push_back(a.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        for d in true_disabled {
            let had = chosen.iter().any(|c| c.env_slot == d);
            if had {
                st.diagnostics.push(Diagnostic::warning("item.disabled_by_item", CAP05, &d, "item disabled by another item's DisablesItem"));
            }
            while let Some(i) = chosen.iter().position(|c| c.env_slot == d) {
                chosen.remove(i);
                resolved.remove(i);
            }
        }
    }

    // Pass 2: flasks, charms and item mod merge.
    let mut life_flask_recovery: Option<f64> = None;
    let mut toggled_flasks = opts.overrides.toggle_flask.clone();
    let mut toggled_charms = opts.overrides.toggle_charm.clone();
    let talisman = tree.nodes.iter().any(|n| n.id == 39935 && n.name == "Necromantic Talisman");
    let focus_effect = {
        let inc = tree_db.sum(ModKind::Inc, &QueryConfig::new(), &["EffectOfBonusesFromFocus"]);
        let more = tree_db.more(&QueryConfig::new(), &["EffectOfBonusesFromFocus"]);
        (1.0 + inc / 100.0) * more
    };
    let wand_effect = {
        let q = QueryConfig::new();
        (1.0 + tree_db.sum(ModKind::Inc, &q, &["EffectOfBonusesFromWand"]) / 100.0) * tree_db.more(&q, &["EffectOfBonusesFromWand"])
    };
    for (ChosenSlot { env_slot: slot, source_slot, slot_num: num, parsed, active }, resolved) in chosen.iter().cloned().zip(resolved) {
        let item_type = parsed.base.item_type.clone();
        if item_type == "Flask" {
            let active = active ^ take(&mut toggled_flasks, &slot);
            if let Some(fd) = &resolved.flask_data {
                if parsed.base.sub_type.as_deref() == Some("Life") && fd.life_total > life_flask_recovery.unwrap_or(0.0) {
                    life_flask_recovery = Some(fd.life_total);
                }
                st.multipliers.insert(format!("{}{}MaxCharges", parsed.base.sub_type.clone().unwrap_or_default(), slot.replace(' ', "")), fd.charges_max);
            }
            st.flasks.push(EquippedSlot { slot, source_slot, slot_num: num, item: resolved, parsed, active, scale: 1.0 });
            continue;
        }
        if item_type == "Charm" {
            let active = active ^ take(&mut toggled_charms, &slot);
            st.charms.push(EquippedSlot { slot, source_slot, slot_num: num, item: resolved, parsed, active, scale: 1.0 });
            continue;
        }
        let mut scale = 1.0;
        let node = slot.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok());
        let mut add_source_slot_num = false;
        if let (Some(node), "Jewel") = (node, item_type.as_str()) {
            if let Some(inc) = tree.socketed_jewel_effect.get(&node) {
                add_source_slot_num = true;
                scale += inc / 100.0;
            }
        }
        let src_list: Cow<'_, [Mod]> = if no_spirit {
            Cow::Owned(resolved.mods.iter().filter(|m| !(m.name == "Spirit" && m.kind == ModKind::Base)).cloned().collect())
        } else {
            Cow::Borrowed(&resolved.mods)
        };
        let _ = add_source_slot_num;
        st.requirements.push(RequirementRow { slot: slot.clone(), item: resolved.name.clone(), str: resolved.requirements.str, dex: resolved.requirements.dex, int: resolved.requirements.int });
        // Augment counters.
        let mut socketed = 0.0;
        for r in resolved.runes.iter().take(resolved.socket_count) {
            if r == "None" || r.is_empty() {
                continue;
            }
            *augment_counts.entry(r.clone()).or_insert(0) += 1;
            socketed += 1.0;
            match game.rune_kind(r) {
                Some("Idol") => bump(&mut st.multipliers, "IdolsInEquipment", 1.0),
                Some(_) => bump(&mut st.multipliers, "NonIdolAugmentsInEquipment", 1.0),
                None => {}
            }
        }
        st.multipliers.insert(format!("RunesSocketedIn{slot}"), socketed);
        if item_type == "Jewel" && parsed.base.sub_type.as_deref() == Some("Abyss") {
            let cond = format!("Have{}", parsed.base_name.replace(' ', ""));
            if !st.conditions.get(&cond).copied().unwrap_or(false) {
                st.conditions.insert(cond, true);
                bump(&mut st.multipliers, "AbyssJewelType", 1.0);
            }
            bump(&mut st.multipliers, "AbyssJewel", 1.0);
            let r = match parsed.rarity {
                Rarity::Normal => "NormalAbyssJewels",
                Rarity::Magic => "MagicAbyssJewels",
                Rarity::Rare => "RareAbyssJewels",
                _ => "UniqueAbyssJewels",
            };
            bump(&mut st.multipliers, r, 1.0);
            bump(&mut st.multipliers, &parsed.base_name.replace(' ', ""), 1.0);
        }
        // Merge with registered hooks.
        if item_type == "Amulet" && talisman {
            scale_add_list(&mut st.talisman_mods, &src_list, scale);
        } else if slot == "Weapon 1" && resolved.name == "The Iron Mass, Gladius" {
            for (m, scaled) in src_list.iter().zip(scale_mods(&src_list, scale)) {
                if !has_socketed_in(m) {
                    st.iron_mass_mods.push(scaled.clone());
                }
                st.item_mods.push(scaled);
            }
        } else if item_type == "Wand" && wand_effect != 1.0 {
            let mut combined: Vec<Mod> = Vec::new();
            for m in src_list.iter() {
                merge_mod(&mut combined, m.clone());
            }
            st.item_mods.extend(scale_mods(&combined, scale * wand_effect));
        } else if item_type == "Focus" && focus_effect != 1.0 {
            let mut combined: Vec<Mod> = Vec::new();
            for m in src_list.iter() {
                merge_mod(&mut combined, m.clone());
            }
            let scaled = scale_mods(&combined, focus_effect - 1.0);
            for m in scaled {
                merge_mod(&mut combined, m);
            }
            st.item_mods.extend(combined);
        } else if resolved.name.contains("Kalandra's Touch") {
            let corrupted_key = if resolved.corrupted { ("CorruptedItem", -1.0) } else { ("NonCorruptedItem", 1.0) };
            bump(&mut st.multipliers, corrupted_key.0, corrupted_key.1);
            let other = match slot.as_str() {
                "Ring 1" => Some("Ring 2"),
                "Ring 2" => Some("Ring 1"),
                _ => None,
            };
            let other = other.and_then(|o| chosen.iter().find(|c| c.env_slot == o)).filter(|c| !c.parsed.name.contains("Kalandra's Touch"));
            if let Some(o) = other {
                let copied: Vec<Mod> = o.parsed.resolve_with_cap(num, st.can_use_bonded, opts.quality_cap).mods.iter().filter(|m| !has_socketed_in(m)).map(|m| with_source(m, &resolved.mod_source)).collect();
                st.item_mods.extend(scale_mods(&copied, scale));
                if resolved.corrupted {
                    bump(&mut st.multipliers, "CorruptedItem", 1.0);
                } else {
                    bump(&mut st.multipliers, "NonCorruptedItem", -1.0);
                }
            }
            let extra: Vec<Mod> = src_list.iter().filter(|m| m.name == "ExtraSkill").cloned().collect();
            st.item_mods.extend(scale_mods(&extra, scale));
        } else {
            if resolved.name.starts_with("The Adorned") {
                st.diagnostics.push(Diagnostic::warning("item.unsupported_hook", CAP05, &slot, "The Adorned corrupted-jewel effect scaling is not implemented"));
            }
            scale_add_list(&mut st.item_mods, &src_list, scale);
        }
        if let (Some(t), Some(_)) = (&resolved.title, &resolved.class_restriction) {
            st.conditions.insert(t.replace(' ', ""), true);
        }
        if let Some(cl) = resolved.charm_limit {
            st.item_mods.push(with_source(&Mod::num("CharmLimit", ModKind::Base, cl), &resolved.mod_source));
        }
        if let (Some(sv), false) = (resolved.spirit_value, no_spirit) {
            st.item_mods.push(with_source(&Mod::num("Spirit", ModKind::Base, sv), &resolved.mod_source));
        }
        if item_type != "Jewel" {
            let key = match resolved.rarity {
                Rarity::Unique | Rarity::Relic => "UniqueItem",
                Rarity::Rare => "RareItem",
                Rarity::Magic => "MagicItem",
                _ => "NormalItem",
            };
            bump(&mut st.multipliers, key, 1.0);
            st.conditions.insert(format!("{key}In{slot}"), true);
            bump(&mut st.multipliers, if resolved.corrupted { "CorruptedItem" } else { "NonCorruptedItem" }, 1.0);
            let t = item_type.replace(' ', "");
            let t = match t.find("Handed") {
                Some(p) => t[p + "Handed".len()..].to_string(),
                None => t,
            };
            bump(&mut st.multipliers, &format!("{t}Item"), 1.0);
        }
        st.diagnostics.extend(resolved.diagnostics.iter().cloned());
        st.items.push(EquippedSlot { slot, source_slot, slot_num: num, item: resolved, parsed, active: false, scale });
    }
    if let Some(l) = life_flask_recovery {
        st.multipliers.insert("LifeFlaskRecovery".into(), l);
    }
    for f in st.flasks.iter().chain(st.charms.iter()) {
        st.diagnostics.extend(f.item.diagnostics.iter().cloned());
    }
    for t in toggled_flasks.iter().chain(toggled_charms.iter()) {
        st.diagnostics.push(Diagnostic::warning("item.slot_invalid", CAP05, t, "toggle target holds no flask / charm"));
    }
    // Augment limits (`augmentLimitWarning`); mods are still applied.
    let mut limits: BTreeMap<String, (u32, f64, Vec<String>)> = BTreeMap::new();
    for (name, count) in &augment_counts {
        if let Some(e) = game.rune(name).and_then(|m| m.values().next()) {
            if let Some(max) = e.limit {
                // PoE2 1.0 `Limited to: 1` augments packed with the synthetic `"GenericLimit1"`
                // tag are limited per distinct augment name (e.g. Rabbit Idol + Greatwolf's Rune
                // of Willpower may both be socketed simultaneously), whereas real shared group
                // IDs (e.g. BondLimit) continue to share a single cap across members.
                let key = match e.limit_id.as_deref() {
                    Some("GenericLimit1") | None => name.clone(),
                    Some(shared) => shared.to_owned(),
                };
                let l = limits.entry(key).or_insert((0, max, Vec::new()));
                l.0 += count;
                l.2.push(name.clone());
            }
        }
    }
    for (key, (count, max, mut names)) in limits {
        if count as f64 > max {
            names.sort();
            st.diagnostics.push(
                Diagnostic::warning("item.augment_limit_exceeded", CAP05, &key, format!("You are exceeding augment limit with: {}", names.join(", ")))
                    .with_data(serde_json::json!({"count": count, "limit": max, "names": names})),
            );
        }
    }
    if doc.squire_item_set().is_some() {
        st.squire_gear = Some(crate::squire::extract_squire_gear_with_cap(game, Some(parser), Some(doc), opts.quality_cap));
    }
    let (tag_counts, inferred) = crate::affinity::item_tag_multipliers(&st.items);
    let reads_tags = |m: &Mod| m.tags.iter().any(|t| t.str("var").is_some_and(|v| v.starts_with("AffinityItem")));
    if !inferred.is_empty() && st.item_mods.iter().any(reads_tags) {
        st.diagnostics.push(Diagnostic::info(crate::affinity::INFERRED_TAGS, CAP05, &inferred.join(", "), "these items carry no modifier tags, so their Affinity count is an estimate from their wording"));
    }
    st.multipliers.extend(tag_counts);
    wildwood_empowerments(game, parser, &tree_db, &mut st);
    st
}

/// `Grants Wildwood Empowerment bonuses based on your Charms`: the client's bonus lines of every
/// equipped charm, by unique name or base type, each once.
fn wildwood_empowerments(game: &GameData, parser: &ModParser, tree_db: &ModDB<'_>, st: &mut EquipmentState) {
    let granted = st.item_mods.iter().any(|m| m.name == "WildwoodEmpowermentsFromCharms") || tree_db.flag(&QueryConfig::new(), &["WildwoodEmpowermentsFromCharms"]);
    if !granted {
        return;
    }
    let names: std::collections::BTreeSet<String> = st
        .charms
        .iter()
        .map(|c| match &c.item.title {
            Some(title) if c.item.rarity.is_unique() => title.to_lowercase(),
            _ => c.parsed.base_name.to_lowercase(),
        })
        .collect();
    for line in names.iter().filter_map(|n| game.charm_empowerments.get(n)).flatten() {
        let r = parser.parse(line);
        if r.is_parsed() && r.extra.is_none() {
            st.item_mods.extend(r.mods.iter().map(|m| with_source(m, "Wildwood Empowerment")));
        }
    }
}

/// Remove `slot` from a toggle list, returning whether it was present.
fn take(list: &mut Vec<String>, slot: &str) -> bool {
    match list.iter().position(|s| s == slot) {
        Some(i) => {
            list.remove(i);
            true
        }
        None => false,
    }
}

/// `replace_item(slot, item)` overlay: a new state, the base options untouched; only the
/// replacement item is parsed.
pub fn replace_item(ctx: &EquipContext<'_>, base: &EquipmentOptions, slot: &str, item: Item) -> EquipmentState {
    let mut o = base.clone();
    o.overrides.replace_item = Some((slot.to_string(), item));
    ctx.state(&o)
}

/// `replace_rune(slot, socket, augment)` overlay; only the edited item is parsed.
pub fn replace_rune(ctx: &EquipContext<'_>, base: &EquipmentOptions, slot: &str, socket: usize, augment: &str) -> EquipmentState {
    let mut o = base.clone();
    o.overrides.replace_rune = Some((slot.to_string(), socket, augment.to_string()));
    ctx.state(&o)
}

/// `toggle_flask(slot)` overlay.
pub fn toggle_flask(ctx: &EquipContext<'_>, base: &EquipmentOptions, slot: &str) -> EquipmentState {
    let mut o = base.clone();
    o.overrides.toggle_flask.push(slot.to_string());
    ctx.state(&o)
}

/// `toggle_charm(slot)` overlay.
pub fn toggle_charm(ctx: &EquipContext<'_>, base: &EquipmentOptions, slot: &str) -> EquipmentState {
    let mut o = base.clone();
    o.overrides.toggle_charm.push(slot.to_string());
    ctx.state(&o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_mods::Tag;

    #[test]
    fn slot_numbers_and_weapon_sets() {
        assert_eq!(slot_num("Weapon 1 Swap"), Some(1));
        assert_eq!(slot_num("Ring 3"), Some(3));
        assert_eq!(slot_num("Jewel 7960"), Some(7960));
        assert_eq!(slot_num("Helmet"), None);
        assert_eq!(slot_weapon_set("Weapon 2 Swap"), Some(2));
        assert_eq!(slot_weapon_set("Weapon 1"), Some(1));
        assert_eq!(slot_weapon_set("Belt"), None);
    }

    #[test]
    fn merge_and_scale_helpers() {
        let mut list = Vec::new();
        merge_mod(&mut list, Mod::num("Life", ModKind::Base, 10.0));
        merge_mod(&mut list, Mod::num("Life", ModKind::Base, 5.0));
        merge_mod(&mut list, Mod::num("Life", ModKind::Base, 5.0).tag(Tag::condition("X")));
        merge_mod(&mut list, Mod::flag("Y"));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].number(), Some(15.0));
        let mut out = Vec::new();
        scale_add_list(&mut out, &list[..1], 1.5);
        assert_eq!(out[0].number(), Some(22.0));
        assert!(has_socketed_in(&Mod::flag("Z").tag(Tag::new(TagKind::SocketedIn))));
        let mut m = BTreeMap::new();
        bump(&mut m, "A", 1.0);
        bump(&mut m, "A", 1.0);
        assert_eq!(m["A"], 2.0);
        let mut t = vec!["Flask 1".to_string()];
        assert!(take(&mut t, "Flask 1"));
        assert!(!take(&mut t, "Flask 1"));
        assert_eq!(with_source(&Mod::flag("Q"), "S").source_label.as_deref(), Some("S"));
        assert_eq!(REGISTERED_HOOKS.len(), 4);
    }
}
