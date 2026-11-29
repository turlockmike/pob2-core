//! Rule tables extracted from PoB2's `Modules/ModParser.lua` (CAP-03 §6.2), loaded from the
//! in-memory `parser-rules.json` bytes produced by `gen/extract_rules.lua`. Nothing here touches
//! the filesystem, so the parser runs unchanged under WASM.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value as J;

use crate::lit::Lit;
use crate::luapat::Compiled;
use crate::template::{self, Tpl};

/// Magic + format version prefix for binary postcard-encoded [`RuleSet`] bytes embedded in a
/// schema 2 single-file Data Pack (CAP-01 §6, CAP-03 §6.1).
pub const POSTCARD_MAGIC: &[u8; 5] = b"P2PR\x01";

/// The ModParser tables, in the order `parseMod` consults them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ListId {
    JewelFunc,
    Unsupported,
    Special,
    PreFlag,
    PreSkillName,
    Form,
    ModTag,
    SkillName,
    Pen,
    BaseCost,
    Cost,
    FlagTypes,
    ModName,
    ModFlag,
    Suffix,
    Regen,
    Degen,
    DmgTypes,
    StatusToEffect,
}

impl ListId {
    pub const ALL: [ListId; 19] = [
        ListId::JewelFunc,
        ListId::Unsupported,
        ListId::Special,
        ListId::PreFlag,
        ListId::PreSkillName,
        ListId::Form,
        ListId::ModTag,
        ListId::SkillName,
        ListId::Pen,
        ListId::BaseCost,
        ListId::Cost,
        ListId::FlagTypes,
        ListId::ModName,
        ListId::ModFlag,
        ListId::Suffix,
        ListId::Regen,
        ListId::Degen,
        ListId::DmgTypes,
        ListId::StatusToEffect,
    ];

    /// Table name in ModParser.lua / the rules JSON.
    // @spec CAP-03#6.2
    pub fn json_name(self) -> &'static str {
        match self {
            ListId::JewelFunc => "jewelFuncList",
            ListId::Unsupported => "unsupportedModList",
            ListId::Special => "specialModList",
            ListId::PreFlag => "preFlagList",
            ListId::PreSkillName => "preSkillNameList",
            ListId::Form => "formList",
            ListId::ModTag => "modTagList",
            ListId::SkillName => "skillNameList",
            ListId::Pen => "penTypes",
            ListId::BaseCost => "baseCostTypes",
            ListId::Cost => "costTypes",
            ListId::FlagTypes => "flagTypes",
            ListId::ModName => "modNameList",
            ListId::ModFlag => "modFlagList",
            ListId::Suffix => "suffixTypes",
            ListId::Regen => "regenTypes",
            ListId::Degen => "degenTypes",
            ListId::DmgTypes => "dmgTypes",
            ListId::StatusToEffect => "statusToEffectMap",
        }
    }

    /// Position in [`ListId::ALL`].
    // @spec CAP-03#6.2
    pub fn index(self) -> usize {
        self as usize
    }
}

/// Stable id of one rule: `(table, index in pattern-sorted order)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RuleId {
    pub list: ListId,
    pub index: u32,
}

/// Lazily decoded compiled template backed by [`RuleSet::tpl_blob`]: avoids eagerly decoding
/// megabytes of large switch templates that a typical build never matches; decoded once on first
/// hit via `OnceLock`.
#[derive(Debug)]
pub struct LazyTpl {
    offset: u32,
    len: u32,
    decoded: OnceLock<Result<Tpl, String>>,
}

impl Clone for LazyTpl {
    // @spec CAP-03#6.2
    fn clone(&self) -> Self {
        let decoded = OnceLock::new();
        if let Some(v) = self.decoded.get() {
            let _ = decoded.set(v.clone());
        }
        LazyTpl { offset: self.offset, len: self.len, decoded }
    }
}

impl PartialEq for LazyTpl {
    // @spec CAP-03#6.2
    fn eq(&self, other: &Self) -> bool {
        self.offset == other.offset && self.len == other.len
    }
}

