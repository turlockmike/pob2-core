//! The PoE2 mod-text parser (CAP-03 §6): a line-for-line port of PoB2 `Modules/ModParser.lua`
//! `scan` / `parseMod` / the two-pass wrapper, driven by the extracted rule tables.
//!
//! Values flow as [`Lit`] (Lua values) exactly as in the Lua code, so the PoB mod tables the
//! parser builds compare structurally against `Data/ModCache.lua` (CAP-03 §11.1); the typed
//! [`Mod`] view is derived from them losslessly.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use pob2_data::Diagnostic;

use crate::flags::or64;
use crate::lit::{Lit, LitTable};
use crate::luapat::{self, Cap};
use crate::model::{Mod, Tag};
use crate::rules::{ListId, RuleId, RuleSet, RuleVal, RulesError};
use crate::template::{self, cap_number, combine_to_upper, lua_num_str, Ctx, EvalError};

const CAP: &str = "CAP-03";
/// PoB2 `ModFlag.Thorns`.
const MODFLAG_THORNS: f64 = 32.0;
/// PoB2 `KeywordFlag.Attack` / `.Spell`.
const KW_ATTACK: f64 = 65536.0;
const KW_SPELL: f64 = 131072.0;

/// Outcome class of one parsed line (CAP-03 §6.1, §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseStatus {
    /// Mods produced, nothing left over.
    Parsed,
    /// Mods (possibly none) produced with an unmatched remainder (`extra`).
    Partial,
    /// PoB2 returns `nil`: no form matched.
    Unparsed,
    /// The line is in PoB2's `unsupportedModList`.
    KnownUnsupported,
    /// Unparsed and the text still holds an unrolled `(a-b)` range (§8).
    UnresolvedRange,
    /// The best-matching rule is a Lua function the extractor could not port and that has no
    /// native handler.
    Unported { rule: RuleId, reason: String },
    /// PoB2 would raise a Lua runtime error on this line.
    Error(String),
}

/// Result of parsing one line (CAP-03 §6.1).
#[derive(Debug, Clone, PartialEq)]
pub struct ParseResult {
    pub line: String,
    /// PoB2's mod list as Lua tables (`nil` → `None`), structurally comparable to ModCache.
    pub raw: Option<Lit>,
    /// Typed mods decoded from `raw`.
    pub mods: Vec<Mod>,
    /// Unmatched remainder (PoB2's second return value).
    pub extra: Option<String>,
    pub status: ParseStatus,
    /// Rules that fired, in parse order (pass 2 when it ran).
    pub rule_ids: Vec<RuleId>,
}

impl ParseResult {
    /// `true` when PoB2 would return a mod list (possibly empty).
    // @spec CAP-03#6.1
    pub fn is_parsed(&self) -> bool {
        self.raw.is_some()
    }

    /// CAP-03 §9 diagnostics for this line (`subject` = the line).
    // @spec CAP-03#9
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let d = match &self.status {
            ParseStatus::Parsed => return Vec::new(),
            ParseStatus::Partial => Diagnostic::warning("parse.partial_line", CAP, &self.line, format!("unparsed remainder {:?}", self.extra.as_deref().unwrap_or(""))),
            ParseStatus::Unparsed => Diagnostic::warning("parse.unparsed_line", CAP, &self.line, "no modifier form matched"),
            ParseStatus::KnownUnsupported => Diagnostic::info("parse.known_unsupported", CAP, &self.line, "line is in PoB2's unsupportedModList"),
            ParseStatus::UnresolvedRange => Diagnostic::error("parse.unresolved_range", CAP, &self.line, "unrolled (min-max) range must be resolved before parsing"),
            ParseStatus::Unported { rule, reason } => Diagnostic::warning(
                "parse.unparsed_line",
                CAP,
                &self.line,
                format!("rule {}[{}] is an unported Lua function ({reason})", rule.list.json_name(), rule.index),
            ),
            ParseStatus::Error(e) => Diagnostic::warning("parse.unparsed_line", CAP, &self.line, format!("PoB2 raises a Lua error: {e}")),
        };
        vec![d]
    }
}

/// Why `parseMod` stopped without a result.
#[derive(Debug, Clone, PartialEq)]
enum Abort {
    Unported(RuleId, String),
    Error(String),
}

/// One scan hit: rule id, remainder (original case), captures (≤ 5, Lua values).
struct Hit {
    rule: RuleId,
    rest: Vec<u8>,
    caps: Vec<Lit>,
}

/// Item category for local/global classification (CAP-03 §6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Weapon,
    /// Body armour, helmet, gloves, boots, shield, focus, buckler.
    Armour,
    Flask,
    Charm,
    /// Sceptres and other items with a base Spirit value.
    Sceptre,
    Belt,
    Jewel,
    Other,
}

/// Context for item lines (CAP-03 §6.1 `line kind` / slot category).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineContext {
    pub item: ItemKind,
    /// Shield bases have block chance, so local block applies.
    pub has_block: bool,
}

/// The PoB2 mod parser.
pub struct ModParser {
    rules: RuleSet,
    cache: RwLock<HashMap<String, Arc<ParseResult>>>,
    /// When `true`, consults [`crate::poe2_ext`] as a fallback for PoE2 0.5.5 lines left
    /// unparsed or partial by PoB2's extracted rules. Defaults to `false` (Static PoB2 parity).
    poe2_extensions: bool,
}

impl std::fmt::Debug for ModParser {
    // @spec CAP-03#6.1
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModParser").field("schema", &self.rules.schema).finish_non_exhaustive()
    }
}

// ----------------------------------------------------------------------------- Lua helpers

/// `t[k]` for a string key on any value (non-tables index to nil, like string methods do).
// @spec CAP-03#6.2
fn field<'a>(v: &'a Lit, k: &str) -> Option<&'a Lit> {
    v.as_table().and_then(|t| t.get(k))
}

