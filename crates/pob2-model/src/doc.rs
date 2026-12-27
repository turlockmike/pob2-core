//! Canonical BuildDoc (CAP-02 §4): the one build representation every other capability reads.
//!
//! A `BuildDoc` is a plain value: no interior mutability, no references into the pack, and only
//! ordered collections (`Vec` in document order, `BTreeMap` keyed by id), so equal inputs give
//! equal documents and byte-identical serializations (C2). Every pack reference carries a
//! [`Res`] marker; anything unresolved also has a CAP-02 diagnostic in [`BuildDoc::diagnostics`].

use pob2_data::Diagnostic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// BuildDoc schema version.
pub const BUILD_DOC_SCHEMA: u32 = 1;

/// Input format a document was imported from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormat {
    /// PoB2 XML (`<PathOfBuilding2>`).
    Xml,
    /// PoB2 share code (base64url + zlib of PoB2 XML).
    Code,
    /// GGG Character API JSON.
    GggJson,
    /// GGG in-game Build Planner `.build` JSON (passive string ids + skill/support gem ids).
    GggBuild,
}

impl SourceFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceFormat::Xml => "xml",
            SourceFormat::Code => "code",
            SourceFormat::GggJson => "ggg_json",
            SourceFormat::GggBuild => "ggg_build",
        }
    }
}

/// Resolution status of one pack reference (CAP-02 §4 invariant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Res {
    /// Not checked against a pack (imported without one).
    #[default]
    Unchecked,
    /// Found in the Data Pack.
    Resolved,
    /// Not found; a diagnostic names it.
    Unresolved,
}

impl Res {
    pub fn from_bool(found: bool) -> Res {
        if found {
            Res::Resolved
        } else {
            Res::Unresolved
        }
    }
}

