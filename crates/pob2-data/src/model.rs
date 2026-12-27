//! Typed Data Pack entities (CAP-01 §6). Every Raw IR field is either typed here or kept in
//! an `extra` [`Value`], so nothing the exporter produced is dropped silently (C3).
//! All collections are `Vec`s in a deterministic order; no hash maps.

use crate::sym::Sym;
use crate::value::Value;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Passive trees
// ---------------------------------------------------------------------------

/// Node flag bits ([`Node::flags`]).
pub mod node_flags {
    pub const NOTABLE: u32 = 1 << 0;
    pub const KEYSTONE: u32 = 1 << 1;
    pub const JEWEL_SOCKET: u32 = 1 << 2;
    pub const ATTRIBUTE: u32 = 1 << 3;
    pub const ASCENDANCY_START: u32 = 1 << 4;
    pub const MULTIPLE_CHOICE: u32 = 1 << 5;
    pub const MULTIPLE_CHOICE_OPTION: u32 = 1 << 6;
    pub const SWITCHABLE: u32 = 1 << 7;
    pub const FREE_ALLOCATE: u32 = 1 << 8;
    pub const ONLY_IMAGE: u32 = 1 << 9;
    pub const NO_RADIUS: u32 = 1 << 10;
    pub const SINISTER: u32 = 1 << 11;
    pub const APPLY_TO_ARMOUR: u32 = 1 << 12;
    pub const CONTAIN_JEWEL_SOCKET: u32 = 1 << 13;
    pub const CLASS_START: u32 = 1 << 14;
    /// Granted by a quest; effects that scale passive skills leave it alone.
    pub const QUEST_REWARD: u32 = 1 << 15;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Normal,
    Notable,
    Keystone,
    JewelSocket,
    Attribute,
    ClassStart,
    AscendancyStart,
    OnlyImage,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Normal => "normal",
            NodeKind::Notable => "notable",
            NodeKind::Keystone => "keystone",
            NodeKind::JewelSocket => "jewel_socket",
            NodeKind::Attribute => "attribute",
            NodeKind::ClassStart => "class_start",
            NodeKind::AscendancyStart => "ascendancy_start",
            NodeKind::OnlyImage => "only_image",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    pub id: u32,
    /// Signed orbit of the connecting arc (0 = straight line), as in tree.json.
    pub orbit: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeOption {
    pub id: u32,
    /// Class that gets this option (switchable nodes keyed by class in tree.json); `None` for attribute choices.
    pub class_name: Option<Sym>,
    pub name: Sym,
    pub icon: Option<Sym>,
    pub stats: Vec<Sym>,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Tree `skill` hash.
    pub hash: u32,
    pub name: Sym,
    pub kind: NodeKind,
    pub flags: u32,
    /// Normalised stat lines (`[Tag|Display]` → `Display`).
    pub stats: Vec<Sym>,
    pub ascendancy: Option<Sym>,
    pub group: Option<u32>,
    pub orbit: u32,
    pub orbit_index: u32,
    /// Absolute position (pack units), PassiveTree.lua: `group.x + sin(angle)·r`, `group.y − cos(angle)·r`.
    pub x: f64,
    pub y: f64,
    pub angle: f64,
    pub icon: Option<Sym>,
    pub string_id: Option<Sym>,
    /// Instill recipe (Liquid Emotion names).
    pub recipe: Vec<Sym>,
    pub classes_start: Vec<Sym>,
    pub options: Vec<NodeOption>,
    pub connections: Vec<Connection>,
    pub flavour_text: Vec<Sym>,
    /// Remaining tree.json fields (nodeOverlay, unlockConstraint, connectionArt, ...).
    pub extra: Value,
}

impl Node {
    pub fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub orbits: Vec<u32>,
    pub nodes: Vec<u32>,
    pub extra: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeKind {
    Line,
    Arc,
    /// Graph link that PoB does not draw (different ascendancy, class start, ...).
    Hidden,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Line => "line",
            EdgeKind::Arc => "arc",
            EdgeKind::Hidden => "hidden",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arc {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub from_angle: f64,
    pub to_angle: f64,
}

/// Undirected passive link. `a` is the node that declared the connection in tree.json.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub a: u32,
    pub b: u32,
    pub orbit: i32,
    pub kind: EdgeKind,
    pub arc: Option<Arc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ascendancy {
    /// 1-based index within the class (`Witch3` ⇒ 3).
    pub index: u32,
    pub id: Sym,
    pub name: Sym,
    pub internal_id: Option<Sym>,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Class {
    /// 0-based position in tree.json `classes`.
    pub index: u32,
    pub name: Sym,
    pub integer_id: u32,
    pub base_str: f64,
    pub base_dex: f64,
    pub base_int: f64,
    pub ascendancies: Vec<Ascendancy>,
    /// Node whose `classesStart` names this class.
    pub start_node: Option<u32>,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JewelRadius {
    pub label: Sym,
    pub inner: f64,
    pub outer: f64,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeConstants {
    pub orbit_radii: Vec<f64>,
    pub skills_per_orbit: Vec<u32>,
    pub orbit_angles: Vec<Vec<f64>>,
    pub pss_centre_inner_radius: f64,
    pub extra: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    pub version: Sym,
    /// Sorted by `hash`.
    pub nodes: Vec<Node>,
    /// Sorted by `id`.
    pub groups: Vec<Group>,
    /// Sorted by `(min(a,b), max(a,b))`.
    pub edges: Vec<Edge>,
    /// tree.json order (GGG `PassiveJewels` x ⇒ `jewel_slots[x]`).
    pub jewel_slots: Vec<u32>,
    pub classes: Vec<Class>,
    /// `data.jewelRadii` entry picked for this version (newest ≤ version).
    pub radii: Vec<JewelRadius>,
    pub constants: TreeConstants,
    pub bounds: Bounds,
    pub extra: Value,
}

impl Tree {
    pub fn node(&self, hash: u32) -> Option<&Node> {
        self.nodes.binary_search_by_key(&hash, |n| n.hash).ok().map(|i| &self.nodes[i])
    }
    pub fn group(&self, id: u32) -> Option<&Group> {
        self.groups.binary_search_by_key(&id, |g| g.id).ok().map(|i| &self.groups[i])
    }
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Base {
    pub name: Sym,
    /// Source file stem (`sceptre`, `body`, ...).
    pub file: Sym,
    pub item_type: Sym,
    pub sub_type: Option<Sym>,
    pub tags: Vec<Sym>,
    pub implicit: Option<Sym>,
    pub quality: Option<f64>,
    pub socket_limit: Option<f64>,
    pub spirit: Option<f64>,
    pub charm_limit: Option<f64>,
    pub hidden: bool,
    /// `req`, `weapon`, `armour`, `flask`, `charm`, `implicitModTypes`, ...
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unique {
    pub name: Sym,
    pub base: Sym,
    pub base_resolved: bool,
    pub file: Sym,
    /// Position in its source file (identity together with name + variants).
    pub ordinal: u32,
    pub variants: Vec<Sym>,
    /// `Key: value` header lines (League, Source, Requires Level, Radius, Limited to, ...).
    pub meta: Vec<(Sym, Sym)>,
    pub implicits: u32,
    /// Modifier lines (raw PoB text incl. `{variant:..}`/`{tags:..}` prefixes, markup stripped).
    pub lines: Vec<Sym>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Affix {
    pub id: Sym,
    /// Pool key (`Item`, `Exclusive`, `Jewel`, `Flask`, `Charm`, `Corruption`, `Desecrated`,
    /// `AssassinCoin`, `Bloodmarked`).
    pub pool: Sym,
    pub kind: Option<Sym>,
    pub affix: Option<Sym>,
    pub group: Option<Sym>,
    pub level: Option<f64>,
    pub lines: Vec<Sym>,
    pub stat_order: Vec<f64>,
    pub mod_tags: Vec<Sym>,
    pub weight_keys: Vec<Sym>,
    pub weight_vals: Vec<f64>,
    pub extra: Value,
}

/// One augment (Rune / Soul Core / Idol / Abyssal Eye / Congealed Mist) for one slot category.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneEntry {
    pub name: Sym,
    /// Slot category (`helmet`, `caster`, `sceptre`, `body armour`, ...).
    pub slot: Sym,
    pub kind: Sym,
    pub level_req: f64,
    pub local_mod: bool,
    pub lines: Vec<Sym>,
    pub bonded_lines: Vec<Sym>,
    pub stat_order: Vec<f64>,
    pub limit: Option<f64>,
    pub limit_id: Option<Sym>,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Emotion {
    pub id: Sym,
    pub name: Sym,
    pub tier: f64,
    pub radius_jewel: bool,
    pub mods: Value,
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gem {
    /// Gem metadata id (`Metadata/Items/Gems/SkillGemFrostBomb`).
    pub id: Sym,
    pub name: Sym,
    pub base_type_name: Option<Sym>,
    pub game_id: Sym,
    pub variant_id: Sym,
    pub granted_effect_id: Sym,
    pub additional_granted_effects: Vec<Sym>,
    pub additional_stat_sets: Vec<Sym>,
    pub support: bool,
    pub tags: Vec<Sym>,
    pub gem_type: Option<Sym>,
    pub tag_string: Option<Sym>,
    pub gem_family: Vec<Sym>,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub tier: f64,
    pub natural_max_level: f64,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    /// Granted effect id (`FrostBombPlayer`).
    pub id: Sym,
    pub name: Sym,
    /// Source file stem (`act_int`, `sup_str`, `minion`, `spectre`, `other`).
    pub file: Option<Sym>,
    pub support: bool,
    pub hidden: bool,
    pub color: Option<f64>,
    pub cast_time: Option<f64>,
    pub skill_types: Vec<u32>,
    pub minion_list: Vec<Sym>,
    pub hooks: Vec<Sym>,
    pub level_count: u32,
    pub stat_set_count: u32,
}

// ---------------------------------------------------------------------------
// Monsters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MonsterKind {
    Minion,
    Spectre,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monster {
    /// Minion key (`RaisedSkeletonWarriors`) or spectre metadata id.
    pub id: Sym,
    pub kind: MonsterKind,
    pub name: Sym,
    pub life: f64,
    pub damage: f64,
    pub spectre_reservation: Option<f64>,
    pub companion_reservation: Option<f64>,
    pub monster_category: Option<Sym>,
    pub monster_tags: Vec<Sym>,
    pub skill_list: Vec<Sym>,
    /// Resists, armour, evasion, speeds, modList, spawn locations, ...
    pub stats: Value,
}

// ---------------------------------------------------------------------------
// Config, ModCache, hooks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigOption {
    /// Position in ConfigOptions.lua.
    pub index: u32,
    pub var: Option<Sym>,
    pub label: Option<Sym>,
    pub kind: Option<Sym>,
    /// Section header text (section entries have no `var`).
    pub section: Option<Sym>,
    /// Generated by `addQuestModsRewardsConfigOptions()`.
    pub generated: bool,
    pub apply_hook: Option<Sym>,
    /// list, defaults, if*/imply* conditions, tooltip, ...
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModCacheLine {
    pub line: Sym,
    pub parsed: bool,
    pub mods: Value,
    pub extra: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    pub id: Sym,
    pub owner: Sym,
    pub kind: Sym,
    pub source_file: Sym,
    pub line: u32,
    /// Native implementation registered by the engine (none in Phase 0).
    pub implemented: bool,
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TreesSection {
    /// Ordered as `treeVersionList`.
    pub trees: Vec<Tree>,
    pub latest: Option<Sym>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ItemsSection {
    /// Sorted by name.
    pub bases: Vec<Base>,
    /// Sorted by (name, file, ordinal).
    pub uniques: Vec<Unique>,
    /// Sorted by (id, pool).
    pub affixes: Vec<Affix>,
    /// Sorted by (name, slot).
    pub runes: Vec<RuneEntry>,
    /// Sorted by id.
    pub emotions: Vec<Emotion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ItemsExtraSection {
    pub essences: Value,
    pub verisium_crafts: Value,
    pub rune_influences: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SkillsSection {
    /// Sorted by id.
    pub gems: Vec<Gem>,
    /// Sorted by id.
    pub skills: Vec<Skill>,
    /// `Data/Global.lua` SkillType / ModFlag / KeywordFlag tables.
    pub globals: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SkillDetailsSection {
    /// Parallel to `SkillsSection::skills`: levels, statSets, qualityStats, ...
    pub details: Vec<Value>,
    pub stat_map: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MonstersSection {
    /// Sorted by id.
    pub minions: Vec<Monster>,
    /// Sorted by id.
    pub spectres: Vec<Monster>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WorldSection {
    pub bosses: Value,
    pub boss_skills: Value,
    pub world_areas: Value,
    pub legion: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConfigSection {
    pub options: Vec<ConfigOption>,
    pub quest_rewards: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ModCacheSection {
    /// Sorted by line text (the exporter's order).
    pub lines: Vec<ModCacheLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HooksSection {
    /// Sorted by id.
    pub hooks: Vec<Hook>,
}

/// `(key, entity index)` pairs sorted by key text, then index.
pub type NameIndex = Vec<(Sym, u32)>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TreeIndex {
    /// Lower-cased node name → node position in `Tree::nodes`.
    pub node_by_name: NameIndex,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IndexesSection {
    /// Parallel to `TreesSection::trees`.
    pub trees: Vec<TreeIndex>,
    pub gem_by_name: NameIndex,
    pub gem_by_variant: NameIndex,
    pub gem_by_skill: NameIndex,
    /// PoB `data.gemForBaseName` (lower-cased; supports carry a ` support` suffix).
    pub gem_by_base_name: NameIndex,
    pub unique_by_name: NameIndex,
    pub spectre_by_name: NameIndex,
    pub minion_by_name: NameIndex,
    pub config_by_var: NameIndex,
}
