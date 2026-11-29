//! Typed modifier model (CAP-03 §4): `Mod`, `ModKind`, `ModValue` with structured LIST payloads,
//! `Tag` predicates/scalers, and compact `SourceId` provenance with a `SourceTable`.
//!
//! The model is lossless with respect to PoB2's Lua mod tables: `Mod::from_lit` / `Mod::to_lit`
//! round-trip every mod in `Data/ModCache.lua`, which is what makes the CAP-03 §11.1 structural
//! parity gate meaningful.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::flags::{KeywordFlags, ModFlags};
use crate::lit::{Lit, LitTable};

/// Mod kind (`mod.type`). Reduced/less are negative `Inc`/`More`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ModKind {
    Base,
    Inc,
    More,
    Override,
    Flag,
    List,
    Max,
    /// Any other type string PoB2 emits verbatim (`CHANCE`, `Flag`, `MIN`, `DUMMY`); kept so the
    /// parser stays faithful, never matched by the typed queries.
    Other(Box<str>),
}

impl ModKind {
    /// Parse PoB's type string.
    // @spec CAP-03#4.1
    pub fn parse(s: &str) -> ModKind {
        match s {
            "BASE" => ModKind::Base,
            "INC" => ModKind::Inc,
            "MORE" => ModKind::More,
            "OVERRIDE" => ModKind::Override,
            "FLAG" => ModKind::Flag,
            "LIST" => ModKind::List,
            "MAX" => ModKind::Max,
            other => ModKind::Other(other.into()),
        }
    }

    /// PoB's type string.
    // @spec CAP-03#4.1
    pub fn as_str(&self) -> &str {
        match self {
            ModKind::Base => "BASE",
            ModKind::Inc => "INC",
            ModKind::More => "MORE",
            ModKind::Override => "OVERRIDE",
            ModKind::Flag => "FLAG",
            ModKind::List => "LIST",
            ModKind::Max => "MAX",
            ModKind::Other(s) => s,
        }
    }
}

/// Mod value: a number, a boolean (FLAG), a string, or a structured LIST payload.
/// PoB2 (Lua) has a single number type, so `Number` covers both integers and floats; integral
/// values stay exact in binary64.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ModValue {
    #[default]
    Nil,
    Number(f64),
    Bool(bool),
    /// String payloads, e.g. `GrantedPassive` notable names, `AddToClusterJewelNode` text.
    Str(String),
    List(ListPayload),
}

/// Structured LIST payloads.
#[derive(Debug, Clone, PartialEq)]
pub enum ListPayload {
    /// `{ mod = <Mod>, … }`: the wrapper stats `MinionModifier`, `ExtraAura` (ally aura),
    /// `ExtraAuraEffect`, `ExtraSkillMod`, `EnemyModifier`, … The other table fields
    /// (`onlyAllies`, `keyOfScaledMod`, …) are kept in `fields`.
    Wrapped { inner: Box<Mod>, fields: BTreeMap<String, Lit> },
    /// Radius / threshold jewel function record consumed by CAP-04 (`JewelFunc`).
    JewelFunc { func_type: String, rule: String, caps: Vec<String> },
    /// Any other structured payload (`ExtraSkill {skillId, level}`, `ExtraSupport`, …), lossless.
    Custom(LitTable),
}

/// Typed view of a mod's LIST payload role (CAP-03 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    MinionModifier,
    AllyAura,
    AuraEffect,
    SkillMod,
    EnemyModifier,
    GrantedPassive,
    JewelFunc,
    ExtraSkill,
    Custom,
}

/// Conversion / gain-as-extra record decoded from PoB's stat naming (CAP-03 §7).
#[derive(Debug, Clone, PartialEq)]
pub struct Conversion {
    /// Source damage/resource (`Physical`, `Lightning`, `Elemental`, `Life`, …).
    pub from: String,
    /// Destination (`Fire`, `Chaos`, `EnergyShield`, `Random`, …).
    pub to: String,
    pub pct: f64,
    /// `true` for "gained as extra", `false` for "converted to".
    pub gain_as_extra: bool,
    /// `true` when the mod is skill-scoped (`SkillConvert…` / `Skill…GainAs…` names).
    pub skill_scope: bool,
}