/// Unrecognised or not-yet-typed XML attributes kept for export (name → value).
pub type XmlAttrs = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildDoc {
    pub schema: u32,
    pub source: SourceFormat,
    /// Game version (`1.0.1`) when the input states it.
    pub game_version: Option<String>,
    /// Passive tree version (`1_0`).
    pub tree_version: String,
    pub character: Character,
    pub passives: Passives,
    /// Item table keyed by stable item id.
    pub items: BTreeMap<u32, Item>,
    pub item_sets: Vec<ItemSet>,
    pub skill_sets: Vec<SkillSet>,
    /// Spectre metadata ids available to the build (XML `Build/Spectre@id`, GGG spectre gems).
    pub spectres: Vec<String>,
    /// Beast companion ids (XML `Build/BeastCompanion@id`).
    pub beasts: Vec<String>,
    pub config: Config,
    pub selection: Selection,
    pub passthrough: Passthrough,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Character {
    /// Class name (`Witch`).
    pub class: String,
    pub class_res: Res,
    /// Ascendancy display name (`Lich`); `None` = no ascendancy.
    pub ascendancy: Option<String>,
    pub ascendancy_res: Res,
    /// Secondary ascendancy name, when the input names one.
    pub secondary_ascendancy: Option<String>,
    pub level: u32,
    /// PoB `characterLevelAutoMode`.
    pub level_auto: bool,
    pub name: Option<String>,
    pub league: Option<String>,
    pub realm: Option<String>,
    /// Raw GGG class string (`Witch3`).
    pub ggg_class: Option<String>,
    /// PoB `Build@targetVersion`.
    pub target_version: Option<String>,
    /// Remaining `Build` attributes (viewMode, ...).
    pub xml_extra: XmlAttrs,
}

/// Weapon-set binding of an allocated node (0 = both, 1/2 = weapon set).
pub type WeaponSet = u8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllocNode {
    pub weapon_set: WeaponSet,
    pub res: Res,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Attribute {
    Str,
    Dex,
    Int,
}

impl Attribute {
    /// GGG `skill_overrides[].name` / tree attribute option name.
    pub fn from_name(name: &str) -> Option<Attribute> {
        match name {
            "Strength" => Some(Attribute::Str),
            "Dexterity" => Some(Attribute::Dex),
            "Intelligence" => Some(Attribute::Int),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Attribute::Str => "Strength",
            Attribute::Dex => "Dexterity",
            Attribute::Int => "Intelligence",
        }
    }
}

/// GGG `jewel_data` entry: socket type / radius hint for a jewel slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JewelHint {
    pub kind: Option<String>,
    pub radius: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Passives {
    /// PoB `Spec@title`.
    pub title: Option<String>,
    /// PoB class id (= tree class `integerId`).
    pub class_id: Option<u32>,
    /// 1-based ascendancy index within the class (0 = none).
    pub ascend_class_id: Option<u32>,
    pub secondary_ascend_class_id: Option<u32>,
    /// Ascendancy `internalId` (`Witch3`), PoB `Spec@ascendancyInternalId`.
    pub ascendancy_internal_id: Option<String>,
    /// Allocated nodes by hash.
    pub nodes: BTreeMap<u32, AllocNode>,
    /// Attribute choice per attribute node.
    pub attribute_choices: BTreeMap<u32, Attribute>,
    /// Non-attribute node overrides (switchable-node choice by option name).
    pub node_overrides: BTreeMap<u32, String>,
    /// Mastery node → effect id.
    pub mastery_effects: BTreeMap<u32, u32>,
    /// Jewel socket node → item id.
    pub jewel_sockets: BTreeMap<u32, u32>,
    /// GGG `jewel_data`, keyed by jewel slot index.
    pub jewel_hints: BTreeMap<u32, JewelHint>,
    pub xml_extra: XmlAttrs,
}

impl Passives {
    pub fn allocated_count(&self) -> usize {
        self.nodes.len()
    }
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Rarity {
    Normal,
    Magic,
    Rare,
    Unique,
    Relic,
}

impl Rarity {
    pub fn as_str(self) -> &'static str {
        match self {
            Rarity::Normal => "NORMAL",
            Rarity::Magic => "MAGIC",
            Rarity::Rare => "RARE",
            Rarity::Unique => "UNIQUE",
            Rarity::Relic => "RELIC",
        }
    }
    pub fn parse(s: &str) -> Option<Rarity> {
        match s.trim().to_ascii_uppercase().as_str() {
            "NORMAL" => Some(Rarity::Normal),
            "MAGIC" => Some(Rarity::Magic),
            "RARE" => Some(Rarity::Rare),
            "UNIQUE" => Some(Rarity::Unique),
            "RELIC" => Some(Rarity::Relic),
            _ => None,
        }
    }
    /// PoB `ImportTab.lua` `rarityMap[frameType]`.
    pub fn from_frame_type(ft: i64) -> Option<Rarity> {
        match ft {
            0 | 11 => Some(Rarity::Normal),
            1 | 12 => Some(Rarity::Magic),
            2 | 13 => Some(Rarity::Rare),
            3 | 14 => Some(Rarity::Unique),
            9 | 10 => Some(Rarity::Relic),
            _ => None,
        }
    }
    /// Rare/unique/relic items carry a title line above the base line.
    pub fn has_title(self) -> bool {
        matches!(self, Rarity::Rare | Rarity::Unique | Rarity::Relic)
    }
    pub fn is_unique(self) -> bool {
        matches!(self, Rarity::Unique | Rarity::Relic)
    }
}

/// Item text section of one modifier line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModSection {
    Implicit,
    Explicit,
    Enchant,
    Rune,
    Corrupted,
    Crafted,
    Fractured,
    Desecrated,
    /// Charm utility mods (GGG `utilityMods`).
    Utility,
}

impl ModSection {
    pub fn as_str(self) -> &'static str {
        match self {
            ModSection::Implicit => "implicit",
            ModSection::Explicit => "explicit",
            ModSection::Enchant => "enchant",
            ModSection::Rune => "rune",
            ModSection::Corrupted => "corrupted",
            ModSection::Crafted => "crafted",
            ModSection::Fractured => "fractured",
            ModSection::Desecrated => "desecrated",
            ModSection::Utility => "utility",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModLine {
    pub section: ModSection,
    /// Display text with GGG markup reduced (`[Tag|Display]` → `Display`).
    pub text: String,
    /// `Bonded:` line (activation is CAP-05's job; the text keeps the prefix).
    pub bonded: bool,
    pub mutated: bool,
    /// Other PoB `{...}` line prefixes kept verbatim (`range:0.5`, `tags:life`, `variant:1`, ...).
    pub prefixes: Vec<String>,
}

impl ModLine {
    pub fn new(section: ModSection, text: impl Into<String>) -> ModLine {
        let text = text.into();
        ModLine { section, bonded: text.starts_with("Bonded:"), mutated: false, prefixes: Vec::new(), text }
    }
}

/// Reference to a socketed augment (rune / soul core / idol).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneRef {
    pub name: String,
    pub res: Res,
}

/// Anoint / `Allocates <Notable>` line resolved to a passive node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRef {
    pub name: String,
    pub hash: Option<u32>,
    pub res: Res,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ItemFlags {
    pub corrupted: bool,
    pub double_corrupted: bool,
    pub sanctified: bool,
    pub fractured: bool,
    pub desecrated: bool,
    pub mirrored: bool,
    pub mutated: bool,
}

/// One GGG `properties` entry, retained for cross-checking (CAP-05 recomputes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Property {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: u32,
    /// GGG item id / PoB `Unique ID:`.
    pub unique_id: Option<String>,
    pub rarity: Rarity,
    /// Rare/unique name line.
    pub title: Option<String>,
    pub base_name: String,
    pub name_prefix: Option<String>,
    pub name_suffix: Option<String>,
    pub base_res: Res,
    /// Unique lookup (Unique/Relic only; `Unchecked` otherwise).
    pub unique_res: Res,
    pub item_level: Option<u32>,
    pub quality: Option<u32>,
    #[serde(default)]
    pub catalyst: Option<String>,
    #[serde(default)]
    pub catalyst_quality: Option<u32>,
    pub rune_sockets: u32,
    pub jewel_sockets: u32,
    pub runes: Vec<RuneRef>,
    pub mods: Vec<ModLine>,
    pub flags: ItemFlags,
    pub level_req: Option<u32>,
    pub class_restriction: Option<String>,
    pub charm_limit: Option<u32>,
    pub radius: Option<String>,
    pub limit: Option<u32>,
    pub anoints: Vec<NodeRef>,
    /// Gems socketed in the item by the GGG API (item-granted skill gems, not augments).
    pub socketed_gems: Vec<String>,
    pub properties: Vec<Property>,
    pub flavour: Vec<String>,
    /// PoB item text exactly as imported (lines trimmed); export writes it back verbatim.
    pub raw: Option<String>,
    /// `Item` element attributes (variant, variantAlt, ...).
    pub xml_extra: XmlAttrs,
}

impl Item {
    /// PoB display name: `title, base` for titled items, else `prefix base suffix`.
    pub fn display_name(&self) -> String {
        match &self.title {
            Some(t) => format!("{t}, {}", self.base_name),
            None => format!(
                "{}{}{}",
                self.name_prefix.as_deref().unwrap_or(""),
                self.base_name,
                self.name_suffix.as_deref().unwrap_or("")
            ),
        }
    }
    pub fn lines(&self, section: ModSection) -> impl Iterator<Item = &ModLine> {
        self.mods.iter().filter(move |m| m.section == section)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemSlot {
    /// PoB slot name (`Weapon 1`, `Flask 2`, `Charm 1`, `Body Armour Jewel Socket 1`, ...).
    pub name: String,
    pub item_id: u32,
    pub xml_extra: XmlAttrs,
}

/// Character rune slot (`Helmet Rune #1`, ...; effective only with `SocketRunesOnCharacter`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneSlot {
    pub slot: String,
    pub rune: String,
    pub res: Res,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemSet {
    pub id: u32,
    pub title: Option<String>,
    pub use_second_weapon_set: bool,
    pub slots: Vec<ItemSlot>,
    pub rune_slots: Vec<RuneSlot>,
    pub xml_extra: XmlAttrs,
}

impl ItemSet {
    pub fn slot(&self, name: &str) -> Option<u32> {
        self.slots.iter().find(|s| s.name == name).map(|s| s.item_id)
    }
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillSet {
    pub id: u32,
    pub title: Option<String>,
    pub groups: Vec<SocketGroup>,
    pub xml_extra: XmlAttrs,
}

/// Where a socket group comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum GroupOrigin {
    Gem,
    /// Skill granted by the item in `slot` (sceptre "Grants Skill", ...).
    Item { slot: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SocketGroup {
    pub label: String,
    pub enabled: bool,
    pub include_in_full_dps: bool,
    pub group_count: Option<u32>,
    pub slot: Option<String>,
    /// PoB `Skill@source`.
    pub source: Option<String>,
    pub origin: GroupOrigin,
    /// Equipment slot (`"Weapon 1"`, `"Body Armour"`, ...) whose item grants this group's innate
    /// active skill (Rattling Sceptre's Skeletal Warrior, Gelid Staff's Freezing Shards, ...); the
    /// player's supports stay bound to the slot when the item in it is swapped. `None` for gem
    /// groups. Format-neutral: PoB2's `source="Item:…"` string stays inside `pob_xml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub innate_slot: Option<String>,
    /// Weapon set bindings.
    pub set1: bool,
    pub set2: bool,
    /// 1-based main active skill index.
    pub main_active_skill: u32,
    pub main_active_skill_calcs: u32,
    pub gems: Vec<GemInstance>,
    pub xml_extra: XmlAttrs,
}

impl SocketGroup {
    /// Slot whose item grants this group's innate skill: [`SocketGroup::innate_slot`], else the
    /// slot of an [`GroupOrigin::Item`] origin.
    pub fn innate(&self) -> Option<&str> {
        self.innate_slot.as_deref().or(match &self.origin {
            GroupOrigin::Item { slot } => Some(slot.as_str()),
            GroupOrigin::Gem => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemInstance {
    /// PoB `nameSpec` (gem display name).
    pub name_spec: String,
    /// PoB `gemId` (gem `gameId`, `Metadata/Items/Gem/...`).
    pub gem_id: Option<String>,
    pub variant_id: Option<String>,
    /// Granted effect id.
    pub skill_id: Option<String>,
    /// Pack gem key (`Metadata/Items/Gems/...`) after resolution.
    pub resolved_gem: Option<String>,
    pub res: Res,
    pub support: bool,
    pub level: u32,
    pub quality: u32,
    pub enabled: bool,
    pub enable_global1: bool,
    pub enable_global2: bool,
    pub count: u32,
    pub corrupted: bool,
    pub corrupt_level: Option<i32>,
    /// Selected minion (spectre / companion metadata id).
    pub skill_minion: Option<String>,
    pub minion_res: Res,
    /// Spirit reservation stated by GGG (spectre identification).
    pub reservation: Option<f64>,
    /// Remaining PoB gem attributes (statSetIndex, skillPart, skillStageCount, ...).
    pub xml_extra: XmlAttrs,
}

/// True when `g` represents the `Summon Squire` / `SquireCompanionPlayer` companion skill.
pub(crate) fn is_squire_gem(g: &GemInstance) -> bool {
    g.name_spec.trim().eq_ignore_ascii_case("Summon Squire")
        || g.skill_id
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("SquireCompanionPlayer") || s.eq_ignore_ascii_case("SummonSquirePlayer"))
        || g.resolved_gem
            .as_deref()
            .is_some_and(|s| s.ends_with("SummonSquire") || s.ends_with("SquireCompanion"))
}

// ---------------------------------------------------------------------------
// Config, selection, passthrough
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfigValue {
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomModBlock {
    pub title: Option<String>,
    pub enabled: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSet {
    pub id: u32,
    pub title: Option<String>,
    pub inputs: BTreeMap<String, ConfigValue>,
    pub placeholders: BTreeMap<String, ConfigValue>,
    pub custom_mods: Vec<CustomModBlock>,
    /// Vars not found in the pack config schema.
    pub unresolved_vars: Vec<String>,
    pub xml_extra: XmlAttrs,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Config {
    pub sets: Vec<ConfigSet>,
    /// GGG `quest_stats` lines, markup stripped (only the broken boss faces count affects the build).
    pub quest_stats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    /// 1-based main socket group.
    pub main_socket_group: u32,
    /// Main group came from PoB's `GuessMainSocketGroup`.
    pub main_group_guessed: bool,
    pub active_skill_set: u32,
    pub active_item_set: u32,
    pub active_config_set: u32,
    /// 1-based index of the active `Tree/Spec`.
    pub active_spec: u32,
    pub use_second_weapon_set: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Selection {
            main_socket_group: 1,
            main_group_guessed: false,
            active_skill_set: 1,
            active_item_set: 1,
            active_config_set: 1,
            active_spec: 1,
            use_second_weapon_set: false,
        }
    }
}

/// Generic XML element kept verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XmlElement {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XmlNode {
    Element(XmlElement),
    Text(String),
}

impl XmlElement {
    pub fn new(name: impl Into<String>) -> XmlElement {
        XmlElement { name: name.into(), attrs: Vec::new(), children: Vec::new() }
    }
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn elements(&self) -> impl Iterator<Item = &XmlElement> {
        self.children.iter().filter_map(|c| match c {
            XmlNode::Element(e) => Some(e),
            XmlNode::Text(_) => None,
        })
    }
    /// Concatenated text children.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            if let XmlNode::Text(t) = c {
                s.push_str(t);
            }
        }
        s
    }
}

/// Well-formed XML the model does not interpret, restored on export (CAP-02 §3, §7).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Passthrough {
    /// Unknown attributes of the `PathOfBuilding2` root.
    pub root_attrs: XmlAttrs,
    /// Untyped attributes of the section elements (`Items`, `Skills`, `Tree`, ...).
    pub section_attrs: BTreeMap<String, XmlAttrs>,
    /// `(parent path, element)` in document order. Parent paths: `""` (root), `Build`, `Config`,
    /// `Config/ConfigSet[i]`, `Items`, `Items/Item@<id>`, `Items/ItemSet[i]`, `Skills`,
    /// `Skills/SkillSet[i]`, `Skills/SkillSet[i]/Skill[j]`, `Tree`, `Tree/Spec`.
    pub elements: Vec<(String, XmlElement)>,
}

impl Passthrough {
    pub fn children_of<'a>(&'a self, parent: &'a str) -> impl Iterator<Item = &'a XmlElement> + 'a {
        self.elements.iter().filter(move |(p, _)| p == parent).map(|(_, e)| e)
    }
}

impl BuildDoc {
    /// Empty document for `source` and `tree_version`.
    pub fn empty(source: SourceFormat, tree_version: impl Into<String>) -> BuildDoc {
        BuildDoc {
            schema: BUILD_DOC_SCHEMA,
            source,
            game_version: None,
            tree_version: tree_version.into(),
            character: Character { level: 1, ..Character::default() },
            passives: Passives::default(),
            items: BTreeMap::new(),
            item_sets: Vec::new(),
            skill_sets: Vec::new(),
            spectres: Vec::new(),
            beasts: Vec::new(),
            config: Config::default(),
            selection: Selection::default(),
            passthrough: Passthrough::default(),
            diagnostics: Vec::new(),
        }
    }

    pub fn active_item_set(&self) -> Option<&ItemSet> {
        self.item_sets.iter().find(|s| s.id == self.selection.active_item_set).or_else(|| self.item_sets.first())
    }
    pub fn active_skill_set(&self) -> Option<&SkillSet> {
        self.skill_sets.iter().find(|s| s.id == self.selection.active_skill_set).or_else(|| self.skill_sets.first())
    }

    fn squire_item_set_index(&self) -> Option<usize> {
        if let Some(ss) = self.active_skill_set() {
            for group in &ss.groups {
                for gem in &group.gems {
                    if !is_squire_gem(gem) {
                        continue;
                    }
                    if let Some(id) = gem.xml_extra.get("skillMinionItemSet").and_then(|v| v.trim().parse::<u32>().ok()) {
                        if let Some(idx) = self.item_sets.iter().position(|s| s.id == id) {
                            return Some(idx);
                        }
                    }
                }
            }
        }
        self.item_sets.iter().position(|s| {
            s.title.as_deref().is_some_and(|t| {
                let tl = t.trim().to_ascii_lowercase();
                matches!(tl.as_str(), "squire" | "merc" | "mercenary" | "companion")
            })
        })
    }

    /// Return the Companion/Squire [`ItemSet`], if any.
    ///
    /// Resolution order:
    /// 1. Any `Summon Squire` / `SquireCompanionPlayer` gem in the active [`SkillSet`] whose
    ///    `xml_extra["skillMinionItemSet"]` points to an existing [`ItemSet`].
    /// 2. The first [`ItemSet`] whose `title` matches `"Squire"` (case-insensitive).
    pub fn squire_item_set(&self) -> Option<&ItemSet> {
        self.squire_item_set_index().map(|idx| &self.item_sets[idx])
    }

    /// Mutable reference to the Squire [`ItemSet`], using the same lookup order as
    /// [`BuildDoc::squire_item_set`].
    pub fn squire_item_set_mut(&mut self) -> Option<&mut ItemSet> {
        let idx = self.squire_item_set_index()?;
        self.item_sets.get_mut(idx)
    }

    /// Return the existing Squire [`ItemSet`], or create and append a new one titled `"Squire"`
    /// with a fresh unused `id`.
    pub fn ensure_squire_item_set(&mut self) -> &mut ItemSet {
        if let Some(idx) = self.squire_item_set_index() {
            return &mut self.item_sets[idx];
        }
        let next_id = self.item_sets.iter().map(|s| s.id).max().unwrap_or(0) + 1;
        self.item_sets.push(ItemSet {
            id: next_id,
            title: Some("Squire".into()),
            use_second_weapon_set: false,
            slots: Vec::new(),
            rune_slots: Vec::new(),
            xml_extra: BTreeMap::new(),
        });
        self.item_sets.last_mut().expect("just pushed Squire ItemSet")
    }
    /// Socket groups of the active skill set.
    pub fn groups(&self) -> &[SocketGroup] {
        self.active_skill_set().map(|s| s.groups.as_slice()).unwrap_or(&[])
    }
    pub fn active_config_set(&self) -> Option<&ConfigSet> {
        self.config.sets.iter().find(|s| s.id == self.selection.active_config_set).or_else(|| self.config.sets.first())
    }
    pub fn error_count(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.is_error()).count()
    }

    /// Read linked GGG character `(lastCharacterName, lastRealm)` from the `<Import .../>`
    /// element in `passthrough.elements` (normalized to lowercase realm), falling back to
    /// `character.name` / `character.realm`.
    pub fn import_link(&self) -> (Option<String>, Option<String>) {
        if let Some(el) = self.passthrough.children_of("").find(|e| e.name == "Import") {
            let name = el.attr("lastCharacterName").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let realm = el
                .attr("lastRealm")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| r.to_ascii_lowercase());
            if name.is_some() || realm.is_some() {
                return (name, realm);
            }
        }
        (
            self.character.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            self.character.realm.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|r| r.to_ascii_lowercase()),
        )
    }

    /// Set or update the `<Import lastRealm="..." lastCharacterName="..."/>` passthrough element
    /// so `pob2_model::export_xml` persists linked character metadata cleanly without XML string splicing.
    pub fn set_import_link(&mut self, character_name: Option<&str>, realm: Option<&str>) {
        let name = character_name.map(str::trim).filter(|s| !s.is_empty());
        let realm = realm.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("pc");
        let Some(name) = name else { return };
        if let Some((_, el)) = self.passthrough.elements.iter_mut().find(|(p, e)| p.is_empty() && e.name == "Import") {
            let mut set_attr = |k: &str, v: &str| {
                if let Some((_, cur)) = el.attrs.iter_mut().find(|(ak, _)| ak == k) {
                    *cur = v.to_string();
                } else {
                    el.attrs.push((k.to_string(), v.to_string()));
                }
            };
            set_attr("lastRealm", realm);
            set_attr("lastCharacterName", name);
        } else {
            self.passthrough.elements.push((
                String::new(),
                XmlElement {
                    name: "Import".into(),
                    attrs: vec![
                        ("lastRealm".into(), realm.to_string()),
                        ("lastCharacterName".into(), name.to_string()),
                    ],
                    children: Vec::new(),
                },
            ));
        }
    }
}