/// `t[i]` (1-based) on any value.
// @spec CAP-03#6.2
fn index(v: &Lit, i: usize) -> Option<&Lit> {
    v.as_table().and_then(|t| t.at(i).or_else(|| t.get(&i.to_string())))
}

/// Lua `cond and a or b`.
// @spec CAP-03#6.2
fn and_or(cond: bool, a: Option<&Lit>, b: &Lit) -> Lit {
    match a {
        Some(x) if cond && x.truthy() => x.clone(),
        _ => b.clone(),
    }
}

/// Lua unary minus (numeric strings coerce, everything else errors).
// @spec CAP-03#6.2
fn neg(v: &Lit) -> Result<Lit, Abort> {
    match v {
        Lit::Num(n) => Ok(Lit::Num(-n)),
        Lit::Str(s) => template::lua_tonumber(s).map(|n| Lit::Num(-n)).ok_or_else(|| Abort::Error("attempt to perform arithmetic on a string value".into())),
        _ => Err(Abort::Error("attempt to perform arithmetic on a nil value".into())),
    }
}

/// Lua `..` operand to string.
// @spec CAP-03#6.2
fn concat_str(v: &Lit) -> Result<String, Abort> {
    match v {
        Lit::Str(s) => Ok(s.clone()),
        Lit::Num(n) => Ok(lua_num_str(*n)),
        _ => Err(Abort::Error("attempt to concatenate a non-string value".into())),
    }
}

/// `modLib.createMod(name, type, value, tags…)` for the wrapper mods `parseMod` builds.
// @spec CAP-03#4.1, CAP-03#7
fn create_mod(name: &str, kind: &str, value: Lit, tags: Vec<Lit>) -> Lit {
    let mut t = LitTable::new();
    t.set("name", Lit::Str(name.into()));
    t.set("type", Lit::Str(kind.into()));
    t.set("value", value);
    t.set("flags", Lit::Num(0.0));
    t.set("keywordFlags", Lit::Num(0.0));
    t.seq = tags.into_iter().filter(|x| !x.is_nil()).collect();
    Lit::Table(t)
}

/// `{ mod = m, extra… }`.
// @spec CAP-03#7
fn wrap(m: Lit, extra: &[(&str, Lit)]) -> Lit {
    let mut t = LitTable::new();
    t.set("mod", m);
    for (k, v) in extra {
        t.set(k, v.clone());
    }
    Lit::Table(t)
}