/// Tag kind (`tag.type`), exhaustive over `Classes/ModStore.lua:EvalMod` plus the marker tags the
/// parser emits (`GlobalEffect`, `Global`, `SlotNumber`, `InSlot`, `DisablesItem`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TagKind {
    Multiplier,
    MultiplierThreshold,
    PerStat,
    PercentStat,
    StatThreshold,
    DistanceRamp,
    Limit,
    Condition,
    ActorCondition,
    ItemCondition,
    SocketedIn,
    SkillName,
    SkillId,
    SkillPart,
    SkillType,
    GemTag,
    BaseFlag,
    SlotName,
    SlotNumber,
    InSlot,
    ModFlagOr,
    KeywordFlagAnd,
    MonsterTag,
    GlobalEffect,
    Global,
    DisablesItem,
    Other(Box<str>),
}

impl TagKind {
    /// Parse PoB's tag type string.
    // @spec CAP-03#4.2
    pub fn parse(s: &str) -> TagKind {
        match s {
            "Multiplier" => TagKind::Multiplier,
            "MultiplierThreshold" => TagKind::MultiplierThreshold,
            "PerStat" => TagKind::PerStat,
            "PercentStat" => TagKind::PercentStat,
            "StatThreshold" => TagKind::StatThreshold,
            "DistanceRamp" => TagKind::DistanceRamp,
            "Limit" => TagKind::Limit,
            "Condition" => TagKind::Condition,
            "ActorCondition" => TagKind::ActorCondition,
            "ItemCondition" => TagKind::ItemCondition,
            "SocketedIn" => TagKind::SocketedIn,
            "SkillName" => TagKind::SkillName,
            "SkillId" => TagKind::SkillId,
            "SkillPart" => TagKind::SkillPart,
            "SkillType" => TagKind::SkillType,
            "GemTag" => TagKind::GemTag,
            "BaseFlag" => TagKind::BaseFlag,
            "SlotName" => TagKind::SlotName,
            "SlotNumber" => TagKind::SlotNumber,
            "InSlot" => TagKind::InSlot,
            "ModFlagOr" => TagKind::ModFlagOr,
            "KeywordFlagAnd" => TagKind::KeywordFlagAnd,
            "MonsterTag" => TagKind::MonsterTag,
            "GlobalEffect" => TagKind::GlobalEffect,
            "Global" => TagKind::Global,
            "DisablesItem" => TagKind::DisablesItem,
            other => TagKind::Other(other.into()),
        }
    }

    /// PoB's tag type string.
    // @spec CAP-03#4.2
    pub fn as_str(&self) -> &str {
        match self {
            TagKind::Multiplier => "Multiplier",
            TagKind::MultiplierThreshold => "MultiplierThreshold",
            TagKind::PerStat => "PerStat",
            TagKind::PercentStat => "PercentStat",
            TagKind::StatThreshold => "StatThreshold",
            TagKind::DistanceRamp => "DistanceRamp",
            TagKind::Limit => "Limit",
            TagKind::Condition => "Condition",
            TagKind::ActorCondition => "ActorCondition",
            TagKind::ItemCondition => "ItemCondition",
            TagKind::SocketedIn => "SocketedIn",
            TagKind::SkillName => "SkillName",
            TagKind::SkillId => "SkillId",
            TagKind::SkillPart => "SkillPart",
            TagKind::SkillType => "SkillType",
            TagKind::GemTag => "GemTag",
            TagKind::BaseFlag => "BaseFlag",
            TagKind::SlotName => "SlotName",
            TagKind::SlotNumber => "SlotNumber",
            TagKind::InSlot => "InSlot",
            TagKind::ModFlagOr => "ModFlagOr",
            TagKind::KeywordFlagAnd => "KeywordFlagAnd",
            TagKind::MonsterTag => "MonsterTag",
            TagKind::GlobalEffect => "GlobalEffect",
            TagKind::Global => "Global",
            TagKind::DisablesItem => "DisablesItem",
            TagKind::Other(s) => s,
        }
    }
}

/// Sorted copy-on-write tag parameter map (`Option<Arc<Vec<(String, Lit)>>>`):
/// empty is `None` (8 bytes, zero allocations), `Clone` is one `Arc::clone` (zero heap allocs),
/// lookups scan 1–3 contiguous entries in L1 cache, and iteration is always sorted by key (exact
/// C2 match to `BTreeMap<String, Lit>`).
#[derive(Debug, Clone, Default)]
pub struct TagParams(Option<Arc<Vec<(String, Lit)>>>);

