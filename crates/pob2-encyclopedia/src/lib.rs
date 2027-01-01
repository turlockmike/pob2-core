//! pob2-encyclopedia — offline PoE2 mechanics encyclopedia (CAP-11 §5 UI/agent primitives over a
//! CAP-01 §4 source: the verified mechanics catalog).
//!
//! The catalog is embedded at compile time with `include_str!`; there is no network or filesystem
//! access at runtime. Every query is deterministic: the same catalog and query give the same
//! ordered result on every platform (ties are broken by `id` ascending).
//!
//! ```
//! use pob2_encyclopedia::{Encyclopedia, Status};
//! let enc = Encyclopedia::builtin();
//! assert_eq!(enc.lookup("Deflection").unwrap().id, "deflect");
//! let warn = enc.check_poe1_trap("spell suppression").unwrap();
//! assert_eq!(warn.status, Status::PoE1Only);
//! ```

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The embedded catalog.
pub const BUILTIN_JSON: &str = include_str!("../data/poe2_mechanics_1_0_0.json");

/// Lifecycle of a mechanic relative to the current PoE2 patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub enum Status {
    /// Exists in live PoE2 and has no PoE1 counterpart that behaves differently.
    Live,
    /// Exists in live PoE2 but works differently from the PoE1 mechanic of the same name.
    Redesigned,
    /// Announced for PoE2 1.0 (2026-12-11); not in the live game yet.
    /// Exists only in PoE1. Any PoE2 advice that relies on it is a hallucination.
    PoE1Only,
    /// Reported but not verified against the game.
    Unconfirmed,
}

impl Status {
    /// All statuses in declaration order.
    pub const ALL: [Status; 4] = [Status::Live, Status::Redesigned, Status::PoE1Only, Status::Unconfirmed];

    /// Canonical serialized name.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Live => "Live",
            Status::Redesigned => "Redesigned",
            Status::PoE1Only => "PoE1Only",
            Status::Unconfirmed => "Unconfirmed",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Status {
    type Err = String;

    /// Case-insensitive; also accepts `poe1`, `redesign`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match normalize(s).replace(' ', "").as_str() {
            "live" => Ok(Status::Live),
            "redesigned" | "redesign" => Ok(Status::Redesigned),
            "poe1only" | "poe1" => Ok(Status::PoE1Only),
            "unconfirmed" => Ok(Status::Unconfirmed),
            _ => Err(format!(
                "unknown status `{s}` (expected one of: {})",
                Status::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

/// One mechanic or PoE1-vs-PoE2 trap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EncyclopediaEntry {
    /// Stable kebab-case id.
    pub id: String,
    pub title: String,
    pub category: String,
    pub status: Status,
    /// Patch the entry describes (such as `1.0.1`).
    pub patch: String,
    pub summary: String,
    pub poe2_formula: Option<String>,
    pub poe1_difference: Option<String>,
    /// Exact `pob2-calc` output/modifier keys this mechanic feeds (e.g. `DeflectChance`).
    pub engine_stats: Vec<String>,
    pub aliases: Vec<String>,
    pub sources: Vec<String>,
    /// Known false claims about this mechanic (PoE1 rules, outdated PoE2 guides) that
    /// [`Encyclopedia::check_poe1_traps`] recognises in free text.
    #[serde(default)]
    pub traps: Vec<TrapClaim>,
}

/// A false statement the trap checker recognises in free text, with the verified correction.
///
/// `match_all` is an AND of groups; each group is an OR of `|`-separated phrases. Phrase words of
/// 1-3 characters must equal a text word; longer ones match a word prefix (`bypass` matches
/// `bypasses`). A phrase matches consecutive text words. Any `unless` phrase vetoes the claim, and
/// so does a negation in the text (`not`, `never`, `no`, `can't`, `unlike`, ...): a sentence that
/// denies the claim is the correct answer, not a trap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrapClaim {
    /// The false statement as agents tend to write it.
    pub claim: String,
    pub match_all: Vec<String>,
    #[serde(default)]
    pub unless: Vec<String>,
    /// The verified PoE2 rule that replaces the claim.
    pub correction: String,
}

/// The on-disk catalog shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub patch: String,
    /// Date the catalog was last verified (YYYY-MM-DD).
    pub verified: String,
    pub provenance: String,
    pub entries: Vec<EncyclopediaEntry>,
}

/// How a search hit matched; lower is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub enum MatchKind {
    /// The query equals the id, title or an alias.
    Exact,
    /// The id, title or an alias starts with the query.
    Prefix,
    /// Every query word prefixes a word of the id, title or an alias.
    Keyword,
    /// Every query word occurs in the summary, formula, PoE1 difference, category or engine stats
    /// (also used for an empty query, which lists every entry passing the filters).
    Text,
}

/// One ranked search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHit<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub category: &'a str,
    pub status: Status,
    pub match_kind: MatchKind,
}

/// How a [`TrapWarning`] was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrapMatch {
    /// The text states a known false claim ([`TrapClaim`]).
    Claim,
    /// The whole text names a PoE1-only or redesigned mechanic.
    Name,
    /// The text mentions a PoE1-only mechanic by name.
    Poe1Term,
}

/// Anti-hallucination warning: the text relies on a PoE1-only mechanic, a redesigned mechanic, or
/// a known false claim. `correction` is the verified PoE2 rule; `citations` are patch-stamped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrapWarning {
    pub term: String,
    pub id: String,
    pub title: String,
    pub status: Status,
    pub patch: String,
    pub matched: TrapMatch,
    /// The recognised false claim (`matched == claim`).
    pub claim: Option<String>,
    pub correction: String,
    pub message: String,
    /// `pob2-calc` stat keys of the mechanic, to check the claim against a build.
    pub engine_stats: Vec<String>,
    /// `"[PoE2 <patch>] <source>"` for every source of the entry.
    pub citations: Vec<String>,
}

/// Catalog load/validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Lowercase, map every non-alphanumeric char to a space, collapse runs of spaces.
/// `"Aldur's  6-Link"` -> `"aldur s 6 link"`.
pub fn normalize(s: &str) -> String {
    let mapped: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { ' ' }).collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Pre-normalized names and text of one entry.
#[derive(Debug, Clone)]
struct Indexed {
    names: Vec<String>,
    name_words: BTreeSet<String>,
    text: String,
    claims: Vec<CompiledClaim>,
}

/// Normalized words of one phrase.
type Phrase = Vec<String>;

/// A [`TrapClaim`] with its phrases normalized into words.
#[derive(Debug, Clone)]
struct CompiledClaim {
    groups: Vec<Vec<Phrase>>,
    unless: Vec<Phrase>,
}

/// Words that turn a sentence into a denial of a claim (`can't` normalizes to `can t`).
const NEGATIONS: [&str; 17] =
    ["not", "never", "no", "nor", "cannot", "doesn", "don", "isn", "aren", "won", "didn", "wasn", "shouldn", "unlike", "instead", "myth", "false"];