/// Value attached to a pattern.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleVal {
    /// Plain Lua value (string, mod table, flag/tag table, …).
    Static(Lit),
    /// Compiled function rule (eagerly decoded, e.g. from JSON).
    Tpl(Tpl),
    /// Compiled function rule decoded lazily from [`RuleSet::tpl_blob`] (binary postcard load).
    LazyTpl(Box<LazyTpl>),
    /// Function rule the extractor could not reproduce (reason); natively handled or unparsed.
    Unported(String),
}

/// One `pattern → value` entry.
#[derive(Debug, Clone)]
pub struct Entry {
    pub pattern: String,
    pub compiled: Compiled,
    pub plain_compiled: Compiled,
    pub val: RuleVal,
}

/// One rule table, sorted by pattern bytes (the extractor's order), with an exact-key index for
/// the tables `parseMod` indexes directly (`dmgTypes[x]`, `regenTypes[x]`, …).
#[derive(Debug, Clone, Default)]
pub struct RuleList {
    pub entries: Vec<Entry>,
    by_key: HashMap<String, usize>,
}

impl RuleList {
    /// Direct table lookup (`list[key]`).
    // @spec CAP-03#6.2
    pub fn get(&self, key: &str) -> Option<(usize, &Entry)> {
        self.by_key.get(key).map(|&i| (i, &self.entries[i]))
    }

    /// Number of entries.
    // @spec CAP-03#6.2
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when empty.
    // @spec CAP-03#6.2
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Error loading the rules document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesError(pub String);

impl std::fmt::Display for RulesError {
    // @spec CAP-03#6.1
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parser rules: {}", self.0)
    }
}

impl std::error::Error for RulesError {}

/// All rule tables plus the shared lookup tables and `data.highPrecisionMods`.
#[derive(Debug, Clone)]
pub struct RuleSet {
    lists: Vec<RuleList>,
    /// Contiguous postcard-encoded [`Tpl`] bytes referenced by [`RuleVal::LazyTpl`].
    tpl_blob: Vec<u8>,
    pub tables: HashMap<String, Lit>,
    /// `data.highPrecisionMods[name][type]` → decimals.
    pub high_precision: BTreeMap<(String, String), u32>,
    pub default_high_precision: u32,
    /// `SkillType.Banner` (used by `banners also grant`), when the extractor recorded it.
    pub skill_type_banner: Option<f64>,
    /// Keys of ModParser's `gemIdLookup` (lower-case gem names), used by the native
    /// `+N to Level of all X Skills` handler.
    pub gem_names: HashSet<String>,
    pub schema: String,
    /// Extractor statistics `(ported, unported)`.
    pub stats: (u64, u64),
}

/// Wire form of [`RuleVal`]: `Tpl` entries live in `WireRuleSet::tpl_blob` as `(offset, len)`
/// slices so cold startup skips eagerly decoding megabytes of unused switch trees.
#[derive(Serialize, Deserialize)]
enum WireRuleVal {
    Static(Lit),
    LazyTpl { offset: u32, len: u32 },
    Unported(String),
}

/// Deterministic postcard wire representation of one rule entry (avoids duplicating the pattern
/// bytes in `Compiled` / `plain_compiled` and skips the derived `by_key` map).
#[derive(Serialize, Deserialize)]
struct WireEntry {
    pattern: String,
    plain: bool,
    first: Option<[u64; 4]>,
    val: WireRuleVal,
}

/// Deterministic postcard wire representation of [`RuleSet`]: sorted maps and sorted `gem_names`
/// ensure byte-identical output across runs (C2).
#[derive(Serialize, Deserialize)]
struct WireRuleSet {
    lists: Vec<Vec<WireEntry>>,
    tpl_blob: Vec<u8>,
    tables: BTreeMap<String, Lit>,
    high_precision: BTreeMap<(String, String), u32>,
    default_high_precision: u32,
    skill_type_banner: Option<f64>,
    gem_names: Vec<String>,
    schema: String,
    stats: (u64, u64),
}