impl TagParams {
    /// Empty parameter map (zero allocation).
    // @spec CAP-03#4.2
    #[inline]
    pub fn new() -> Self {
        TagParams(None)
    }

    // @spec CAP-03#4.2
    #[inline]
    fn slice(&self) -> &[(String, Lit)] {
        match &self.0 {
            Some(v) => v.as_slice(),
            None => &[],
        }
    }

    /// Number of stored parameters.
    // @spec CAP-03#4.2
    #[inline]
    pub fn len(&self) -> usize {
        self.slice().len()
    }

    /// `true` when no parameters are set.
    // @spec CAP-03#4.2
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slice().is_empty()
    }

    /// Lookup by parameter key.
    // @spec CAP-03#4.2
    #[inline]
    pub fn get(&self, key: &str) -> Option<&Lit> {
        let s = self.slice();
        if s.len() <= 8 {
            s.iter().find(|(k, _)| k.as_str() == key).map(|(_, v)| v)
        } else {
            s.binary_search_by(|(k, _)| k.as_str().cmp(key)).ok().map(|i| &s[i].1)
        }
    }

    /// Insert or replace `key` while keeping entries sorted by key (copy-on-write).
    // @spec CAP-03#4.2
    pub fn insert(&mut self, key: String, val: Lit) -> Option<Lit> {
        let v = Arc::make_mut(self.0.get_or_insert_with(|| Arc::new(Vec::with_capacity(2))));
        match v.binary_search_by(|(k, _)| k.as_str().cmp(key.as_str())) {
            Ok(i) => Some(std::mem::replace(&mut v[i].1, val)),
            Err(i) => {
                v.insert(i, (key, val));
                None
            }
        }
    }

    /// Remove `key`, returning its previous value if present.
    // @spec CAP-03#4.2
    pub fn remove(&mut self, key: &str) -> Option<Lit> {
        let arc = self.0.as_mut()?;
        let idx = arc.binary_search_by(|(k, _)| k.as_str().cmp(key)).ok()?;
        let v = Arc::make_mut(arc);
        let (_, old) = v.remove(idx);
        if v.is_empty() {
            self.0 = None;
        }
        Some(old)
    }

    /// Sorted `(key, value)` iterator (exact `BTreeMap` order).
    // @spec CAP-03#4.2
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Lit)> {
        self.slice().iter().map(|(k, v)| (k, v))
    }

    /// Values in sorted key order.
    // @spec CAP-03#4.2
    #[inline]
    pub fn values(&self) -> impl Iterator<Item = &Lit> {
        self.slice().iter().map(|(_, v)| v)
    }

    /// Mutable values in sorted key order (triggers copy-on-write only when non-empty).
    // @spec CAP-03#4.2
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Lit> {
        let slice: &mut [(String, Lit)] = match self.0.as_mut() {
            Some(arc) => Arc::make_mut(arc).as_mut_slice(),
            None => &mut [],
        };
        slice.iter_mut().map(|(_, v)| v)
    }
}

impl PartialEq for TagParams {
    // @spec CAP-03#4.2
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            _ => self.slice() == other.slice(),
        }
    }
}

impl<'a> IntoIterator for &'a TagParams {
    type Item = (&'a String, &'a Lit);
    type IntoIter = std::iter::Map<std::slice::Iter<'a, (String, Lit)>, fn(&'a (String, Lit)) -> (&'a String, &'a Lit)>;

    // @spec CAP-03#4.2
    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        // @spec CAP-03#4.2
        fn pair((k, v): &(String, Lit)) -> (&String, &Lit) {
            (k, v)
        }
        self.slice().iter().map(pair)
    }
}

impl From<BTreeMap<String, Lit>> for TagParams {
    // @spec CAP-03#4.2
    fn from(m: BTreeMap<String, Lit>) -> Self {
        if m.is_empty() {
            TagParams(None)
        } else {
            TagParams(Some(Arc::new(m.into_iter().collect())))
        }
    }
}