/// `true` when the bytes contain a non-space character (`line:match("%S")`).
// @spec CAP-03#6.2
fn has_non_space(b: &[u8]) -> bool {
    b.iter().any(|c| !matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
}

/// Seq entries of a table (`ipairs`).
// @spec CAP-03#6.2
fn ipairs(v: &Lit) -> Vec<Lit> {
    v.as_table().map(|t| t.seq.clone()).unwrap_or_default()
}

/// `true` when `s` holds an unrolled `(a-b)` range.
// @spec CAP-03#8
fn has_range(s: &str) -> bool {
    matches!(luapat::find(s.as_bytes(), b"%(%-?[%d%.]+%-%-?[%d%.]+%)", 0), Ok(Some(_)))
}

impl ModParser {
    /// Build a parser from in-memory `parser-rules.json` bytes (no filesystem access).
    // @spec CAP-03#6.1, CAP-03#6.3
    pub fn from_rules_json(bytes: &[u8]) -> Result<ModParser, RulesError> {
        Ok(ModParser { rules: RuleSet::from_json(bytes)?, cache: RwLock::new(HashMap::new()), poe2_extensions: false })
    }

    /// Build a parser from in-memory binary `postcard` rule bytes produced by
    /// [`RuleSet::to_postcard`] (no filesystem access).
    // @spec CAP-03#6.1, CAP-03#6.3, CAP-01#6
    pub fn from_rules_postcard(bytes: &[u8]) -> Result<ModParser, RulesError> {
        Ok(ModParser { rules: RuleSet::from_postcard(bytes)?, cache: RwLock::new(HashMap::new()), poe2_extensions: false })
    }

    /// Build a parser from in-memory binary `postcard` (`P2PR`) or JSON `parser-rules.json` bytes.
    // @spec CAP-03#6.1, CAP-03#6.3, CAP-01#6
    pub fn from_rules_bytes(bytes: &[u8]) -> Result<ModParser, RulesError> {
        Ok(ModParser { rules: RuleSet::from_bytes(bytes)?, cache: RwLock::new(HashMap::new()), poe2_extensions: false })
    }

    /// Enable or disable PoE2 0.5.5 native extension fallback rules ([`crate::poe2_ext`]).
    /// Clears the parse cache so subsequent calls reflect the new mode.
    // @spec CAP-03#6.1, CAP-03#6.2
    pub fn with_poe2_extensions(mut self, enabled: bool) -> Self {
        self.poe2_extensions = enabled;
        self.cache.write().expect("parse cache poisoned").clear();
        self
    }

    /// Whether PoE2 0.5.5 native extension fallback rules are active.
    // @spec CAP-03#6.1
    pub fn poe2_extensions_enabled(&self) -> bool {
        self.poe2_extensions
    }

    /// The loaded rule tables.
    // @spec CAP-03#6.2
    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    /// PoB2 `scan`: earliest match, then longest, then longest pattern; ties keep pattern order.
    // @spec CAP-03#6.2
    fn scan(&self, line: &[u8], list: ListId, plain: bool) -> Option<Hit> {
        let lower = luapat::lower(line);
        let mut best: Option<(usize, usize, usize, usize, Vec<Cap>)> = None;
        for (i, e) in self.rules.list(list).entries.iter().enumerate() {
            let c = if plain { &e.plain_compiled } else { &e.compiled };
            let Ok(Some(f)) = c.find(&lower) else { continue };
            let better = match &best {
                None => true,
                Some((bs, be, bl, _, _)) => f.start < *bs || (f.start == *bs && (f.end > *be || (f.end == *be && e.pattern.len() > *bl))),
            };
            if better {
                best = Some((f.start, f.end, e.pattern.len(), i, f.caps));
            }
        }
        let (start, end, _, i, caps) = best?;
        let mut rest = line[..start].to_vec();
        rest.extend_from_slice(&line[end..]);
        let caps = caps
            .into_iter()
            .take(5)
            .map(|c| match c {
                Cap::Str(a, b) => Lit::Str(String::from_utf8_lossy(&lower[a..b]).into_owned()),
                Cap::Pos(p) => Lit::Num(p as f64),
            })
            .collect();
        Some(Hit { rule: RuleId { list, index: i as u32 }, rest, caps })
    }

    /// Value of a scan hit: static value or evaluated template (function rule called with the
    /// captures); unported rules go to the native handlers.
    // @spec CAP-03#6.2
    fn rule_value(&self, hit: &Hit) -> Result<Lit, Abort> {
        let e = self.rules.entry(hit.rule).expect("hit refers to a loaded rule");
        match &e.val {
            RuleVal::Static(l) => Ok(l.clone()),
            RuleVal::Tpl(t) => match template::eval(t, &Ctx { caps: &hit.caps, tables: &self.rules.tables }) {
                Ok(v) => Ok(v),
                Err(EvalError::Fail) => Err(Abort::Error(format!("rule {} fails for these captures", e.pattern))),
                Err(EvalError::BadNumber(i)) => Err(Abort::Error(format!("arithmetic on capture {i}"))),
                Err(EvalError::Malformed(m)) => Err(Abort::Error(m)),
            },
            RuleVal::LazyTpl(lazy) => {
                let t = self.rules.resolve_lazy_tpl(lazy).map_err(|err| Abort::Error(err.to_string()))?;
                match template::eval(t, &Ctx { caps: &hit.caps, tables: &self.rules.tables }) {
                    Ok(v) => Ok(v),
                    Err(EvalError::Fail) => Err(Abort::Error(format!("rule {} fails for these captures", e.pattern))),
                    Err(EvalError::BadNumber(i)) => Err(Abort::Error(format!("arithmetic on capture {i}"))),
                    Err(EvalError::Malformed(m)) => Err(Abort::Error(m)),
                }
            }
            RuleVal::Unported(reason) => match crate::native::handle(hit.rule.list, &e.pattern, &hit.caps, &self.rules) {
                Some(v) => Ok(v),
                None => Err(Abort::Unported(hit.rule, reason.clone())),
            },
        }
    }

    /// Port of `parseMod(line, order)`. Returns `(modList, extra)` like the Lua function.
    // @spec CAP-03#6.2, CAP-03#7
    fn parse_mod(&self, line0: &[u8], order: u8, fired: &mut Vec<RuleId>) -> Result<(Option<Lit>, Option<Vec<u8>>), Abort> {
        let lower = luapat::lower(line0);
        // Jewel functions (radius / threshold records consumed by CAP-04).
        let jl = self.rules.list(ListId::JewelFunc);
        for (i, e) in jl.entries.iter().enumerate() {
            if let Ok(Some(f)) = e.compiled.find(&lower) {
                if !f.caps.is_empty() {
                    fired.push(RuleId { list: ListId::JewelFunc, index: i as u32 });
                    let caps: Vec<Lit> = f
                        .caps
                        .iter()
                        .take(5)
                        .map(|c| match *c {
                            Cap::Str(a, b) => Lit::Str(String::from_utf8_lossy(&lower[a..b]).into_owned()),
                            Cap::Pos(p) => Lit::Num(p as f64),
                        })
                        .collect();
                    return Ok((Some(self.jewel_func(&e.val, &e.pattern, caps)), None));
                }
            }
        }
        let lower_s = String::from_utf8_lossy(&lower).into_owned();
        if let Some((i, e)) = jl.get(&lower_s) {
            fired.push(RuleId { list: ListId::JewelFunc, index: i as u32 });
            return Ok((Some(self.jewel_func(&e.val, &e.pattern, Vec::new())), None));
        }
        if let Some((i, _)) = self.rules.list(ListId::Unsupported).get(&lower_s) {
            fired.push(RuleId { list: ListId::Unsupported, index: i as u32 });
            return Ok((Some(Lit::Table(LitTable::new())), Some(line0.to_vec())));
        }
        // Special-case table: whole-line matches only.
        if let Some(hit) = self.scan(line0, ListId::Special, false) {
            if hit.rest.is_empty() {
                fired.push(hit.rule);
                let v = self.rule_value(&hit)?;
                return Ok((if v.is_nil() { None } else { Some(v) }, None));
            }
        }
        // Add-to-cluster-jewel special (case-sensitive on the original line).
        if let Ok(Some(f)) = luapat::find(line0, b"^Added Small Passive Skills also grant: (.+)$", 0) {
            if let Some(Cap::Str(a, b)) = f.caps.first() {
                let text = String::from_utf8_lossy(&line0[*a..*b]).into_owned();
                let mut list = LitTable::new();
                list.seq.push(create_mod("AddToClusterJewelNode", "LIST", Lit::Str(text), Vec::new()));
                return Ok((Some(Lit::Table(list)), None));
            }
        }
        let mut line = line0.to_vec();
        line.push(b' ');

        // Flag/tag specification at the start of the line.
        let mut pre_flag = Lit::Nil;
        if let Some(hit) = self.scan(&line, ListId::PreFlag, false) {
            fired.push(hit.rule);
            pre_flag = self.rule_value(&hit)?;
            line = hit.rest;
        }
        // Skill name at the start of the line.
        let mut skill_tag = Lit::Nil;
        if let Some(hit) = self.scan(&line, ListId::PreSkillName, false) {
            fired.push(hit.rule);
            skill_tag = self.rule_value(&hit)?;
            line = hit.rest;
        }
        // Modifier form.
        let Some(form_hit) = self.scan(&line, ListId::Form, false) else {
            return Ok((None, Some(line)));
        };
        fired.push(form_hit.rule);
        let form_val = self.rule_value(&form_hit)?;
        let form = form_val.as_str().unwrap_or("").to_string();
        line = form_hit.rest;
        let mut form_cap: Vec<Lit> = form_hit.caps.clone();
        form_cap.resize(5, Lit::Nil);

        // Tags (per-charge, conditionals), up to two.
        let mut mod_tag = Lit::Nil;
        let mut mod_tag2 = Lit::Nil;
        if let Some(hit) = self.scan(&line, ListId::ModTag, false) {
            fired.push(hit.rule);
            mod_tag = self.tag_value(&hit)?;
            line = hit.rest;
        }
        if mod_tag.truthy() {
            if let Some(hit) = self.scan(&line, ListId::ModTag, false) {
                fired.push(hit.rule);
                mod_tag2 = self.tag_value(&hit)?;
                line = hit.rest;
            }
        }

        // Modifier name and skill name.
        if order == 2 && !skill_tag.truthy() {
            if let Some(hit) = self.scan(&line, ListId::SkillName, false) {
                fired.push(hit.rule);
                skill_tag = self.rule_value(&hit)?;
                line = hit.rest;
            }
        }
        let mut mod_name = Lit::Nil;
        let typed_name = |this: &Self, line: &mut Vec<u8>, list: ListId, fired: &mut Vec<RuleId>| -> Result<Option<Lit>, Abort> {
            match this.scan(line, list, true) {
                Some(hit) => {
                    fired.push(hit.rule);
                    let v = this.rule_value(&hit)?;
                    *line = hit.rest;
                    Ok(Some(v))
                }
                None => Ok(None),
            }
        };
        match form.as_str() {
            "PEN" | "BASECOST" | "TOTALCOST" => {
                let list = match form.as_str() {
                    "PEN" => ListId::Pen,
                    "BASECOST" => ListId::BaseCost,
                    _ => ListId::Cost,
                };
                match typed_name(self, &mut line, list, fired)? {
                    Some(v) => mod_name = v,
                    None => return Ok((Some(Lit::Table(LitTable::new())), Some(line))),
                }
                typed_name(self, &mut line, ListId::ModName, fired)?;
            }
            "FLAG" => {
                match self.scan(&line, ListId::FlagTypes, false) {
                    Some(hit) => {
                        fired.push(hit.rule);
                        form_cap[0] = self.rule_value(&hit)?;
                        line = hit.rest;
                    }
                    None => return Ok((None, Some(line))),
                }
                if let Some(v) = typed_name(self, &mut line, ListId::ModName, fired)? {
                    mod_name = v;
                }
            }
            _ => {
                if let Some(v) = typed_name(self, &mut line, ListId::ModName, fired)? {
                    mod_name = v;
                }
            }
        }
        if order == 1 && !skill_tag.truthy() {
            if let Some(hit) = self.scan(&line, ListId::SkillName, false) {
                fired.push(hit.rule);
                skill_tag = self.rule_value(&hit)?;
                line = hit.rest;
            }
        }
        // Flags.
        let mut mod_flag = Lit::Nil;
        if let Some(hit) = self.scan(&line, ListId::ModFlag, true) {
            fired.push(hit.rule);
            mod_flag = self.rule_value(&hit)?;
            line = hit.rest;
        }

        // Value and type according to form.
        let mut mod_value = match cap_number(Some(&form_cap[0])) {
            Some(n) => Lit::Num(n),
            None => form_cap[0].clone(),
        };
        let mut mod_type = Lit::Str("BASE".into());
        let mut mod_suffix = Lit::Nil;
        let mut extra_tags = Lit::Nil;
        let suffix = |this: &Self, line: &mut Vec<u8>, fired: &mut Vec<RuleId>| -> Result<Lit, Abort> { Ok(typed_name(this, line, ListId::Suffix, fired)?.unwrap_or(Lit::Nil)) };
        let hand_tag = || Lit::Table(LitTable::new().with("tag", LitTable::new().with("type", "Condition").with("var", "{Hand}Attack")));
        let dmg_type = |this: &Self, key: &Lit| -> Option<Lit> {
            key.as_str().and_then(|k| this.rules.list(ListId::DmgTypes).get(k)).map(|(_, e)| match &e.val {
                RuleVal::Static(l) => l.clone(),
                _ => Lit::Nil,
            })
        };
        let lookup = |this: &Self, list: ListId, key: &Lit| -> Lit {
            key.as_str()
                .and_then(|k| this.rules.list(list).get(k))
                .map(|(_, e)| match &e.val {
                    RuleVal::Static(l) => l.clone(),
                    _ => Lit::Nil,
                })
                .unwrap_or(Lit::Nil)
        };
        let pair = |a: Option<f64>, b: Option<f64>| {
            let mut t = LitTable::new();
            match (a, b) {
                (Some(a), Some(b)) => t.seq = vec![Lit::Num(a), Lit::Num(b)],
                (Some(a), None) => t.seq = vec![Lit::Num(a)],
                (None, Some(b)) => t.set("2", Lit::Num(b)),
                (None, None) => {}
            }
            Lit::Table(t)
        };
        match form.as_str() {
            "INC" => mod_type = "INC".into(),
            "RED" => {
                mod_value = neg(&mod_value)?;
                mod_type = "INC".into();
            }
            "MORE" => mod_type = "MORE".into(),
            "LESS" => {
                mod_value = neg(&mod_value)?;
                mod_type = "MORE".into();
            }
            "BASE" | "GAIN" | "GRANTS_GLOBAL" => mod_suffix = suffix(self, &mut line, fired)?,
            "LOSE" => {
                mod_value = neg(&mod_value)?;
                mod_suffix = suffix(self, &mut line, fired)?;
            }
            "GRANTS" => {
                extra_tags = hand_tag();
                mod_suffix = suffix(self, &mut line, fired)?;
            }
            "REMOVES" => {
                mod_value = neg(&mod_value)?;
                extra_tags = hand_tag();
                mod_suffix = suffix(self, &mut line, fired)?;
            }
            "CHANCE" => {}
            "REGENPERCENT" => {
                mod_name = lookup(self, ListId::Regen, &form_cap[1]);
                mod_suffix = "Percent".into();
            }
            "REGENFLAT" => mod_name = lookup(self, ListId::Regen, &form_cap[1]),
            "DEGENPERCENT" => {
                mod_name = lookup(self, ListId::Degen, &form_cap[1]);
                mod_suffix = "Percent".into();
            }
            "DEGENFLAT" => mod_name = lookup(self, ListId::Degen, &form_cap[1]),
            "DEGEN" => {
                let Some(dt) = dmg_type(self, &form_cap[1]) else {
                    return Ok((Some(Lit::Table(LitTable::new())), Some(line)));
                };
                mod_name = Lit::Str(concat_str(&dt)? + "Degen");
                mod_suffix = "".into();
            }
            "DMG" | "DMGATTACKS" | "DMGSPELLS" | "DMGTHORNS" | "DMGBOTH" => {
                let Some(dt) = dmg_type(self, &form_cap[2]) else {
                    return Ok((Some(Lit::Table(LitTable::new())), Some(line)));
                };
                let dt = concat_str(&dt)?;
                mod_value = pair(cap_number(Some(&form_cap[0])), cap_number(Some(&form_cap[1])));
                mod_name = Lit::Table(LitTable { seq: vec![Lit::Str(format!("{dt}Min")), Lit::Str(format!("{dt}Max"))], map: Default::default() });
                if !mod_flag.truthy() {
                    mod_flag = match form.as_str() {
                        "DMGATTACKS" => LitTable::new().with("keywordFlags", KW_ATTACK).into(),
                        "DMGSPELLS" => LitTable::new().with("keywordFlags", KW_SPELL).into(),
                        "DMGTHORNS" => LitTable::new().with("flags", MODFLAG_THORNS).into(),
                        "DMGBOTH" => LitTable::new().with("keywordFlags", or64(KW_ATTACK, KW_SPELL)).into(),
                        _ => Lit::Nil,
                    };
                }
            }
            "DMGTHORNSBASE" => {
                let Some(dt) = dmg_type(self, &form_cap[0]) else {
                    return Ok((Some(Lit::Table(LitTable::new())), Some(line)));
                };
                let dt = concat_str(&dt)?;
                mod_value = Lit::Table(LitTable { seq: vec![Lit::Num(1.0), Lit::Num(1.0)], map: Default::default() });
                let mut n = LitTable { seq: vec![Lit::Str(format!("{dt}Min")), Lit::Str(format!("{dt}Max"))], map: Default::default() };
                n.set("flags", Lit::Num(MODFLAG_THORNS));
                mod_name = Lit::Table(n);
                if !mod_flag.truthy() {
                    mod_flag = LitTable::new().with("flags", MODFLAG_THORNS).into();
                }
            }
            "FLAG" => {
                let is_t = mod_value.as_table().is_some();
                mod_name = and_or(is_t, field(&mod_value, "name"), &mod_value);
                mod_type = and_or(is_t, field(&mod_value, "type"), &Lit::Str("FLAG".into()));
                mod_value = and_or(is_t, field(&mod_value, "value"), &Lit::Bool(true));
            }
            "IMMUNE" => {
                match self.immune(&line, &mod_value)? {
                    Some((n, t, v)) => {
                        mod_name = n;
                        mod_type = t;
                        mod_value = v;
                    }
                    None => return Ok((Some(Lit::Table(LitTable::new())), Some(line))),
                }
                line.clear();
            }
            "OVERRIDE" => mod_type = "OVERRIDE".into(),
            "DOUBLED" => {
                let name_str = if mod_name.as_table().is_some() {
                    let s = index(&mod_name, 1).cloned().unwrap_or(Lit::Nil);
                    let mut t = mod_name.as_table().cloned().unwrap_or_default();
                    let dbl = format!("Multiplier:{}Doubled", concat_str(&s)?);
                    if t.seq.len() >= 2 {
                        t.seq[1] = Lit::Str(dbl);
                    } else if t.seq.len() == 1 {
                        t.seq.push(Lit::Str(dbl));
                    } else {
                        t.set("2", Lit::Str(dbl));
                    }
                    mod_name = Lit::Table(t);
                    Some(s)
                } else if mod_name.truthy() {
                    let s = mod_name.clone();
                    mod_name = Lit::Table(LitTable { seq: vec![s.clone(), Lit::Str(format!("Multiplier:{}Doubled", concat_str(&s)?))], map: Default::default() });
                    Some(s)
                } else {
                    None
                };
                if let Some(ns) = name_str {
                    let ns = concat_str(&ns)?;
                    mod_type = Lit::Table(LitTable { seq: vec!["MORE".into(), "OVERRIDE".into()], map: Default::default() });
                    mod_value = Lit::Table(LitTable { seq: vec![Lit::Num(100.0), Lit::Num(1.0)], map: Default::default() });
                    let tag = LitTable::new()
                        .with("type", "Multiplier")
                        .with("var", format!("{ns}Doubled"))
                        .with("globalLimit", 100.0)
                        .with("globalLimitKey", format!("{ns}DoubledLimit"));
                    let mut et = LitTable::new().with("tag", true);
                    et.seq.push(LitTable::new().with("tag", tag).into());
                    extra_tags = Lit::Table(et);
                }
            }
            _ => {}
        }
        if !mod_name.truthy() {
            return Ok((Some(Lit::Table(LitTable::new())), Some(line)));
        }

        // Combine flags and tags.
        let mut flags = 0.0;
        let mut keyword_flags = 0.0;
        let mut tag_list: Vec<Lit> = Vec::new();
        let mut per_mod_tags: Option<Vec<Vec<Lit>>> = None;
        let mut misc: HashMap<String, Lit> = HashMap::new();
        for data in [&mod_name, &pre_flag, &mod_flag, &mod_tag, &mod_tag2, &skill_tag, &extra_tags] {
            let Some(t) = data.as_table() else { continue };
            flags = or64(flags, t.get("flags").and_then(Lit::as_f64).unwrap_or(0.0));
            keyword_flags = or64(keyword_flags, t.get("keywordFlags").and_then(Lit::as_f64).unwrap_or(0.0));
            let first_has = |k: &str| t.at(1).and_then(|x| x.as_table()).and_then(|x| x.get(k)).is_some_and(Lit::truthy);
            if t.get("tag").is_some_and(Lit::truthy) {
                if first_has("tag") {
                    let mut lists = Vec::new();
                    for entry in &t.seq {
                        let mut l = Vec::new();
                        if let Some(tag) = field(entry, "tag") {
                            l.push(tag.clone());
                        }
                        lists.push(l);
                    }
                    per_mod_tags = Some(lists);
                } else {
                    tag_list.push(t.get("tag").cloned().unwrap_or(Lit::Nil));
                }
            } else if t.get("tagList").is_some_and(Lit::truthy) {
                if first_has("tagList") {
                    let mut lists = Vec::new();
                    for entry in &t.seq {
                        lists.push(field(entry, "tagList").map(ipairs).unwrap_or_default());
                    }
                    per_mod_tags = Some(lists);
                } else {
                    tag_list.extend(ipairs(t.get("tagList").unwrap_or(&Lit::Nil)));
                }
            }
            for (k, v) in &t.map {
                misc.insert(k.clone(), v.clone());
            }
        }
        let misc_get = |k: &str| misc.get(k).filter(|v| v.truthy());

        // Generate the modifier list.
        let names = if mod_name.as_table().is_some() { ipairs(&mod_name) } else { vec![mod_name.clone()] };
        let suffix_s = if mod_suffix.truthy() {
            concat_str(&mod_suffix)?
        } else if let Some(s) = misc_get("modSuffix") {
            concat_str(s)?
        } else {
            String::new()
        };
        let mt_is_t = mod_type.as_table().is_some();
        let mv_is_t = mod_value.as_table().is_some();
        let mut mod_list: Vec<Lit> = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let mut m = LitTable::new();
            m.set("name", Lit::Str(concat_str(name)? + &suffix_s));
            m.set("type", and_or(mt_is_t, index(&mod_type, i + 1), &mod_type));
            m.set("value", and_or(mv_is_t, index(&mod_value, i + 1), &mod_value));
            m.set("flags", Lit::Num(flags));
            m.set("keywordFlags", Lit::Num(keyword_flags));
            m.seq = tag_list.clone();
            if let Some(lists) = &per_mod_tags {
                if let Some(l) = lists.get(i) {
                    match l.len() {
                        1 => m.seq.push(l[0].clone()),
                        _ => return Err(Abort::Error("wrong number of arguments to 'insert'".into())),
                    }
                }
            }
            mod_list.push(Lit::Table(m));
        }
        if !mod_list.is_empty() {
            if misc_get("addToAura").is_some() {
                let banner = misc_get("onlyAddToBanners").is_some();
                for m in mod_list.iter_mut() {
                    let tags = if banner {
                        vec![LitTable::new().with("type", "SkillType").with("skillType", self.rules.skill_type_banner.map_or(Lit::Nil, Lit::Num)).into()]
                    } else {
                        Vec::new()
                    };
                    *m = create_mod("ExtraAuraEffect", "LIST", wrap(m.clone(), &[]), tags);
                }
            } else if misc_get("newAura").is_some() {
                let only = misc.get("newAuraOnlyAllies").cloned().unwrap_or(Lit::Nil);
                for m in mod_list.iter_mut() {
                    let mut inner = m.as_table().cloned().unwrap_or_default();
                    let tags = std::mem::take(&mut inner.seq);
                    *m = create_mod("ExtraAura", "LIST", wrap(Lit::Table(inner), &[("onlyAllies", only.clone())]), tags);
                }
            } else if misc_get("addToMinion").is_some() {
                for m in mod_list.iter_mut() {
                    let mut tags = Vec::new();
                    if let Some(t) = misc_get("playerTag") {
                        tags.push(t.clone());
                    }
                    if let Some(t) = misc_get("addToMinionTag") {
                        tags.push(t.clone());
                    }
                    if let Some(l) = misc_get("playerTagList") {
                        tags.extend(ipairs(l));
                    }
                    *m = create_mod("MinionModifier", "LIST", wrap(m.clone(), &[]), tags);
                }
            } else if let Some(skill) = misc_get("addToSkill").cloned() {
                for m in mod_list.iter_mut() {
                    *m = create_mod("ExtraSkillMod", "LIST", wrap(m.clone(), &[]), vec![skill.clone()]);
                }
            } else if misc_get("applyToEnemy").is_some() {
                let actor_enemy = misc_get("actorEnemy").is_some();
                for m in mod_list.iter_mut() {
                    let mut tags = Vec::new();
                    if let Some(t) = misc_get("playerTag") {
                        tags.push(t.clone());
                    }
                    if let Some(l) = misc_get("playerTagList") {
                        tags.extend(ipairs(l));
                    }
                    let mut new_mod = m.clone();
                    if actor_enemy {
                        if let Some(t) = new_mod.as_table_mut() {
                            if let Some(Lit::Table(first)) = t.seq.first_mut() {
                                first.set("actor", Lit::Str("enemy".into()));
                            }
                        }
                    }
                    *m = create_mod("EnemyModifier", "LIST", wrap(new_mod, &[]), tags);
                }
            }
        }
        let extra = has_non_space(&line).then_some(line);
        Ok((Some(Lit::Table(LitTable { seq: mod_list, map: Default::default() })), extra))
    }

    /// Tag rule value: function tags are called with `tonumber(cap1)` or `cap1` — a missing
    /// first capture is a Lua error in PoB2.
    // @spec CAP-03#6.2
    fn tag_value(&self, hit: &Hit) -> Result<Lit, Abort> {
        let e = self.rules.entry(hit.rule).expect("loaded rule");
        if !matches!(e.val, RuleVal::Static(_)) && !matches!(hit.caps.first(), Some(Lit::Str(_))) {
            return Err(Abort::Error("attempt to index a nil value (tagCap[1])".into()));
        }
        self.rule_value(hit)
    }

    /// IMMUNE form: effect words → `<Effect>Immune` flags (PoB2 parseMod IMMUNE branch).
    // @spec CAP-03#6.2
    fn immune(&self, line: &[u8], mod_value: &Lit) -> Result<Option<(Lit, Lit, Lit)>, Abort> {
        let s = String::from_utf8_lossy(line).into_owned();
        let effect_line = s.trim_end_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']).to_ascii_lowercase();
        let words = |x: &str| x.split([' ', '\t', '\n', '\r', '\x0b', '\x0c']).filter(|w| !w.is_empty()).count();
        let num_words = words(&effect_line);
        let multi = effect_line.find(" and ");
        let status = |x: &str| -> String {
            let k = x.to_ascii_lowercase();
            match self.rules.list(ListId::StatusToEffect).get(&k) {
                Some((_, e)) => match &e.val {
                    RuleVal::Static(Lit::Str(v)) => v.clone(),
                    _ => x.to_string(),
                },
                None => x.to_string(),
            }
        };
        if let Some(pos) = multi {
            // `effectLine:match("^(.-) and (.*)")` splits at the first " and ".
            let (pre, post) = (&effect_line[..pos], &effect_line[pos + 5..]);
            if num_words > 3 && (words(pre) > 2 || words(post) > 2) {
                return Ok(None);
            }
            let a = combine_to_upper(&status(pre)) + "Immune";
            let b = combine_to_upper(&status(post)) + "Immune";
            let is_t = mod_value.as_table().is_some();
            let ty = and_or(is_t, field(mod_value, "type"), &Lit::Str("FLAG".into()));
            let val = and_or(is_t, field(mod_value, "value"), &Lit::Bool(true));
            let seq = |a: Lit, b: Lit| Lit::Table(LitTable { seq: vec![a, b], map: Default::default() });
            return Ok(Some((seq(a.into(), b.into()), seq(ty.clone(), ty), seq(val.clone(), val))));
        }
        if !(1..=2).contains(&num_words) || effect_line == "used manually" {
            return Ok(None);
        }
        let is_t = mod_value.as_table().is_some();
        Ok(Some((
            Lit::Str(combine_to_upper(&status(&effect_line)) + "Immune"),
            and_or(is_t, field(mod_value, "type"), &Lit::Str("FLAG".into())),
            and_or(is_t, field(mod_value, "value"), &Lit::Bool(true)),
        )))
    }

    /// `mod("JewelFunc", "LIST", {…})`: PoB stores a Lua closure; the Rust model records the
    /// function type, the matched rule and its captures for CAP-04.
    // @spec CAP-03#6.2, CAP-03#7
    fn jewel_func(&self, val: &RuleVal, pattern: &str, caps: Vec<Lit>) -> Lit {
        let ft = match val {
            RuleVal::Static(v) => field(v, "jewelFuncType").cloned().unwrap_or(Lit::Nil),
            _ => Lit::Nil,
        };
        let c = LitTable { seq: caps.into_iter().map(|c| if let Lit::Num(n) = c { Lit::Str(lua_num_str(n)) } else { c }).collect(), map: Default::default() };
        let v = LitTable::new().with("jewelFuncType", ft).with("jewelFuncRule", pattern).with("caps", c);
        Lit::Table(LitTable { seq: vec![create_mod("JewelFunc", "LIST", v.into(), Vec::new())], map: Default::default() })
    }

    /// Parse one line without the cache: `parseMod(line, 1)`, retried with order 2 when pass 1
    /// leaves a remainder (CAP-03 §6.2 step 7).
    // @spec CAP-03#6.2
    pub fn parse_uncached(&self, line: &str) -> ParseResult {
        let mut fired = Vec::new();
        let mut r = self.parse_mod(line.as_bytes(), 1, &mut fired);
        if let Ok((Some(_), Some(_))) = &r {
            fired.clear();
            r = self.parse_mod(line.as_bytes(), 2, &mut fired);
        }
        let res = self.finish(line, r, fired);
        if self.poe2_extensions && res.status != ParseStatus::Parsed && res.status != ParseStatus::UnresolvedRange {
            // PoB2 #2607: "for each time they have pierced" aliases modTagList's "for each time they've pierced".
            if let Some(norm) = normalize_have_pierced(line) {
                let mut f2 = Vec::new();
                let mut r2 = self.parse_mod(norm.as_bytes(), 1, &mut f2);
                if let Ok((Some(_), Some(_))) = &r2 {
                    f2.clear();
                    r2 = self.parse_mod(norm.as_bytes(), 2, &mut f2);
                }
                let res2 = self.finish(line, r2, f2);
                if res2.status == ParseStatus::Parsed {
                    return res2;
                }
            }
            if let Some(mods) = crate::poe2_ext::try_parse(line) {
                let raw = Lit::Table(LitTable { seq: mods.iter().map(Mod::to_lit).collect(), map: Default::default() });
                return ParseResult { line: line.to_string(), raw: Some(raw), mods, extra: None, status: ParseStatus::Parsed, rule_ids: Vec::new() };
            }
        }
        res
    }

    // @spec CAP-03#6.1, CAP-03#9
    fn finish(&self, line: &str, r: Result<(Option<Lit>, Option<Vec<u8>>), Abort>, rule_ids: Vec<RuleId>) -> ParseResult {
        let lower = line.to_ascii_lowercase();
        let (raw, extra, status) = match r {
            Ok((raw, extra)) => {
                let extra = extra.map(|e| String::from_utf8_lossy(&e).into_owned());
                let status = match (&raw, &extra) {
                    (Some(_), None) => ParseStatus::Parsed,
                    (Some(_), Some(_)) if self.rules.list(ListId::Unsupported).get(&lower).is_some() => ParseStatus::KnownUnsupported,
                    (Some(_), Some(_)) => ParseStatus::Partial,
                    (None, _) if has_range(line) => ParseStatus::UnresolvedRange,
                    (None, _) => ParseStatus::Unparsed,
                };
                (raw, extra, status)
            }
            Err(Abort::Unported(rule, reason)) => (None, Some(line.to_string()), ParseStatus::Unported { rule, reason }),
            Err(Abort::Error(e)) => (None, Some(line.to_string()), ParseStatus::Error(e)),
        };
        let mods = raw.as_ref().map(|r| ipairs(r).iter().filter_map(Mod::from_lit).collect()).unwrap_or_default();
        ParseResult { line: line.to_string(), raw, mods, extra, status, rule_ids }
    }

    /// Parse one line through the process-wide cache (CAP-03 §6.3): read-mostly `RwLock`, and
    /// population is idempotent (a racing fill stores an identical result).
    // @spec CAP-03#6.3
    pub fn parse(&self, line: &str) -> Arc<ParseResult> {
        if let Some(r) = self.cache.read().expect("parse cache poisoned").get(line) {
            return Arc::clone(r);
        }
        let r = Arc::new(self.parse_uncached(line));
        let mut w = self.cache.write().expect("parse cache poisoned");
        Arc::clone(w.entry(line.to_string()).or_insert(r))
    }

    /// Number of cached lines.
    // @spec CAP-03#6.3
    pub fn cache_len(&self) -> usize {
        self.cache.read().expect("parse cache poisoned").len()
    }

    /// Parse an item/rune/jewel/tree text block (CAP-03 §7, §8): GGG markup is stripped,
    /// embedded newlines split into sub-lines (as PoB2's importer does), `Bonded:` lines are
    /// parsed without the prefix and gated by `Condition: CanUseBonded`.
    ///
    /// Like PoB2 `Item:ParseRaw`, a sub-line that does not parse fully is retried joined to the
    /// next one with a space; when the joined text parses fully both lines are consumed and the
    /// result's `line` is `"<line>\n<next>"` (e.g. "Passives in Radius of X can be Allocated" +
    /// "without being connected to your tree").
    // @spec CAP-03#7, CAP-03#8
    pub fn parse_text(&self, text: &str) -> Vec<Arc<ParseResult>> {
        let clean = pob2_data::strip_markup(text);
        let lines: Vec<&str> = clean.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
        let full = |r: &ParseResult| r.raw.is_some() && r.extra.is_none();
        let mut out = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let r = self.parse_item_line(lines[i]);
            if !full(&r) {
                if let Some(next) = lines.get(i + 1) {
                    let comb = self.parse_item_line(&format!("{} {next}", lines[i]));
                    if full(&comb) {
                        let mut c = (*comb).clone();
                        c.line = format!("{}\n{next}", lines[i]);
                        out.push(Arc::new(c));
                        i += 2;
                        continue;
                    }
                }
            }
            out.push(r);
            i += 1;
        }
        out
    }

    /// One item line with `Bonded:` handling.
    // @spec CAP-03#7
    pub fn parse_item_line(&self, line: &str) -> Arc<ParseResult> {
        let Some(rest) = bonded_body(line) else { return self.parse(line) };
        if rest.is_empty() {
            // A bare "Bonded:" header line carries no modifier.
            return Arc::new(ParseResult {
                line: line.to_string(),
                raw: Some(Lit::Table(LitTable::new())),
                mods: Vec::new(),
                extra: None,
                status: ParseStatus::Parsed,
                rule_ids: Vec::new(),
            });
        }
        let inner = self.parse(rest);
        let mut r = (*inner).clone();
        r.line = line.to_string();
        let gate = Tag::condition("CanUseBonded");
        for m in &mut r.mods {
            m.tags.push(gate.clone());
        }
        if let Some(Lit::Table(t)) = &mut r.raw {
            for m in &mut t.seq {
                if let Some(mt) = m.as_table_mut() {
                    mt.seq.push(gate.to_lit());
                }
            }
        }
        Arc::new(r)
    }

    /// Classify an item mod as local (consumed by CAP-05 item math) or global (CAP-03 §6.4).
    // @spec CAP-03#6.4
    pub fn is_local(&self, m: &Mod, cx: LineContext) -> bool {
        crate::local::is_local(m, cx)
    }
}