impl RuleSet {
    /// Resolve a [`LazyTpl`] entry's template, decoding from [`Self::tpl_blob`] once on first use.
    // @spec CAP-03#6.2
    pub fn resolve_lazy_tpl<'a>(&'a self, lazy: &'a LazyTpl) -> Result<&'a Tpl, &'a str> {
        let res = lazy.decoded.get_or_init(|| {
            let start = lazy.offset as usize;
            let end = start.saturating_add(lazy.len as usize);
            let slice = self.tpl_blob.get(start..end).ok_or_else(|| "lazy template slice out of bounds".to_string())?;
            postcard::from_bytes(slice).map_err(|e| format!("lazy template decode: {e}"))
        });
        res.as_ref().map_err(String::as_str)
    }

    /// Serialize the compiled rule tables to deterministic binary `postcard` bytes prefixed with
    /// [`POSTCARD_MAGIC`] (CAP-01 §6, CAP-03 §6.1).
    // @spec CAP-03#6.1, CAP-01#6
    pub fn to_postcard(&self) -> Result<Vec<u8>, RulesError> {
        let mut tpl_blob = Vec::new();
        let mut lists = Vec::with_capacity(self.lists.len());
        for rl in &self.lists {
            let mut wentries = Vec::with_capacity(rl.entries.len());
            for e in &rl.entries {
                let (plain, first) = e.compiled.parts();
                let val = match &e.val {
                    RuleVal::Static(l) => WireRuleVal::Static(l.clone()),
                    RuleVal::Unported(r) => WireRuleVal::Unported(r.clone()),
                    RuleVal::Tpl(t) => {
                        let offset = u32::try_from(tpl_blob.len()).map_err(|_| RulesError("tpl_blob exceeds 4 GiB".into()))?;
                        let encoded = postcard::to_stdvec(t).map_err(|err| RulesError(format!("postcard encode tpl: {err}")))?;
                        let len = u32::try_from(encoded.len()).map_err(|_| RulesError("tpl exceeds 4 GiB".into()))?;
                        tpl_blob.extend_from_slice(&encoded);
                        WireRuleVal::LazyTpl { offset, len }
                    }
                    RuleVal::LazyTpl(lazy) => {
                        let start = lazy.offset as usize;
                        let end = start.saturating_add(lazy.len as usize);
                        let slice = self.tpl_blob.get(start..end).ok_or_else(|| RulesError("lazy tpl out of bounds".into()))?;
                        let offset = u32::try_from(tpl_blob.len()).map_err(|_| RulesError("tpl_blob exceeds 4 GiB".into()))?;
                        let len = u32::try_from(slice.len()).map_err(|_| RulesError("tpl exceeds 4 GiB".into()))?;
                        tpl_blob.extend_from_slice(slice);
                        WireRuleVal::LazyTpl { offset, len }
                    }
                };
                wentries.push(WireEntry { pattern: e.pattern.clone(), plain, first, val });
            }
            lists.push(wentries);
        }
        let tables: BTreeMap<String, Lit> = self.tables.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut gem_names: Vec<String> = self.gem_names.iter().cloned().collect();
        gem_names.sort();
        let wire = WireRuleSet {
            lists,
            tpl_blob,
            tables,
            high_precision: self.high_precision.clone(),
            default_high_precision: self.default_high_precision,
            skill_type_banner: self.skill_type_banner,
            gem_names,
            schema: self.schema.clone(),
            stats: self.stats,
        };
        let mut out = Vec::with_capacity(POSTCARD_MAGIC.len() + 256 * 1024);
        out.extend_from_slice(POSTCARD_MAGIC);
        let body = postcard::to_stdvec(&wire).map_err(|e| RulesError(format!("postcard encode: {e}")))?;
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decode binary `postcard` bytes produced by [`RuleSet::to_postcard`].
    // @spec CAP-03#6.1, CAP-03#6.2, CAP-01#6
    pub fn from_postcard(bytes: &[u8]) -> Result<RuleSet, RulesError> {
        let Some(body) = bytes.strip_prefix(POSTCARD_MAGIC) else {
            return Err(RulesError("invalid binary parser rules header (bad magic or version)".into()));
        };
        let wire: WireRuleSet = postcard::from_bytes(body).map_err(|e| RulesError(format!("invalid binary parser rules: {e}")))?;
        if !wire.schema.starts_with("pob2-mods-rules/") {
            return Err(RulesError(format!("unexpected schema {:?}", wire.schema)));
        }
        if wire.lists.len() != ListId::ALL.len() {
            return Err(RulesError(format!("expected {} rule lists, got {}", ListId::ALL.len(), wire.lists.len())));
        }
        let blob_len = wire.tpl_blob.len();
        let mut lists = Vec::with_capacity(wire.lists.len());
        for wlist in wire.lists {
            let mut entries = Vec::with_capacity(wlist.len());
            let mut by_key = HashMap::with_capacity(wlist.len());
            for (idx, we) in wlist.into_iter().enumerate() {
                let val = match we.val {
                    WireRuleVal::Static(l) => RuleVal::Static(l),
                    WireRuleVal::Unported(r) => RuleVal::Unported(r),
                    WireRuleVal::LazyTpl { offset, len } => {
                        let end = (offset as usize).checked_add(len as usize).ok_or_else(|| RulesError("lazy template offset overflow".into()))?;
                        if end > blob_len {
                            return Err(RulesError("lazy template slice exceeds tpl_blob".into()));
                        }
                        RuleVal::LazyTpl(Box::new(LazyTpl { offset, len, decoded: OnceLock::new() }))
                    }
                };
                let pat_bytes = we.pattern.as_bytes();
                let compiled = Compiled::from_parts(pat_bytes.to_vec(), we.plain, we.first);
                let plain_compiled = Compiled::new(pat_bytes, true);
                by_key.insert(we.pattern.clone(), idx);
                entries.push(Entry { pattern: we.pattern, compiled, plain_compiled, val });
            }
            lists.push(RuleList { entries, by_key });
        }
        let tables: HashMap<String, Lit> = wire.tables.into_iter().collect();
        let gem_names: HashSet<String> = wire.gem_names.into_iter().collect();
        Ok(RuleSet {
            lists,
            tpl_blob: wire.tpl_blob,
            tables,
            high_precision: wire.high_precision,
            default_high_precision: wire.default_high_precision,
            skill_type_banner: wire.skill_type_banner,
            gem_names,
            schema: wire.schema,
            stats: wire.stats,
        })
    }

    /// Decode either binary `postcard` rules (prefixed with `P2PR`) or JSON `parser-rules.json`
    /// bytes.
    // @spec CAP-03#6.1, CAP-03#6.2, CAP-01#6
    pub fn from_bytes(bytes: &[u8]) -> Result<RuleSet, RulesError> {
        if bytes.starts_with(b"P2PR") {
            RuleSet::from_postcard(bytes)
        } else {
            RuleSet::from_json(bytes)
        }
    }

    /// Decode `parser-rules.json` bytes.
    // @spec CAP-03#6.1, CAP-03#6.2
    pub fn from_json(bytes: &[u8]) -> Result<RuleSet, RulesError> {
        let doc: J = serde_json::from_slice(bytes).map_err(|e| RulesError(format!("invalid JSON: {e}")))?;
        let schema = doc.get("schema").and_then(J::as_str).unwrap_or("").to_string();
        if !schema.starts_with("pob2-mods-rules/") {
            return Err(RulesError(format!("unexpected schema {schema:?}")));
        }
        let lists_j = doc.get("lists").and_then(J::as_object).ok_or_else(|| RulesError("missing lists".into()))?;
        let mut lists = Vec::with_capacity(ListId::ALL.len());
        for id in ListId::ALL {
            let mut rl = RuleList::default();
            if let Some(arr) = lists_j.get(id.json_name()).and_then(J::as_array) {
                for e in arr {
                    let pattern = e.get("p").and_then(J::as_str).ok_or_else(|| RulesError(format!("{}: entry without p", id.json_name())))?;
                    let val = if let Some(t) = e.get("t") {
                        RuleVal::Tpl(template::decode(t).map_err(|m| RulesError(format!("{}[{pattern}]: {m}", id.json_name())))?)
                    } else if let Some(r) = e.get("unported") {
                        RuleVal::Unported(r.as_str().unwrap_or("unknown").to_string())
                    } else {
                        RuleVal::Static(template::lit_value(e.get("v").unwrap_or(&J::Null)))
                    };
                    let idx = rl.entries.len();
                    rl.by_key.insert(pattern.to_string(), idx);
                    rl.entries.push(Entry {
                        pattern: pattern.to_string(),
                        compiled: Compiled::new(pattern.as_bytes(), false),
                        plain_compiled: Compiled::new(pattern.as_bytes(), true),
                        val,
                    });
                }
            }
            lists.push(rl);
        }
        let mut tables = HashMap::new();
        if let Some(t) = doc.get("tables").and_then(J::as_object) {
            for (k, v) in t {
                tables.insert(k.clone(), Lit::from_json(v));
            }
        }
        let mut high_precision = BTreeMap::new();
        if let Some(h) = doc.get("highPrecisionMods").and_then(J::as_object) {
            for (name, types) in h {
                if let Some(types) = types.as_object() {
                    for (ty, p) in types {
                        if let Some(p) = p.as_u64() {
                            high_precision.insert((name.clone(), ty.clone()), p as u32);
                        }
                    }
                }
            }
        }
        let default_high_precision = doc.get("defaultHighPrecision").and_then(J::as_u64).unwrap_or(1) as u32;
        let skill_type_banner = doc.pointer("/constants/SkillTypeBanner").and_then(J::as_f64);
        let gem_names = doc.get("gemIdLookup").and_then(J::as_array).map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect()).unwrap_or_default();
        let stats = (
            doc.pointer("/stats/ported").and_then(J::as_u64).unwrap_or(0),
            doc.pointer("/stats/unported").and_then(J::as_u64).unwrap_or(0),
        );
        Ok(RuleSet { lists, tpl_blob: Vec::new(), tables, high_precision, default_high_precision, skill_type_banner, gem_names, schema, stats })
    }

    /// One rule table.
    // @spec CAP-03#6.2
    pub fn list(&self, id: ListId) -> &RuleList {
        &self.lists[id.index()]
    }

    /// The entry behind a rule id.
    // @spec CAP-03#6.2
    pub fn entry(&self, id: RuleId) -> Option<&Entry> {
        self.lists.get(id.list.index())?.entries.get(id.index as usize)
    }

    /// `data.highPrecisionMods[name][type]`.
    // @spec CAP-03#5
    pub fn precision(&self, name: &str, kind: &str) -> Option<u32> {
        self.high_precision.get(&(name.to_string(), kind.to_string())).copied()
    }

    /// `gemIdLookup[name] ~= nil`.
    // @spec CAP-03#6.2
    pub fn is_gem_name(&self, name: &str) -> bool {
        self.gem_names.contains(name)
    }

    /// Unported function rules `(table, pattern, reason)`.
    // @spec CAP-03#6.2, CAP-03#9
    pub fn unported(&self) -> Vec<(ListId, &str, &str)> {
        let mut out = Vec::new();
        for id in ListId::ALL {
            for e in &self.list(id).entries {
                if let RuleVal::Unported(r) = &e.val {
                    out.push((id, e.pattern.as_str(), r.as_str()));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#6.1, CAP-03#6.2, CAP-03#5
    #[test]
    fn rules_json_loads_lists_tables_and_precision() {
        let doc = serde_json::json!({
            "schema": "pob2-mods-rules/1",
            "lists": {
                "formList": [{"p": "^(%d+)%% increased", "v": "INC"}],
                "dmgTypes": [{"p": "fire", "v": "Fire"}],
                "specialModList": [{"p": "^x (%d+)$", "unported": "verification mismatch"},
                                   {"p": "^y (%d+)$", "t": {"$tpl": "lit", "v": "$nil"}}]
            },
            "tables": {"t1": {"a": true}},
            "highPrecisionMods": {"CritChance": {"BASE": 2}},
            "defaultHighPrecision": 1,
            "constants": {"SkillTypeBanner": 99},
            "gemIdLookup": ["fireball", "raise zombie"],
            "stats": {"ported": 1, "unported": 1}
        });
        let rs = RuleSet::from_json(doc.to_string().as_bytes()).unwrap();
        assert_eq!(rs.list(ListId::Form).len(), 1);
        assert!(!rs.list(ListId::Form).is_empty());
        assert_eq!(rs.list(ListId::DmgTypes).get("fire").unwrap().1.val, RuleVal::Static(Lit::Str("Fire".into())));
        assert_eq!(rs.precision("CritChance", "BASE"), Some(2));
        assert_eq!(rs.precision("Life", "BASE"), None);
        assert_eq!(rs.default_high_precision, 1);
        assert_eq!(rs.skill_type_banner, Some(99.0));
        assert!(rs.is_gem_name("raise zombie") && !rs.is_gem_name("minion"));
        assert_eq!(rs.unported(), vec![(ListId::Special, "^x (%d+)$", "verification mismatch")]);
        assert_eq!(rs.stats, (1, 1));
        assert!(rs.tables.contains_key("t1"));
        assert_eq!(rs.entry(RuleId { list: ListId::Special, index: 1 }).unwrap().pattern, "^y (%d+)$");
        assert_eq!(ListId::Special.json_name(), "specialModList");
        assert!(RuleSet::from_json(b"{}").is_err());
        assert!(RuleSet::from_json(b"not json").unwrap_err().to_string().contains("invalid JSON"));

        // Binary postcard round-trip is lossless, deterministic, and auto-detected by `from_bytes`.
        let bin1 = rs.to_postcard().unwrap();
        let bin2 = rs.to_postcard().unwrap();
        assert_eq!(bin1, bin2, "postcard encoding must be byte-deterministic");
        assert!(bin1.starts_with(POSTCARD_MAGIC));
        let rs2 = RuleSet::from_postcard(&bin1).unwrap();
        assert_eq!(rs2.list(ListId::Form).len(), 1);
        assert_eq!(rs2.list(ListId::DmgTypes).get("fire").unwrap().1.val, RuleVal::Static(Lit::Str("Fire".into())));
        assert_eq!(rs2.precision("CritChance", "BASE"), Some(2));
        assert_eq!(rs2.default_high_precision, 1);
        assert_eq!(rs2.skill_type_banner, Some(99.0));
        assert!(rs2.is_gem_name("raise zombie") && !rs2.is_gem_name("minion"));
        assert_eq!(rs2.unported(), vec![(ListId::Special, "^x (%d+)$", "verification mismatch")]);
        assert_eq!(rs2.stats, (1, 1));
        assert_eq!(rs2.tables, rs.tables);
        assert_eq!(rs2.to_postcard().unwrap(), bin1, "re-encoding a postcard-loaded RuleSet is byte-identical");
        if let RuleVal::LazyTpl(lazy) = &rs2.entry(RuleId { list: ListId::Special, index: 1 }).unwrap().val {
            assert_eq!(rs2.resolve_lazy_tpl(lazy).unwrap(), &Tpl::Lit(Lit::Nil));
        } else {
            panic!("expected LazyTpl for postcard-loaded template rule");
        }
        assert_eq!(RuleSet::from_bytes(&bin1).unwrap().stats, (1, 1));
        assert_eq!(RuleSet::from_bytes(doc.to_string().as_bytes()).unwrap().stats, (1, 1));
        assert!(RuleSet::from_postcard(b"P2PR\x99").is_err());
        assert!(RuleSet::from_postcard(b"P2PR\x01\xff\xff").is_err());
    }
}