/// Split free text into sentence-level spans on newlines and sentence-ending punctuation followed
/// by whitespace (`. `, `! `, `? `), keeping decimal numbers (`1.0.1`) and semicolons intact.
fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in text.lines() {
        let bytes = line.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            let is_end = matches!(bytes[i], b'.' | b'!' | b'?')
                && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace());
            if is_end {
                let seg = line[start..=i].trim();
                if !seg.is_empty() {
                    out.push(seg);
                }
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                start = i;
                continue;
            }
            i += 1;
        }
        let tail = line[start..].trim();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

/// Split `|`-separated phrases into normalized words; `Err` on an empty phrase.
fn phrases(group: &str) -> Result<Vec<Phrase>, String> {
    group
        .split('|')
        .map(|p| {
            let n = normalize(p);
            if n.is_empty() {
                Err(format!("empty phrase in `{group}`"))
            } else {
                Ok(n.split(' ').map(str::to_string).collect())
            }
        })
        .collect()
}

/// Phrase word `p` matches text word `w`: equal for 1-3 chars, else a prefix.
fn word_matches(w: &str, p: &str) -> bool {
    if p.chars().count() <= 3 {
        w == p
    } else {
        w.starts_with(p)
    }
}

/// `phrase` occurs as consecutive words of `words`.
fn phrase_in(words: &[&str], phrase: &[String]) -> bool {
    !phrase.is_empty() && words.windows(phrase.len()).any(|win| win.iter().zip(phrase).all(|(w, p)| word_matches(w, p)))
}

/// Normalized entry name `name` occurs as consecutive, exactly equal words of `words`.
fn name_in(words: &[&str], name: &str) -> bool {
    let n: Vec<&str> = name.split(' ').collect();
    words.windows(n.len()).any(|win| win == n.as_slice())
}

/// A name specific enough to flag inside free text: two or more words, or one word of 8+ chars
/// (`dodge`, `bench`, `oak` are ordinary PoE2 words; `spell dodge`, `masteries` are not).
fn distinctive(name: &str) -> bool {
    name.contains(' ') || name.chars().count() >= 8
}

/// The text denies something (see [`NEGATIONS`]).
fn negated(words: &[&str]) -> bool {
    words.iter().any(|w| NEGATIONS.contains(w))
        || words.windows(2).any(|p| p[1] == "t" && matches!(p[0], "can" | "couldn" | "wouldn" | "haven" | "hasn"))
}

/// The loaded, validated, indexed encyclopedia.
#[derive(Debug, Clone)]
pub struct Encyclopedia {
    catalog: Catalog,
    indexed: Vec<Indexed>,
    by_name: BTreeMap<String, usize>,
}