/// Case-insensitive rewrite of `"for each time they have pierced"` → `"for each time they've pierced"`
/// (PoB2 #2607 `modTagList` alias), returning `None` when the phrase is absent.
// @spec CAP-03#6.2
fn normalize_have_pierced(line: &str) -> Option<String> {
    const NEEDLE: &str = "for each time they have pierced";
    const REPL: &str = "for each time they've pierced";
    let lower = line.to_ascii_lowercase();
    let idx = lower.find(NEEDLE)?;
    let mut out = String::with_capacity(line.len());
    out.push_str(&line[..idx]);
    out.push_str(REPL);
    out.push_str(&line[idx + NEEDLE.len()..]);
    Some(out)
}

/// Body of a `Bonded:` line (`None` when the line is not bonded).
// @spec CAP-03#7
pub fn bonded_body(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("Bonded:")?;
    Some(rest.trim_start())
}

/// PoB2's unsupported-form key: numbers replaced by `{num}` (`[%+%-]?%d+%.?%d*`), the same
/// normalisation the `{n}` template cache and the unparsed-form report use (CAP-03 §6.3).
// @spec CAP-03#6.3
pub fn number_template(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut j = i;
        if matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j < b.len() && b[j] == b'.' {
                j += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            out.push_str("{num}");
            i = j;
            continue;
        }
        let ch_len = line[start..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&line[start..start + ch_len]);
        i = start + ch_len;
    }
    out
}