impl Serialize for TagParams {
    // @spec CAP-03#4.2
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = self.slice();
        let mut map = serializer.serialize_map(Some(s.len()))?;
        for (k, v) in s {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for TagParams {
    // @spec CAP-03#4.2
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let m = BTreeMap::<String, Lit>::deserialize(deserializer)?;
        Ok(TagParams::from(m))
    }
}

/// One tag: its kind plus its parameters (`var`, `div`, `limit`, `actor`, `neg`, …) in a sorted
/// CoW map, exactly as PoB stores them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    /// `None` only for PoB tag tables without a `type` field (kept for fidelity).
    pub kind: Option<TagKind>,
    pub params: TagParams,
}

impl Tag {
    /// New tag of `kind` with no parameters.
    // @spec CAP-03#4.2
    pub fn new(kind: TagKind) -> Tag {
        Tag { kind: Some(kind), params: TagParams::new() }
    }

    /// Builder: set a parameter.
    // @spec CAP-03#4.2
    pub fn with(mut self, key: &str, v: impl Into<Lit>) -> Tag {
        self.params.insert(key.to_string(), v.into());
        self
    }

    /// `Condition` tag on `var` (PoB `{ type = "Condition", var = var }`).
    // @spec CAP-03#4.2, CAP-03#7
    pub fn condition(var: &str) -> Tag {
        Tag::new(TagKind::Condition).with("var", var)
    }

    /// Parameter lookup.
    // @spec CAP-03#4.2
    pub fn get(&self, key: &str) -> Option<&Lit> {
        self.params.get(key).filter(|v| !v.is_nil())
    }

    /// Numeric parameter.
    // @spec CAP-03#4.2
    pub fn num(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Lit::as_f64)
    }

    /// String parameter.
    // @spec CAP-03#4.2
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Lit::as_str)
    }

    /// Lua truthiness of a parameter (`tag.neg`, `tag.limitTotal`, …).
    // @spec CAP-03#4.2
    pub fn flag(&self, key: &str) -> bool {
        self.get(key).is_some_and(Lit::truthy)
    }

    /// String list parameter (`varList`, `statList`, …), in array order.
    // @spec CAP-03#4.2
    pub fn str_list(&self, key: &str) -> Vec<&str> {
        match self.get(key) {
            Some(Lit::Table(t)) => {
                let mut v: Vec<&str> = t.seq.iter().filter_map(Lit::as_str).collect();
                v.extend(t.map.values().filter_map(Lit::as_str));
                v
            }
            _ => Vec::new(),
        }
    }

    /// Decode from a PoB tag table.
    // @spec CAP-03#4.2
    pub fn from_lit(l: &Lit) -> Option<Tag> {
        let t = l.as_table()?;
        let mut params = t.map.clone();
        let kind = params.remove("type").and_then(|k| k.as_str().map(TagKind::parse));
        for (i, x) in t.seq.iter().enumerate() {
            params.insert((i + 1).to_string(), x.clone());
        }
        Some(Tag { kind, params: TagParams::from(params) })
    }

    /// Encode as a PoB tag table.
    // @spec CAP-03#4.2
    pub fn to_lit(&self) -> Lit {
        let mut t = LitTable::new();
        for (k, v) in &self.params {
            t.map.insert(k.clone(), v.clone());
        }
        if let Some(k) = &self.kind {
            t.map.insert("type".into(), Lit::Str(k.as_str().to_string()));
        }
        Lit::Table(t)
    }
}

/// Compact source id (CAP-03 §4.3): the source kind lives in the top 4 bits so source-prefix
/// filtering needs no table lookup; the low 28 bits index the per-env `SourceTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SourceId(pub u32);

/// Source kinds (the part of a PoB source string before `:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceKind {
    None = 0,
    Base = 1,
    Tree = 2,
    Item = 3,
    Rune = 4,
    Jewel = 5,
    Gem = 6,
    Config = 7,
    Buff = 8,
    Derived = 9,
    Text = 10,
}

/// Full provenance record of one source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Base,
    Tree { node: u32 },
    Item { slot: String, item_id: u32, section: u32, line: u32 },
    Rune { slot: String, socket: u32 },
    Jewel { node: u32, item_id: u32 },
    Gem { group: u32, gem: u32, stat: String },
    Config { var: String },
    Buff { skill: String },
    Derived { stage: String },
    /// Free-form label (PoB rules that set `mod.source` text).
    Text(String),
}

impl SourceId {
    pub const NONE: SourceId = SourceId(0);