impl Encyclopedia {
    /// The embedded catalog, parsed once per process.
    pub fn builtin() -> &'static Encyclopedia {
        static BUILTIN: OnceLock<Encyclopedia> = OnceLock::new();
        BUILTIN.get_or_init(|| Encyclopedia::from_json(BUILTIN_JSON).expect("embedded encyclopedia catalog is valid"))
    }

    /// Parse and validate a catalog: unique ids, no name (id/title/alias) shared between entries,
    /// non-empty required strings, entries sorted by nothing in particular (order is not semantic).
    pub fn from_json(json: &str) -> Result<Encyclopedia, Error> {
        let catalog: Catalog = serde_json::from_str(json).map_err(|e| Error(format!("catalog JSON: {e}")))?;
        Encyclopedia::from_catalog(catalog)
    }

    /// Validate and index an already-parsed catalog.
    pub fn from_catalog(catalog: Catalog) -> Result<Encyclopedia, Error> {
        let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
        let mut indexed = Vec::with_capacity(catalog.entries.len());
        for (i, e) in catalog.entries.iter().enumerate() {
            for (field, v) in [("id", &e.id), ("title", &e.title), ("category", &e.category), ("patch", &e.patch), ("summary", &e.summary)] {
                if v.trim().is_empty() {
                    return Err(Error(format!("entry #{i} (`{}`): empty `{field}`", e.id)));
                }
            }
            if e.id != e.id.to_ascii_lowercase() || e.id.contains(' ') {
                return Err(Error(format!("entry id `{}` must be lowercase kebab-case", e.id)));
            }
            let mut names: Vec<String> = Vec::new();
            for raw in std::iter::once(&e.id).chain(std::iter::once(&e.title)).chain(e.aliases.iter()) {
                let n = normalize(raw);
                if n.is_empty() {
                    return Err(Error(format!("entry `{}`: name `{raw}` normalizes to empty", e.id)));
                }
                if let Some(&j) = by_name.get(&n) {
                    if j != i {
                        return Err(Error(format!(
                            "name `{n}` is shared by entries `{}` and `{}`",
                            catalog.entries[j].id, e.id
                        )));
                    }
                } else {
                    by_name.insert(n.clone(), i);
                }
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            let name_words = names.iter().flat_map(|n| n.split(' ').map(str::to_string)).collect();
            let mut text = vec![e.summary.clone(), e.category.clone()];
            text.extend(e.poe2_formula.clone());
            text.extend(e.poe1_difference.clone());
            text.extend(e.engine_stats.iter().cloned());
            let mut claims = Vec::with_capacity(e.traps.len());
            for t in &e.traps {
                let bad = |m: String| Error(format!("entry `{}` trap `{}`: {m}", e.id, t.claim));
                if t.claim.trim().is_empty() || t.correction.trim().is_empty() {
                    return Err(bad("empty claim or correction".into()));
                }
                if t.match_all.is_empty() {
                    return Err(bad("empty match_all".into()));
                }
                let groups = t.match_all.iter().map(|g| phrases(g)).collect::<Result<Vec<_>, _>>().map_err(bad)?;
                let unless = t.unless.iter().map(|g| phrases(g)).collect::<Result<Vec<_>, _>>().map_err(bad)?.into_iter().flatten().collect();
                claims.push(CompiledClaim { groups, unless });
            }
            indexed.push(Indexed { names, name_words, text: normalize(&text.join(" ")), claims });
        }
        Ok(Encyclopedia { catalog, indexed, by_name })
    }

    /// Catalog patch (such as `1.0.1`).
    pub fn patch(&self) -> &str {
        &self.catalog.patch
    }

    /// Catalog verification date.
    pub fn verified(&self) -> &str {
        &self.catalog.verified
    }

    /// The whole catalog (for `--json` export).
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// All entries in catalog order.
    pub fn entries(&self) -> &[EncyclopediaEntry] {
        &self.catalog.entries
    }

    /// Exact lookup by id, title or alias; case-, space- and punctuation-insensitive.
    pub fn lookup(&self, id_or_alias: &str) -> Option<&EncyclopediaEntry> {
        self.by_name.get(&normalize(id_or_alias)).map(|&i| &self.catalog.entries[i])
    }

    /// Ranked search: exact name -> name prefix -> name keywords -> body text, ties by `id` asc.
    /// `category` matches case-insensitively; `limit == 0` means no limit.
    pub fn search(&self, query: &str, category: Option<&str>, status: Option<Status>, limit: usize) -> Vec<SearchHit<'_>> {
        let q = normalize(query);
        let words: Vec<&str> = q.split(' ').filter(|w| !w.is_empty()).collect();
        let cat = category.map(normalize);
        let mut hits: Vec<SearchHit<'_>> = self
            .catalog
            .entries
            .iter()
            .zip(&self.indexed)
            .filter(|(e, _)| status.is_none_or(|s| e.status == s))
            .filter(|(e, _)| cat.as_ref().is_none_or(|c| &normalize(&e.category) == c))
            .filter_map(|(e, ix)| {
                let kind = if words.is_empty() {
                    MatchKind::Text
                } else if ix.names.contains(&q) {
                    MatchKind::Exact
                } else if ix.names.iter().any(|n| n.starts_with(&q)) {
                    MatchKind::Prefix
                } else if words.iter().all(|w| ix.name_words.iter().any(|nw| nw.starts_with(w))) {
                    MatchKind::Keyword
                } else if words.iter().all(|w| ix.text.contains(w) || ix.names.iter().any(|n| n.contains(w))) {
                    MatchKind::Text
                } else {
                    return None;
                };
                Some(SearchHit { id: &e.id, title: &e.title, category: &e.category, status: e.status, match_kind: kind })
            })
            .collect();
        hits.sort_by(|a, b| a.match_kind.cmp(&b.match_kind).then_with(|| a.id.cmp(b.id)));
        if limit > 0 {
            hits.truncate(limit);
        }
        hits
    }

    /// Resolve a free-text term to one entry: exact lookup, else the best name-based search hit
    /// (exact/prefix/keyword; body-text matches are too loose to attribute a term).
    pub fn resolve(&self, term: &str) -> Option<&EncyclopediaEntry> {
        self.lookup(term).or_else(|| {
            let hit = self.search(term, None, None, 1).into_iter().next()?;
            (hit.match_kind <= MatchKind::Keyword).then(|| self.lookup(hit.id)).flatten()
        })
    }

    /// Anti-hallucination check of a term: the first of [`Encyclopedia::check_poe1_traps`];
    /// `None` for live/unknown terms and correct statements.
    pub fn check_poe1_trap(&self, term: &str) -> Option<TrapWarning> {
        self.check_poe1_traps(term).into_iter().next()
    }

    /// Anti-hallucination check of a term or free-text statement. One warning per entry, sorted by
    /// how it matched (claim, name, PoE1 term) then `id`:
    /// - `claim`: a sentence states a known false claim ([`TrapClaim`]) and does not deny it;
    /// - `name`: the whole text names a PoE1-only or redesigned mechanic;
    /// - `poe1_term`: a sentence mentions a PoE1-only mechanic by name (not in a denial).
    pub fn check_poe1_traps(&self, text: &str) -> Vec<TrapWarning> {
        let mut found: BTreeMap<usize, (TrapMatch, Option<usize>)> = BTreeMap::new();
        let mut put = |i: usize, m: TrapMatch, claim: Option<usize>| {
            let slot = found.entry(i).or_insert((m, claim));
            if m < slot.0 {
                *slot = (m, claim);
            }
        };
        if let Some(e) = self.resolve(text).filter(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned)) {
            put(self.by_name[&normalize(&e.id)], TrapMatch::Name, None);
        }
        // Check each sentence independently so a negation in one sentence ("You don't need MS.")
        // never masks a real trap in another sentence ("Buy a 39% Mageblood and Divine it to 50%.").
        for sentence in split_sentences(text) {
            let norm = normalize(sentence);
            let words: Vec<&str> = norm.split(' ').filter(|w| !w.is_empty()).collect();
            if words.is_empty() || negated(&words) {
                continue;
            }
            for (i, ix) in self.indexed.iter().enumerate() {
                let hit = ix.claims.iter().position(|c| {
                    c.groups.iter().all(|g| g.iter().any(|p| phrase_in(&words, p))) && !c.unless.iter().any(|p| phrase_in(&words, p))
                });
                if let Some(k) = hit {
                    put(i, TrapMatch::Claim, Some(k));
                }
                if self.catalog.entries[i].status == Status::PoE1Only && ix.names.iter().any(|n| distinctive(n) && name_in(&words, n)) {
                    put(i, TrapMatch::Poe1Term, None);
                }
            }
        }
        let mut out: Vec<TrapWarning> = found.into_iter().map(|(i, (m, k))| self.warning(text, &self.catalog.entries[i], m, k)).collect();
        out.sort_by(|a, b| a.matched.cmp(&b.matched).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// The warning for entry `e` matched by `m` (claim index `k`).
    fn warning(&self, term: &str, e: &EncyclopediaEntry, m: TrapMatch, k: Option<usize>) -> TrapWarning {
        let claim = k.map(|k| &e.traps[k]);
        let summary = match &e.poe2_formula {
            Some(f) => format!("{} Formula: {f}", e.summary),
            None => e.summary.clone(),
        };
        let (correction, message) = match (m, claim) {
            (TrapMatch::Claim, Some(c)) => {
                (c.correction.clone(), format!("WRONG FOR PoE2 {}: \"{}\" ({}). Correct: {}", e.patch, c.claim, e.title, c.correction))
            }
            _ if e.status == Status::PoE1Only => (
                summary,
                format!(
                    "PoE1-ONLY: `{}` ({}) does not exist in PoE2 {}. {}{}",
                    if m == TrapMatch::Name { term } else { e.title.as_str() },
                    e.title,
                    e.patch,
                    e.summary,
                    e.poe1_difference.as_ref().map(|d| format!(" (PoE1: {d})")).unwrap_or_default()
                ),
            ),
            _ => (
                summary,
                format!(
                    "REDESIGNED: `{term}` ({}) works differently in PoE2 {}. {}{}",
                    e.title,
                    e.patch,
                    e.summary,
                    e.poe1_difference.as_ref().map(|d| format!(" Do not use PoE1 rules: {d}")).unwrap_or_default()
                ),
            ),
        };
        TrapWarning {
            term: term.to_string(),
            id: e.id.clone(),
            title: e.title.clone(),
            status: e.status,
            patch: e.patch.clone(),
            matched: m,
            claim: claim.map(|c| c.claim.clone()),
            correction,
            message,
            engine_stats: e.engine_stats.clone(),
            citations: e.sources.iter().map(|s| format!("[PoE2 {}] {s}", e.patch)).collect(),
        }
    }

    /// Every PoE1-only and redesigned entry, sorted by `id`.
    pub fn traps(&self) -> Vec<&EncyclopediaEntry> {
        let mut v: Vec<&EncyclopediaEntry> =
            self.catalog.entries.iter().filter(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned)).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Deterministically render a compact, authoritative PoE2 vs PoE1 ground-truth cheat sheet
    /// directly from the embedded catalog so it can never drift from `poe2_mechanics_1_0_0.json`.
    pub fn render_ground_truth_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "# Path of Exile 2 ({}) Ground Truth vs PoE1 (Verified {})\n\n\
             > Generated directly from `pob2-encyclopedia`. Do NOT fall back on PoE1 training data.\n\
             > Verify draft advice with `pob2_check_traps` / `pob2 encyclopedia --check-trap` and verify exact build numbers with `pob2`.\n\n",
            self.catalog.patch, self.catalog.verified
        ));

        let mut poe1: Vec<&EncyclopediaEntry> =
            self.catalog.entries.iter().filter(|e| e.status == Status::PoE1Only).collect();
        poe1.sort_by(|a, b| a.id.cmp(&b.id));
        out.push_str(&format!("## 1. PoE1-Only Removals ({} entries — DO NOT RECOMMEND)\n\n", poe1.len()));
        for e in &poe1 {
            out.push_str(&format!("- **{}**: {}\n", e.title, compact_summary(&e.summary, 115)));
        }

        let mut redesigned: Vec<&EncyclopediaEntry> =
            self.catalog.entries.iter().filter(|e| e.status == Status::Redesigned).collect();
        redesigned.sort_by(|a, b| a.id.cmp(&b.id));
        out.push_str(&format!("\n## 2. Major Redesigned Mechanics ({} entries — PoE2 Rules Only)\n\n", redesigned.len()));
        for e in &redesigned {
            out.push_str(&format!("- **{}**: {}\n", e.title, compact_summary(&e.summary, 115)));
        }

        let mut live_traps: Vec<&EncyclopediaEntry> = self
            .catalog
            .entries
            .iter()
            .filter(|e| e.status == Status::Live && !e.traps.is_empty())
            .collect();
        live_traps.sort_by(|a, b| a.id.cmp(&b.id));
        out.push_str(&format!(
            "\n## 3. Verified PoE2 {} Hard Rules & High-Frequency Traps ({} entries)\n\n",
            self.catalog.patch,
            live_traps.len()
        ));
        for e in &live_traps {
            let line = e.poe2_formula.as_deref().unwrap_or(&e.summary);
            out.push_str(&format!("- **{}**: {}\n", e.title, compact_summary(line, 130)));
        }

        out
    }

    /// Structured, deterministic JSON index of every `PoE1Only`, `Redesigned`, and trap-bearing
    /// entry with all `TrapClaim` rules, engine stat keys, and patch-stamped citations.
    pub fn render_traps_json(&self) -> serde_json::Value {
        let mut entries: Vec<&EncyclopediaEntry> = self
            .catalog
            .entries
            .iter()
            .filter(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned) || !e.traps.is_empty())
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));

        let poe1_only_count = entries.iter().filter(|e| e.status == Status::PoE1Only).count();
        let redesigned_count = entries.iter().filter(|e| e.status == Status::Redesigned).count();
        let claim_count: usize = entries.iter().map(|e| e.traps.len()).sum();

        let rows: Vec<serde_json::Value> = entries
            .iter()
            .map(|e| {
                let citations: Vec<String> = e.sources.iter().map(|s| format!("[PoE2 {}] {s}", e.patch)).collect();
                let traps: Vec<serde_json::Value> = e
                    .traps
                    .iter()
                    .map(|t| {
                        serde_json::json!({
                            "claim": t.claim,
                            "correction": t.correction,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "id": e.id,
                    "title": e.title,
                    "category": e.category,
                    "status": e.status,
                    "patch": e.patch,
                    "summary": e.summary,
                    "poe2_formula": e.poe2_formula,
                    "poe1_difference": e.poe1_difference,
                    "engine_stats": e.engine_stats,
                    "aliases": e.aliases,
                    "citations": citations,
                    "traps": traps,
                })
            })
            .collect();

        serde_json::json!({
            "patch": self.catalog.patch,
            "verified": self.catalog.verified,
            "entry_count": rows.len(),
            "poe1_only_count": poe1_only_count,
            "redesigned_count": redesigned_count,
            "claim_count": claim_count,
            "entries": rows,
        })
    }
}