    /// The kind encoded in the id.
    // @spec CAP-03#4.3
    pub fn kind(self) -> SourceKind {
        match self.0 >> 28 {
            1 => SourceKind::Base,
            2 => SourceKind::Tree,
            3 => SourceKind::Item,
            4 => SourceKind::Rune,
            5 => SourceKind::Jewel,
            6 => SourceKind::Gem,
            7 => SourceKind::Config,
            8 => SourceKind::Buff,
            9 => SourceKind::Derived,
            10 => SourceKind::Text,
            _ => SourceKind::None,
        }
    }

    /// Index into the owning `SourceTable`.
    // @spec CAP-03#4.3
    pub fn index(self) -> usize {
        (self.0 & 0x0FFF_FFFF) as usize
    }
}

impl Source {
    /// Kind of this source.
    // @spec CAP-03#4.3
    pub fn kind(&self) -> SourceKind {
        match self {
            Source::Base => SourceKind::Base,
            Source::Tree { .. } => SourceKind::Tree,
            Source::Item { .. } => SourceKind::Item,
            Source::Rune { .. } => SourceKind::Rune,
            Source::Jewel { .. } => SourceKind::Jewel,
            Source::Gem { .. } => SourceKind::Gem,
            Source::Config { .. } => SourceKind::Config,
            Source::Buff { .. } => SourceKind::Buff,
            Source::Derived { .. } => SourceKind::Derived,
            Source::Text(_) => SourceKind::Text,
        }
    }

    /// Human label in PoB's `Kind:detail` form; resolved only when a breakdown is requested.
    // @spec CAP-03#4.3
    pub fn label(&self) -> String {
        match self {
            Source::Base => "Base".into(),
            Source::Tree { node } => format!("Tree:{node}"),
            Source::Item { slot, item_id, section, line } => format!("Item:{item_id}:{slot}:{section}:{line}"),
            Source::Rune { slot, socket } => format!("Rune:{slot}:{socket}"),
            Source::Jewel { node, item_id } => format!("Jewel:{node}:{item_id}"),
            Source::Gem { group, gem, stat } => format!("Skill:{group}:{gem}:{stat}"),
            Source::Config { var } => format!("Config:{var}"),
            Source::Buff { skill } => format!("Buff:{skill}"),
            Source::Derived { stage } => format!("Derived:{stage}"),
            Source::Text(s) => s.clone(),
        }
    }
}

/// Per-env interning table for sources (deterministic: ids follow insertion order).
#[derive(Debug, Clone, Default)]
pub struct SourceTable {
    entries: Vec<Source>,
    index: BTreeMap<Source, SourceId>,
}

impl SourceTable {
    /// Empty table.
    // @spec CAP-03#4.3
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern a source, returning its compact id (same source ⇒ same id).
    // @spec CAP-03#4.3
    pub fn intern(&mut self, s: Source) -> SourceId {
        if let Some(id) = self.index.get(&s) {
            return *id;
        }
        let idx = self.entries.len() as u32;
        assert!(idx < 0x0FFF_FFFF, "source table full");
        let id = SourceId(((s.kind() as u32) << 28) | (idx + 1));
        self.entries.push(s.clone());
        self.index.insert(s, id);
        id
    }

    /// Resolve an id (None for `SourceId::NONE` or foreign ids).
    // @spec CAP-03#4.3
    pub fn get(&self, id: SourceId) -> Option<&Source> {
        let i = id.index();
        if i == 0 {
            return None;
        }
        self.entries.get(i - 1).filter(|s| s.kind() == id.kind())
    }

    /// Number of interned sources.
    // @spec CAP-03#4.3
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when nothing is interned.
    // @spec CAP-03#4.3
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One typed modifier (CAP-03 §4.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Mod {
    pub name: String,
    pub kind: ModKind,
    pub value: ModValue,
    pub flags: ModFlags,
    pub keyword_flags: KeywordFlags,
    pub tags: Vec<Tag>,
    pub source: SourceId,
    /// Source text a PoB rule attached to the mod itself (`mod.source`), e.g. mastery labels.
    pub source_label: Option<String>,
}

impl Mod {
    /// New mod with no flags, tags or source.
    // @spec CAP-03#4.1
    pub fn new(name: &str, kind: ModKind, value: ModValue) -> Mod {
        Mod {
            name: name.to_string(),
            kind,
            value,
            flags: ModFlags::NONE,
            keyword_flags: KeywordFlags::NONE,
            tags: Vec::new(),
            source: SourceId::NONE,
            source_label: None,
        }
    }

    /// Numeric mod shorthand.
    // @spec CAP-03#4.1
    pub fn num(name: &str, kind: ModKind, v: f64) -> Mod {
        Mod::new(name, kind, ModValue::Number(v))
    }

    /// FLAG mod shorthand (`flag(name)` in PoB).
    // @spec CAP-03#4.1
    pub fn flag(name: &str) -> Mod {
        Mod::new(name, ModKind::Flag, ModValue::Bool(true))
    }

    /// Builder: add a tag.
    // @spec CAP-03#4.1, CAP-03#4.2
    pub fn tag(mut self, t: Tag) -> Mod {
        self.tags.push(t);
        self
    }

    /// Builder: set damage-mode flags.
    // @spec CAP-03#4.1
    pub fn with_flags(mut self, f: ModFlags) -> Mod {
        self.flags = f;
        self
    }

    /// Builder: set keyword flags.
    // @spec CAP-03#4.1
    pub fn with_keywords(mut self, k: KeywordFlags) -> Mod {
        self.keyword_flags = k;
        self
    }

    /// Builder: set the source id.
    // @spec CAP-03#4.3
    pub fn with_source(mut self, s: SourceId) -> Mod {
        self.source = s;
        self
    }

    /// Numeric value, if any.
    // @spec CAP-03#4.1
    pub fn number(&self) -> Option<f64> {
        match self.value {
            ModValue::Number(n) => Some(n),
            _ => None,
        }
    }

    /// Typed role of this mod's payload (CAP-03 §7 wrappers).
    // @spec CAP-03#7
    pub fn payload_kind(&self) -> Option<PayloadKind> {
        match (&self.value, self.name.as_str()) {
            (ModValue::List(ListPayload::JewelFunc { .. }), _) => Some(PayloadKind::JewelFunc),
            (_, "MinionModifier") => Some(PayloadKind::MinionModifier),
            (_, "ExtraAura") => Some(PayloadKind::AllyAura),
            (_, "ExtraAuraEffect") => Some(PayloadKind::AuraEffect),
            (_, "ExtraSkillMod") => Some(PayloadKind::SkillMod),
            (_, "EnemyModifier") => Some(PayloadKind::EnemyModifier),
            (_, "GrantedPassive") => Some(PayloadKind::GrantedPassive),
            (_, "ExtraSkill") => Some(PayloadKind::ExtraSkill),
            (ModValue::List(_), _) => Some(PayloadKind::Custom),
            _ => None,
        }
    }

    /// Inner mod of a wrapper payload (`value.mod`).
    // @spec CAP-03#7
    pub fn inner(&self) -> Option<&Mod> {
        match &self.value {
            ModValue::List(ListPayload::Wrapped { inner, .. }) => Some(inner),
            _ => None,
        }
    }

    /// Decode a conversion / gain-as-extra stat name (`PhysicalDamageConvertToFire`,
    /// `LightningDamageGainAsChaos`, `SkillPhysicalDamageConvertToCold`, …).
    // @spec CAP-03#7
    pub fn conversion(&self) -> Option<Conversion> {
        let pct = self.number()?;
        let (skill_scope, rest) = match self.name.strip_prefix("Skill") {
            Some(r) => (true, r),
            None => (false, self.name.as_str()),
        };
        let (from, to, gain) = if let Some((a, b)) = rest.split_once("ConvertTo") {
            (a, b, false)
        } else if let Some((a, b)) = rest.split_once("GainAs") {
            (a, b, true)
        } else {
            return None;
        };
        let from = from.strip_suffix("Damage").unwrap_or(from);
        if from.is_empty() || to.is_empty() {
            return None;
        }
        Some(Conversion { from: from.to_string(), to: to.to_string(), pct, gain_as_extra: gain, skill_scope })
    }

    /// Decode a PoB mod table (`{name, type, value, flags, keywordFlags, source?, [1..n] = tags}`).
    // @spec CAP-03#4.1, CAP-03#11.1
    pub fn from_lit(l: &Lit) -> Option<Mod> {
        let t = l.as_table()?;
        let name = t.get("name")?.as_str()?.to_string();
        let kind = ModKind::parse(t.get("type").and_then(Lit::as_str).unwrap_or(""));
        let value = ModValue::from_lit(t.get("value").unwrap_or(&Lit::Nil));
        let flags = ModFlags(t.get("flags").and_then(Lit::as_f64).unwrap_or(0.0) as u64);
        let keyword_flags = KeywordFlags(t.get("keywordFlags").and_then(Lit::as_f64).unwrap_or(0.0) as u64);
        let tags = t.seq.iter().filter_map(Tag::from_lit).collect();
        let source_label = t.get("source").and_then(Lit::as_str).map(str::to_string);
        Some(Mod { name, kind, value, flags, keyword_flags, tags, source: SourceId::NONE, source_label })
    }

    /// Encode as a PoB mod table (the inverse of `from_lit`).
    // @spec CAP-03#4.1, CAP-03#11.1
    pub fn to_lit(&self) -> Lit {
        let mut t = LitTable::new();
        t.set("name", Lit::Str(self.name.clone()));
        t.set("type", Lit::Str(self.kind.as_str().to_string()));
        t.set("value", self.value.to_lit());
        t.set("flags", Lit::Num(self.flags.0 as f64));
        t.set("keywordFlags", Lit::Num(self.keyword_flags.0 as f64));
        if let Some(s) = &self.source_label {
            t.set("source", Lit::Str(s.clone()));
        }
        t.seq = self.tags.iter().map(Tag::to_lit).collect();
        Lit::Table(t)
    }
}

impl ModValue {
    /// Decode a Lua mod value.
    // @spec CAP-03#4.1
    pub fn from_lit(l: &Lit) -> ModValue {
        match l {
            Lit::Nil => ModValue::Nil,
            Lit::Num(n) => ModValue::Number(*n),
            Lit::Bool(b) => ModValue::Bool(*b),
            Lit::Str(s) => ModValue::Str(s.clone()),
            Lit::Table(t) => {
                if let Some(inner) = t.get("mod").and_then(Mod::from_lit) {
                    if t.seq.is_empty() {
                        let mut fields = t.map.clone();
                        fields.remove("mod");
                        return ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields });
                    }
                }
                if let (Some(Lit::Str(ft)), Some(Lit::Str(rule))) = (t.get("jewelFuncType"), t.get("jewelFuncRule")) {
                    let caps = match t.get("caps") {
                        Some(Lit::Table(c)) => c.seq.iter().filter_map(Lit::as_str).map(str::to_string).collect(),
                        _ => Vec::new(),
                    };
                    return ModValue::List(ListPayload::JewelFunc { func_type: ft.clone(), rule: rule.clone(), caps });
                }
                ModValue::List(ListPayload::Custom(t.clone()))
            }
        }
    }