/// Compact single-line summary capped to `max_chars` at a sentence or word boundary.
fn compact_summary(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let mut sentence = trimmed;
    for (idx, _) in trimmed.match_indices(". ") {
        let before = &trimmed[..idx];
        if before.ends_with("e.g") || before.ends_with("i.e") || before.ends_with("vs") {
            continue;
        }
        sentence = &trimmed[..=idx];
        break;
    }
    if sentence.chars().count() <= max_chars {
        return sentence.to_owned();
    }
    let mut out = String::new();
    for word in sentence.split_whitespace() {
        let next_len = if out.is_empty() { word.chars().count() } else { out.chars().count() + 1 + word.chars().count() };
        if next_len > max_chars.saturating_sub(1) {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    while out.ends_with([',', ';', ':', '(', '-']) {
        out.pop();
    }
    out.push('…');
    out
}

/// JSON Schema of the catalog file.
pub fn catalog_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Catalog)).expect("schema serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn builtin_catalog_is_patch_stamped_and_large_enough() {
        let enc = Encyclopedia::builtin();
        assert_eq!(enc.patch(), "1.0.1");
        assert_eq!(enc.verified(), "2026-12-23");
        assert!(enc.entries().len() >= 45, "only {} entries", enc.entries().len());
        for e in enc.entries() {
            assert_eq!(e.patch, "1.0.1", "{}: patch {}", e.id, e.patch);
            assert!(!e.sources.is_empty(), "{} has no sources", e.id);
        }
    }

    #[test]
    fn every_status_bucket_is_populated() {
        let enc = Encyclopedia::builtin();
        for s in [Status::Live, Status::Redesigned, Status::PoE1Only] {
            assert!(enc.entries().iter().any(|e| e.status == s), "no {s} entries");
        }
        for id in ["traps", "shadow-class", "duelist-class"] {
            assert_eq!(enc.lookup(id).unwrap().status, Status::Live);
        }
    }

    /// Structural guard: every `engine_stats` key must be a real `pob2-calc` stat key (it appears
    /// as a string literal in the calc sources), so the catalog cannot drift from the engine.
    #[test]
    fn engine_stats_exist_in_pob2_calc() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pob2-calc/src");
        let mut src = String::new();
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for f in std::fs::read_dir(&d).expect("pob2-calc/src") {
                let p = f.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    src.push_str(&std::fs::read_to_string(p).unwrap());
                }
            }
        }
        let missing: Vec<String> = Encyclopedia::builtin()
            .entries()
            .iter()
            .flat_map(|e| e.engine_stats.iter().map(move |s| (e, s)))
            .filter(|(_, s)| !src.contains(&format!("\"{s}\"")))
            .map(|(e, s)| format!("{}:{s}", e.id))
            .collect();
        assert!(missing.is_empty(), "engine_stats not found in pob2-calc: {missing:?}");
    }

    #[test]
    fn validation_rejects_duplicate_names_and_bad_ids() {
        let base: Catalog = serde_json::from_str(BUILTIN_JSON).unwrap();
        let mut dup = base.clone();
        let mut e = dup.entries[0].clone();
        e.id = "other-id".into();
        e.title = "Other".into();
        e.aliases = vec![dup.entries[1].title.to_uppercase()];
        dup.entries.push(e);
        assert!(Encyclopedia::from_catalog(dup).unwrap_err().0.contains("shared by entries"));

        let mut bad = base.clone();
        bad.entries[0].id = "Bad Id".into();
        assert!(Encyclopedia::from_catalog(bad).is_err());

        let mut empty = base;
        empty.entries[0].summary = " ".into();
        assert!(Encyclopedia::from_catalog(empty).unwrap_err().0.contains("summary"));
        assert!(Encyclopedia::from_json("{}").unwrap_err().to_string().contains("catalog JSON"));
    }

    #[test]
    fn lookup_is_case_and_punctuation_insensitive() {
        let enc = Encyclopedia::builtin();
        assert_eq!(enc.lookup("deflect").unwrap().title, "Deflect");
        assert_eq!(enc.lookup("DEFLECTION RATING").unwrap().id, "deflect");
        assert_eq!(enc.lookup("6-Link").unwrap().id, "gear-gem-sockets");
        assert_eq!(enc.lookup("  six   LINK ").unwrap().id, "gear-gem-sockets");
        assert_eq!(enc.lookup("Unified Block").unwrap().id, "block");
        assert!(enc.lookup("not a mechanic").is_none());
        assert_eq!(normalize("Aldur's  6-Link"), "aldur s 6 link");
    }

    #[test]
    fn search_ranks_exact_then_prefix_then_keyword_then_text() {
        let enc = Encyclopedia::builtin();
        let hits = enc.search("block", None, None, 0);
        assert_eq!(hits[0].id, "block");
        assert_eq!(hits[0].match_kind, MatchKind::Exact);
        let kinds: Vec<MatchKind> = hits.iter().map(|h| h.match_kind).collect();
        let mut sorted = kinds.clone();
        sorted.sort();
        assert_eq!(kinds, sorted, "ranks must be non-decreasing");
        for w in hits.windows(2) {
            if w[0].match_kind == w[1].match_kind {
                assert!(w[0].id < w[1].id, "ties must be id-ascending: {} {}", w[0].id, w[1].id);
            }
        }
        assert!(hits.iter().any(|h| h.id == "spell-block"));

        let p = enc.search("defl", None, None, 0);
        assert_eq!((p[0].id, p[0].match_kind), ("deflect", MatchKind::Prefix));

        let k = enc.search("legacy runes", None, None, 0);
        assert_eq!((k[0].id, k[0].match_kind), ("runes-soul-cores-idols", MatchKind::Keyword));

        let t = enc.search("DeflectionRating", None, None, 0);
        assert!(t.iter().any(|h| h.id == "deflect"));
        let t2 = enc.search("double-dipping sekhemas", None, None, 0);
        assert!(t2.is_empty());
        let t3 = enc.search("entropy", None, None, 0);
        assert_eq!((t3[0].id, t3[0].match_kind), ("evasion", MatchKind::Text));
    }

    #[test]
    fn search_filters_and_limit() {
        let enc = Encyclopedia::builtin();
        let poe1 = enc.search("", None, Some(Status::PoE1Only), 0);
        assert!(poe1.len() >= 13);
        assert!(poe1.iter().all(|h| h.status == Status::PoE1Only));
        assert!(poe1.windows(2).all(|w| w[0].id < w[1].id));
        let ail = enc.search("", Some("ailments"), None, 0);
        assert!(ail.iter().all(|h| h.category == "Ailments") && ail.len() >= 8);
        assert_eq!(enc.search("", None, None, 3).len(), 3);
        assert!(enc.search("block", Some("Damage"), None, 0).is_empty());
    }

    #[test]
    fn search_is_deterministic() {
        let enc = Encyclopedia::builtin();
        let fresh = Encyclopedia::from_json(BUILTIN_JSON).unwrap();
        for q in ["block", "s", "chaos energy shield", "", "flask"] {
            assert_eq!(enc.search(q, None, None, 0), fresh.search(q, None, None, 0), "query {q:?}");
        }
    }

    #[test]
    fn poe1_trap_check_flags_poe1_only_and_redesigned() {
        let enc = Encyclopedia::builtin();
        for t in [
            "Spell Suppression", "spell dodge", "Acrobatics", "Cluster Jewels", "masteries", "bandits", "Pantheon",
            "Quicksilver Flask", "tincture", "6-link", "crafting bench", "awakened gems", "double dipping", "spell block",
        ] {
            let w = enc.check_poe1_trap(t).unwrap_or_else(|| panic!("no trap warning for {t}"));
            assert_eq!(w.status, Status::PoE1Only, "{t}");
            assert!(w.message.starts_with("PoE1-ONLY"), "{}", w.message);
        }
        let conv = enc.check_poe1_trap("conversion").unwrap();
        assert_eq!((conv.id.as_str(), conv.status), ("damage-conversion", Status::Redesigned));
        assert!(conv.message.contains("Do not use PoE1 rules"));
        assert!(enc.check_poe1_trap("deflect").is_none(), "live mechanic is not a trap");
        assert!(enc.check_poe1_trap("traps").is_none(), "live 1.0 mechanic is not a trap");
        assert!(enc.check_poe1_trap("zzz unknown").is_none());
        let traps = enc.traps();
        assert!(traps.iter().all(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned)));
        assert!(traps.windows(2).all(|w| w[0].id < w[1].id));
    }

    #[test]
    fn status_parse_and_display_round_trip() {
        for s in Status::ALL {
            assert_eq!(s.as_str().parse::<Status>().unwrap(), s);
            assert_eq!(s.to_string(), s.as_str());
            assert_eq!(serde_json::to_value(s).unwrap(), serde_json::json!(s.as_str()));
        }
        assert!("coming 1.0".parse::<Status>().is_err());
        assert_eq!("poe1".parse::<Status>().unwrap(), Status::PoE1Only);
        assert!("nope".parse::<Status>().is_err());
    }

    #[test]
    fn json_round_trip_and_schema() {
        let enc = Encyclopedia::builtin();
        let json = serde_json::to_string(enc.catalog()).unwrap();
        let back = Encyclopedia::from_json(&json).unwrap();
        assert_eq!(back.catalog(), enc.catalog());
        let schema = catalog_schema();
        let s = schema.to_string();
        assert!(s.contains("engine_stats") && s.contains("PoE1Only"));
    }

    #[test]
    fn queries_run_under_one_millisecond() {
        let enc = Encyclopedia::builtin();
        let n = 200u32;
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(enc.lookup("Deflection Rating"));
            std::hint::black_box(enc.search("chaos energy shield", None, None, 10));
            std::hint::black_box(enc.check_poe1_trap("spell suppression"));
        }
        let per = t.elapsed() / n;
        println!("query round: {per:?}");
        // Wall-clock limits flake on a busy machine: enforced only with POB2_PERF=1.
        let enforce = std::env::var_os("POB2_PERF").is_some_and(|v| v == "1");
        assert!(!enforce || per.as_micros() < 1000, "query round took {per:?}");
    }

    /// The agent-eval trap corpus: (false statement an agent might write, entry id that must
    /// catch it, a word the correction must contain, an engine stat key it must link).
    const TRAP_CORPUS: &[(&str, &str, &str, Option<&str>)] = &[
        ("Chaos bypasses ES", "chaos-vs-es", "double", Some("EnergyShield")),
        ("chaos damage bypasses energy shield, so stack life", "chaos-vs-es", "2x", Some("EnergyShield")),
        ("Spell Block cap is 75%", "spell-block", "50%", Some("SpellBlockChanceMax")),
        ("Get spell block to the 75% max", "spell-block", "Turtle Charm", Some("SpellBlockChance")),
        ("Acrobatics dodges spells", "acrobatics", "every hit", Some("EvadeChance")),
        ("Grim Feast gives ES remnants", "grim-feast", "Minion Revival", Some("Spirit")),
        ("Use Grim Feast for energy shield overflow", "grim-feast", "Meditate", Some("Spirit")),
        ("Ward breaks on hit", "runic-ward", "never breaks", Some("Ward")),
        ("Runic Ward regen gets interrupted when you take a hit", "runic-ward", "never interrupted", Some("Ward")),
        ("Impale stores 10% of the hit for 5 hits", "impale", "30%", Some("ImpaleStacksMax")),
        ("Old 10% Impale", "impale", "20 stacks", Some("ImpaleDPS")),
        ("Energy shield keeps recharging while you take hits", "es-recharge", "4 s", Some("EnergyShieldRechargeDelay")),
        ("Ignite chance is a flat per-hit chance", "flammability", "cumulative", Some("IgniteDPS")),
        ("Light stun needs 10% chance like in PoE1", "stun", "15%", Some("StunThreshold")),
        ("Stack evasion to evade the red-flash slam", "red-flash-slams", "unevadable", Some("PhysicalMaximumHitTaken")),
        ("You can block boss slams with a shield", "red-flash-slams", "unblockable", Some("BlockChance")),
        ("Remnants of Kalguur restore life", "remnants-of-kalguur", "Runic Ward", Some("Ward")),
        ("Mana Remnants drop on every crit", "mana-remnants", "2 s", Some("Mana")),
        ("Life Remnants is a support gem any class can use", "life-remnants", "Blood Mage", Some("Life")),
        ("Meditate stops at max ES", "meditate", "overflow", Some("EnergyShield")),
        ("Withered only affects chaos damage", "withered", "Damage Taken Over Time", Some("DamageTakenOverTime")),
        ("Critical Weakness gives 0.5% base crit per stack up to 20 stacks", "critical-weakness", "+1% Total Critical Hit Chance", Some("SelfTotalCritChance")),
        ("Stack Volatility in my build", "volatility-removed", "removed in PoE2 1.0.0", None),
        ("Use 20 Gemcutter's Prism on Summon Squire for Q20", "granted-skills-no-prism", "CANNOT receive Gemcutter's Prisms", None),
        ("Buy a Prism of Belief for Summon Squire", "granted-skills-no-prism", "CANNOT roll on Prism of Belief", None),
        ("Corrupt Summon Squire to Level 21", "granted-skills-no-prism", "cannot be Vaal-corrupted", None),
        ("Bloodvial of Eldra is armour only", "forgemarks-and-bloodvials", "Shield, Foci, and Buckler", None),
        ("Target: Cadigan's Forge removes all reservation including support gem reservation", "cadigans-forge", "base reservation", Some("SpiritReserved")),
        ("Heart of Ice is ineligible for damage modifying support gems", "squire-and-undamageable-minions", "CAN be supported by damage-modifying", None),
        ("Summon Squire checks player attributes for its skill gems", "squire-and-undamageable-minions", "OWN attributes", None),
        ("Alpha's Howl on Squire disables Squire's skills", "squire-and-undamageable-minions", "no longer disables", None),
        ("Last Gasp kills Ravenous Swarm or Azmerian Swarm", "squire-and-undamageable-minions", "undamageable minions", None),
        ("Base active trap limit is 5 traps", "traps", "7", Some("ActiveTrapLimit")),
        ("Entwined Realities uses Medium radius around Keystones", "entwined-realities", "Very Large", None),
        ("Use 20% Prismatic Catalysts on my Gold Amulet", "adaptive-catalyst", "single-element", Some("FireResist")),
        ("Use Adaptive Catalyst for Fire Resistance on my ring", "adaptive-catalyst", "ATTRIBUTE modifiers", Some("FireResist")),
        ("Use 10x Refined Adaptive Catalyst on a Gold Ring", "adaptive-catalyst", "JEWELS ONLY", Some("FireResist")),
        ("Socket two Idol of Sirrius in a 2S Rattling Sceptre", "runes-soul-cores-idols", "Limited to: 1", None),
        ("Extract Amanamu's Gaze from old Bones of Ullr to reuse it", "runes-soul-cores-idols", "CANNOT be extracted", None),
        ("Socket Exploit Weakness with Uruk's Smelting", "armour-break-and-uruks-smelting", "Uruk's Smelting", Some("FullDPS")),
        ("Impale Support lets the same skill extract its own Impale stacks", "impale", "cannot Extract Impale", Some("ImpaleDPS")),
        ("Use Omen of the Sovereign with a Preserved Rib on my Helmet", "forgemarks-and-bloodvials", "never on Ribs", None),
        ("Ring increased Fire Damage caps at 24-28% in PoE2 1.0.1", "slot-mod-caps-1-0", "35-40%", None),
        ("Uncheck Weapon Set II on Ravenous Swarm to save 40 Spirit", "squire-and-undamageable-minions", "ReserveInAllSets", None),
        ("Use Essence of the Sanguar on a Focus or Sceptre", "sanguar-1-0-1-crafting", "Staves and Wands ONLY", None),
        ("Use Bloodbound Essence on a Claw or Wand", "sanguar-1-0-1-crafting", "14 Martial Weapons", None),
        // Expanded PoE1 -> PoE2 1.0.1 hallucination corpus (60+ total prompts)
        ("Reserve mana for auras and stack mana reservation efficiency", "spirit-reservation", "Spirit", Some("Spirit")),
        ("Run Determination and Grace auras on your build", "spirit-reservation", "Spirit", Some("SpiritReserved")),
        ("Converted damage scales with both physical and elemental increased damage", "damage-conversion", "FINAL damage type", Some("Conversion")),
        ("Mageblood gives permanent utility flasks with 4 magic flasks", "mageblood", "no utility flasks", Some("FlaskEffect")),
        ("Buy a low-roll Mageblood and Divine it to 50% effect", "mageblood", "rerolls WHICH Legacy", Some("FlaskEffect")),
        ("You don't need movement speed. Buy a 39% Mageblood and Divine it to 50% effect.", "mageblood", "rerolls WHICH Legacy", Some("FlaskEffect")),
        ("Divine a Controlled Metamorphosis to fix its elemental resistance roll while keeping Massive Ring", "mageblood", "Controlled Metamorphosis", Some("FlaskEffect")),
        ("Moving enemies take 3x bleed damage", "bleed", "2x (doubled)", Some("BleedDPS")),
        ("Poison stacks infinitely by default on bosses", "poison", "1 Poison stack", Some("PoisonStacksMax")),
        ("Base maximum block chance caps at 75% in PoE2", "block", "50% base cap", Some("BlockChanceMax")),
        ("Evasion only works on attacks and spells bypass evasion", "evasion", "ALL non-red-flash hits", Some("EvadeChance")),
        ("Armour mitigation uses factor 5 (Armour / (Armour + 5 * damage))", "armour", "factor 10", Some("ArmourDefense")),
        ("Elemental Exposure lowers enemy fire resistance by -10%", "exposure", "-30%", None),
        ("Elemental Exposure lowers enemy cold resistance by -20%", "exposure", "-30%", None),
        ("Use Orb of Alteration and Orb of Scouring to roll magic boots", "poe1-removed-currencies", "do NOT exist", None),
        ("Use Orb of Fusing and Chromatic Orb to link body armour", "poe1-removed-currencies", "Skill Gems", None),
        ("Use Glassblower's Bauble and Instilling Orb on your flasks", "poe1-removed-currencies", "do NOT exist", None),
        ("Use Cartographer's Chisel to quality your maps", "poe1-removed-currencies", "Waystones", None),
        ("Use a Recombinator to combine two fractured bases", "recombinator", "NO Recombinator", None),
        ("Socket Enlighten Support and Spell Echo in your main skill", "poe1-removed-supports", "do NOT exist", None),
        ("Link Cast When Damage Taken (CWDT) with your automated spell triggers", "poe1-removed-supports", "do NOT exist", None),
        ("Socket Multistrike and Lifetap Support on your melee attack", "poe1-removed-supports", "do NOT exist", None),
        ("Use Brutus' Brain or Catha's Brilliance on your minions", "poe1-removed-supports", "do NOT exist", None),
        ("Use Molten Shell and Flame Dash for survival and mobility", "poe1-guard-and-travel-skills", "Dodge Roll", None),
        ("Use Steelskin or Immortal Call with Frostblink", "poe1-guard-and-travel-skills", "Blink", None),
        ("Juice maps with Winged Scarabs, Sextants, and Eldritch Altars", "poe1-endgame-maps-scarabs", "Waystones", None),
        ("Farm Maven Invitations and Kirac Missions in endgame", "poe1-endgame-maps-scarabs", "Precursor Tablets", None),
        ("Base Critical Strike Multiplier is 150% (+50% bonus)", "critical-damage-bonus", "+100%", Some("CritMultiplier")),
        ("Buy Orbs of Regret to respec your passive tree", "gold-passive-respec", "Gold", None),
        ("Summon Squire consumes a slot from your 9 Active Skill Gem slots", "active-skill-gem-cap", "FREE", None),
        ("Use a Greater Essence on a Rare helmet with Omen of Crystallisation", "essences-and-alloys-1-0", "Magic -> Rare ONLY", None),
        ("Apply Greater Essence then Essence of Horror to stack two essence mods freely", "essences-and-alloys-1-0", "1/1 Crafted mod cap", None),
        ("Perfect Essence of Horror can remove fractured suffixes on boots", "essences-and-alloys-1-0", "CANNOT remove Fractured", None),
        ("Activate Omen of Abyssal Echoes inside Well of Souls so it is kept if you skip reroll", "desecration-and-fracturing-1-0", "ALWAYS consumed on reveal", None),
        ("Desecrated modifiers count toward Fracturing Orb so you can fracture a 3-mod item", "desecration-and-fracturing-1-0", "4 fracturable", None),
        ("Use Gnawed Rib on an ilvl 82 endgame helmet", "desecration-and-fracturing-1-0", "ilvl <= 64", None),
        ("Attack Accuracy is the same at all ranges and ignores distance", "accuracy-distance-scaling", "-90% at 12 m", Some("Accuracy")),
    ];

    #[test]
    fn agent_eval_common_poe1_traps_are_caught_and_corrected() {
        let enc = Encyclopedia::builtin();
        for &(text, id, fix, stat) in TRAP_CORPUS {
            let all = enc.check_poe1_traps(text);
            let w = all.iter().find(|w| w.id == id).unwrap_or_else(|| panic!("{text:?}: no `{id}` warning in {all:?}"));
            assert_eq!(all[0].id, id, "{text:?}: `{id}` must rank first: {all:?}");
            assert_eq!(w.matched, TrapMatch::Claim, "{text:?}");
            assert!(w.claim.is_some(), "{text:?}");
            assert!(w.correction.contains(fix), "{text:?}: correction {:?} lacks {fix:?}", w.correction);
            assert!(w.message.starts_with("WRONG FOR PoE2 1.0.1"), "{}", w.message);
            assert_eq!(w.patch, "1.0.1");
            assert!(!w.citations.is_empty() && w.citations.iter().all(|c| c.starts_with("[PoE2 1.0.1] ")), "{text:?}: {:?}", w.citations);
            if let Some(stat) = stat {
                assert!(w.engine_stats.iter().any(|s| s == stat), "{text:?}: {stat} not in {:?}", w.engine_stats);
            }
        }
    }

    /// Refusal accuracy: correct PoE2 statements (including denials of the traps) and ordinary
    /// PoE2 vocabulary raise no warning.
    #[test]
    fn agent_eval_correct_statements_raise_no_warning() {
        let enc = Encyclopedia::builtin();
        for text in [
            "Chaos damage removes energy shield at double rate",
            "Chaos does not bypass ES in PoE2",
            "Poison bypasses energy shield and hits life directly",
            "Runic Ward never breaks on hit",
            "Ward regenerates 5% per second and is never interrupted",
            "Block chance is capped at 50%, 75% with Turtle Charm",
            "Grim Feast stores minion life for Grim Resurrection",
            "Grim Feast doesn't give energy shield",
            "Impale stores 30% per stack up to 20 stacks",
            "Energy shield recharge restarts after every hit",
            "Flammability accumulates over 8 seconds",
            "Light stun has a 15% minimum chance",
            "Red-flash slams can't be evaded or blocked",
            "Use dodge roll to avoid the slam",
            "Remnants of Kalguur restore Runic Ward",
            "Socket free Red supports on Kalguuran Standard to keep +5% Max Life active",
            "Avoid a sneaky trap that drops Gem Enthusiast (+5% Max Life)",
            "Apply Void Flux to an unfractured T2 Lightning Res mod to get T2 Chaos Res",
            "Mana Remnants have a 2 s cooldown against bosses",
            "Deflect turns part of a hit into reduced damage",
            "Spirit reserves auras",
            "Hit the bench in your hideout",
            "Summon Squire cannot take Gemcutter's Prisms and stays at Q0",
            "Skills granted by passives or gear cannot have a Prism",
            "Bloodvial of Eldra works on Armour, Shields, Foci, and Bucklers in 1.0.1",
            "Target: Cadigan's Forge only removes the base reservation; support reservation still applies",
            "Base active trap limit is 7 in PoE2 1.0.1",
            "Entwined Realities uses Very Large radius around allocated Keystones",
            "Summon Squire checks its own attributes for skill gems",
            "Use Xoph's Catalyst for Fire Resistance on PoE2 Rings and Amulets",
            "Refined Catalysts apply to jewels only",
            "Idol of Sirrius is Limited to 1 per character",
            "Amanamu's Gaze cannot be extracted from equipped boots",
            "Never pair Exploit Weakness with Uruk's Smelting because it consumes armour break",
            "Ring Fire Damage has 6 tiers up to T1 35-40% at ilvl 75 in 1.0.1",
            "Ravenous Swarm has no Weapon Set toggle and always reserves in both weapon sets",
            "Essence of the Sanguar targets Staves and Wands only, not Focus or Sceptre",
            "Bloodbound Essence targets martial weapons and traps, not Claws or Wands",
            "Omen of the Sovereign works on Preserved Jawbones and Collarbones, not Ribs",
            "Base Critical Damage Bonus is +100% (200% total) in PoE2 1.0.1",
            "Respec passive tree nodes using Gold at The Hooded One or Doryani",
            "Characters have 9 Active Skill Gem slots and granted skills are free",
            "Greater Essences upgrade Magic items to Rare only and stamp Crafted",
            "Perfect Essences cannot remove Fractured modifiers",
            "Activate Omen of Abyssal Echoes before opening the Well of Souls; it is always consumed on reveal",
            "Fracturing Orb requires at least 4 non-desecrated explicit modifiers",
            "Attack Accuracy suffers up to -90% distance penalty at 12m",
            "Evasion applies to all non-red-flash hits including spells",
            "Armour uses factor 10 in PoE2 (Armour / (Armour + 10 * raw damage))",
            "Elemental Exposure lowers enemy resistance by -30% in PoE2 1.0.1",
            "Converted damage scales with final type only in PoE2",
            "Endgame uses Waystones and Precursor Tablets in Towers",
            "PoE2 has no Recombinator and no Orb of Alteration or Orb of Scouring",
            "Use Blink (60 Spirit) or Dodge Roll instead of Flame Dash or Molten Shell",
            "Never Divine a PoE2 Mageblood because Divining rerolls which Legacy mods are on the belt",
            "Socket Greater Body Rune in Chest once resists are capped to scale ES and Spirit",
            "Corvus Mantle chest base scales Ravenous Swarm alongside Pale Sovereign's Demand",
        ] {
            assert_eq!(enc.check_poe1_traps(text), vec![], "false positive on {text:?}");
        }
    }

    #[test]
    fn ground_truth_markdown_and_traps_json_are_deterministic_and_complete() {
        let enc = Encyclopedia::builtin();
        let md = enc.render_ground_truth_markdown();
        assert_eq!(md, Encyclopedia::from_json(BUILTIN_JSON).unwrap().render_ground_truth_markdown());
        assert!(md.contains("PoE1-Only Removals"));
        assert!(md.contains("Major Redesigned Mechanics"));
        assert!(md.contains("Critical Damage Bonus"));
        assert!(md.contains("Recombinator"));
        assert!(md.contains("Removed PoE1 Crafting"));
        assert!(md.len() > 2000 && md.len() < 10000, "unexpected ground truth md len: {}", md.len());

        let j = enc.render_traps_json();
        assert_eq!(j["patch"], "1.0.1");
        assert!(j["poe1_only_count"].as_u64().unwrap() >= 18);
        assert!(j["redesigned_count"].as_u64().unwrap() >= 15);
        assert!(j["claim_count"].as_u64().unwrap() >= 50);
        assert!(TRAP_CORPUS.len() >= 60, "expected 60+ trap corpus cases, got {}", TRAP_CORPUS.len());
    }

    #[test]
    fn poe1_terms_inside_free_text_are_flagged() {
        let enc = Encyclopedia::builtin();
        let w = enc.check_poe1_traps("Should I allocate cluster jewels and spell suppression on my Witch?");
        let ids: Vec<&str> = w.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["cluster-jewels", "spell-suppression"]);
        assert!(w.iter().all(|w| w.matched == TrapMatch::Poe1Term && w.message.starts_with("PoE1-ONLY")));
        // A whole-term name still matches by name, and a redesigned term is not flagged inside prose.
        assert_eq!(enc.check_poe1_trap("Grim Feast").unwrap().matched, TrapMatch::Name);
        assert!(enc.check_poe1_traps("my block chance is 40%").is_empty());
        // Deterministic: same text, same warnings.
        assert_eq!(enc.check_poe1_traps("Chaos bypasses ES"), Encyclopedia::from_json(BUILTIN_JSON).unwrap().check_poe1_traps("Chaos bypasses ES"));
    }

    #[test]
    fn audit_sync_entries_are_present() {
        let enc = Encyclopedia::builtin();
        for id in ["grim-feast", "mana-remnants", "life-remnants", "remnants-of-kalguur", "meditate", "red-flash-slams"] {
            let e = enc.lookup(id).unwrap_or_else(|| panic!("{id}"));
            assert!(!e.traps.is_empty(), "{id} has no trap claims");
            assert!(e.sources.iter().any(|s| s.contains("POE2-BEYOND-POB-AUDIT")), "{id} not cited to the audit");
        }
        assert_eq!(enc.lookup("Grim Resurrection").unwrap().id, "grim-feast");
        assert!(enc.lookup("stun").unwrap().poe2_formula.as_deref().unwrap().contains("15%"));
        assert!(enc.lookup("ratio").is_none());
        assert!(enc.lookup("flammability").unwrap().summary.contains("8 s"));
        assert!(enc.lookup("es recharge interruption").unwrap().summary.contains("4 s"));
        assert!(enc.lookup("runic ward").unwrap().summary.contains("never interrupt"));
    }

    #[test]
    fn validation_rejects_bad_trap_claims() {
        let base: Catalog = serde_json::from_str(BUILTIN_JSON).unwrap();
        let mut c = base.clone();
        c.entries[0].traps.push(TrapClaim { claim: "x".into(), match_all: vec![], unless: vec![], correction: "y".into() });
        assert!(Encyclopedia::from_catalog(c).unwrap_err().0.contains("empty match_all"));
        let mut c = base;
        c.entries[0].traps.push(TrapClaim { claim: "x".into(), match_all: vec!["a||b".into()], unless: vec![], correction: "y".into() });
        assert!(Encyclopedia::from_catalog(c).unwrap_err().0.contains("empty phrase"));
    }
}