    /// Encode as a Lua value.
    // @spec CAP-03#4.1
    pub fn to_lit(&self) -> Lit {
        match self {
            ModValue::Nil => Lit::Nil,
            ModValue::Number(n) => Lit::Num(*n),
            ModValue::Bool(b) => Lit::Bool(*b),
            ModValue::Str(s) => Lit::Str(s.clone()),
            ModValue::List(ListPayload::Wrapped { inner, fields }) => {
                let mut t = LitTable { seq: Vec::new(), map: fields.clone() };
                t.set("mod", inner.to_lit());
                Lit::Table(t)
            }
            ModValue::List(ListPayload::JewelFunc { func_type, rule, caps }) => {
                let c = LitTable { seq: caps.iter().map(|s| Lit::Str(s.clone())).collect(), map: BTreeMap::new() };
                Lit::Table(
                    LitTable::new().with("jewelFuncType", func_type.as_str()).with("jewelFuncRule", rule.as_str()).with("caps", c),
                )
            }
            ModValue::List(ListPayload::Custom(t)) => Lit::Table(t.clone()),
        }
    }

    /// Numeric value (`None` for non-numbers).
    // @spec CAP-03#4.1
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ModValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// Lua truthiness of the value.
    // @spec CAP-03#4.1, CAP-03#5
    pub fn truthy(&self) -> bool {
        !matches!(self, ModValue::Nil | ModValue::Bool(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#4.1, CAP-03#4.2, CAP-03#11.1
    #[test]
    fn mod_lit_roundtrip_is_lossless() {
        let j = serde_json::json!({"1": {"globalLimit": 100, "globalLimitKey": "DamageDoubledLimit", "type": "Multiplier", "var": "DamageDoubled"},
            "flags": 0, "keywordFlags": 0, "name": "Damage", "type": "MORE", "value": 100});
        let l = Lit::from_json(&j);
        let m = Mod::from_lit(&l).unwrap();
        assert_eq!(m.kind, ModKind::More);
        assert_eq!(m.tags[0].kind, Some(TagKind::Multiplier));
        assert_eq!(m.tags[0].num("globalLimit"), Some(100.0));
        assert!(m.to_lit().same(&l));
        let w = serde_json::json!({"flags": 0, "keywordFlags": 0, "name": "MinionModifier", "type": "LIST",
            "value": {"mod": {"flags": 0, "keywordFlags": 0, "name": "Life", "type": "INC", "value": 10}}});
        let wm = Mod::from_lit(&Lit::from_json(&w)).unwrap();
        assert_eq!(wm.payload_kind(), Some(PayloadKind::MinionModifier));
        assert_eq!(wm.inner().unwrap().number(), Some(10.0));
        assert!(wm.to_lit().same(&Lit::from_json(&w)));
        assert_eq!(ModKind::parse("CHANCE").as_str(), "CHANCE");
        assert_eq!(TagKind::parse("Weird").as_str(), "Weird");
    }

    // @spec CAP-03#7
    #[test]
    fn conversion_view_decodes_pob_stat_names() {
        let c = Mod::num("PhysicalDamageConvertToFire", ModKind::Base, 40.0).conversion().unwrap();
        assert_eq!((c.from.as_str(), c.to.as_str(), c.pct, c.gain_as_extra, c.skill_scope), ("Physical", "Fire", 40.0, false, false));
        let g = Mod::num("SkillLightningDamageGainAsChaos", ModKind::Base, 10.0).conversion().unwrap();
        assert!(g.gain_as_extra && g.skill_scope && g.from == "Lightning" && g.to == "Chaos");
        assert!(Mod::num("Life", ModKind::Base, 1.0).conversion().is_none());
        let jf = ModValue::from_lit(&ModValue::List(ListPayload::JewelFunc { func_type: "Other".into(), rule: "r".into(), caps: vec!["5".into()] }).to_lit());
        assert!(matches!(jf, ModValue::List(ListPayload::JewelFunc { .. })));
        let m = Mod::new("GrantedPassive", ModKind::List, ModValue::Str("Heart of the Warrior".into()));
        assert_eq!(m.payload_kind(), Some(PayloadKind::GrantedPassive));
        assert_eq!(Mod::flag("X").tag(Tag::condition("CanUseBonded")).tags[0].str("var"), Some("CanUseBonded"));
    }

    // @spec CAP-03#4.3
    #[test]
    fn source_table_interns_with_kind_in_id() {
        let mut st = SourceTable::new();
        assert!(st.is_empty());
        let a = st.intern(Source::Tree { node: 59 });
        let b = st.intern(Source::Item { slot: "Helmet".into(), item_id: 3, section: 0, line: 2 });
        assert_eq!(st.intern(Source::Tree { node: 59 }), a);
        assert_eq!(a.kind(), SourceKind::Tree);
        assert_eq!(b.kind(), SourceKind::Item);
        assert_eq!(st.get(a).unwrap().label(), "Tree:59");
        assert_eq!(st.len(), 2);
        assert!(st.get(SourceId::NONE).is_none());
        assert_eq!(SourceId::NONE.kind(), SourceKind::None);
        let m = Mod::num("Life", ModKind::Base, 5.0).with_source(a).with_flags(ModFlags::ATTACK).with_keywords(KeywordFlags::FIRE);
        assert_eq!(m.source.index(), 1);
        for s in [Source::Base, Source::Rune { slot: "W".into(), socket: 1 }, Source::Jewel { node: 1, item_id: 2 },
            Source::Gem { group: 1, gem: 2, stat: "s".into() }, Source::Config { var: "v".into() },
            Source::Buff { skill: "b".into() }, Source::Derived { stage: "d".into() }, Source::Text("t".into())] {
            let id = st.intern(s.clone());
            assert_eq!(id.kind(), s.kind());
            assert!(!s.label().is_empty());
        }
    }
}
