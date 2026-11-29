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

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The embedded catalog (patch 0.5.5, verified 2026-11-28).
pub const BUILTIN_JSON: &str = include_str!("../data/poe2_mechanics_0_5_5.json");

/// Lifecycle of a mechanic relative to the current PoE2 patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub enum Status {
    /// Exists in live PoE2 and has no PoE1 counterpart that behaves differently.
    Live,
    /// Exists in live PoE2 but works differently from the PoE1 mechanic of the same name.
    Redesigned,
    /// Announced for PoE2 1.0 (2026-12-11); not in the live game yet.
    Coming1_0,
    /// Exists only in PoE1. Any PoE2 advice that relies on it is a hallucination.
    PoE1Only,
    /// Reported but not verified against the game.
    Unconfirmed,
}

impl Status {
    /// All statuses in declaration order.
    pub const ALL: [Status; 5] = [Status::Live, Status::Redesigned, Status::Coming1_0, Status::PoE1Only, Status::Unconfirmed];

    /// Canonical serialized name.
    // @spec CAP-11#5
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Live => "Live",
            Status::Redesigned => "Redesigned",
            Status::Coming1_0 => "Coming1_0",
            Status::PoE1Only => "PoE1Only",
            Status::Unconfirmed => "Unconfirmed",
        }
    }
}

impl fmt::Display for Status {
    // @spec CAP-11#5
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Status {
    type Err = String;

    /// Case-insensitive; also accepts `coming`, `1.0`, `poe1`, `redesign`.
    // @spec CAP-11#5
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match normalize(s).replace(' ', "").as_str() {
            "live" => Ok(Status::Live),
            "redesigned" | "redesign" => Ok(Status::Redesigned),
            "coming10" | "coming" | "10" => Ok(Status::Coming1_0),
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
    /// Patch the entry describes (`0.5.5`, or `1.0` for announced content).
    pub patch: String,
    pub summary: String,
    pub poe2_formula: Option<String>,
    pub poe1_difference: Option<String>,
    /// Exact `pob2-calc` output/modifier keys this mechanic feeds (e.g. `DeflectChance`).
    pub engine_stats: Vec<String>,
    pub aliases: Vec<String>,
    pub sources: Vec<String>,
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

/// Anti-hallucination warning for a term that is PoE1-only or works differently in PoE2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrapWarning {
    pub term: String,
    pub id: String,
    pub title: String,
    pub status: Status,
    pub patch: String,
    pub message: String,
}

/// Catalog load/validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    // @spec CAP-01#4
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Lowercase, map every non-alphanumeric char to a space, collapse runs of spaces.
/// `"Aldur's  6-Link"` -> `"aldur s 6 link"`.
// @spec CAP-11#5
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
}

/// The loaded, validated, indexed encyclopedia.
#[derive(Debug, Clone)]
pub struct Encyclopedia {
    catalog: Catalog,
    indexed: Vec<Indexed>,
    by_name: BTreeMap<String, usize>,
}

impl Encyclopedia {
    /// The embedded 0.5.5 catalog, parsed once per process.
    // @spec CAP-11#5, CAP-01#4
    pub fn builtin() -> &'static Encyclopedia {
        static BUILTIN: OnceLock<Encyclopedia> = OnceLock::new();
        BUILTIN.get_or_init(|| Encyclopedia::from_json(BUILTIN_JSON).expect("embedded encyclopedia catalog is valid"))
    }

    /// Parse and validate a catalog: unique ids, no name (id/title/alias) shared between entries,
    /// non-empty required strings, entries sorted by nothing in particular (order is not semantic).
    // @spec CAP-01#4
    pub fn from_json(json: &str) -> Result<Encyclopedia, Error> {
        let catalog: Catalog = serde_json::from_str(json).map_err(|e| Error(format!("catalog JSON: {e}")))?;
        Encyclopedia::from_catalog(catalog)
    }

    /// Validate and index an already-parsed catalog.
    // @spec CAP-01#4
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
            indexed.push(Indexed { names, name_words, text: normalize(&text.join(" ")) });
        }
        Ok(Encyclopedia { catalog, indexed, by_name })
    }

    /// Catalog patch (e.g. `0.5.5`).
    // @spec CAP-11#5
    pub fn patch(&self) -> &str {
        &self.catalog.patch
    }

    /// Catalog verification date.
    // @spec CAP-11#5
    pub fn verified(&self) -> &str {
        &self.catalog.verified
    }

    /// The whole catalog (for `--json` export).
    // @spec CAP-11#5
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// All entries in catalog order.
    // @spec CAP-11#5
    pub fn entries(&self) -> &[EncyclopediaEntry] {
        &self.catalog.entries
    }

    /// Exact lookup by id, title or alias; case-, space- and punctuation-insensitive.
    // @spec CAP-11#5
    pub fn lookup(&self, id_or_alias: &str) -> Option<&EncyclopediaEntry> {
        self.by_name.get(&normalize(id_or_alias)).map(|&i| &self.catalog.entries[i])
    }

    /// Ranked search: exact name -> name prefix -> name keywords -> body text, ties by `id` asc.
    /// `category` matches case-insensitively; `limit == 0` means no limit.
    // @spec CAP-11#5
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
    // @spec CAP-11#5
    pub fn resolve(&self, term: &str) -> Option<&EncyclopediaEntry> {
        self.lookup(term).or_else(|| {
            let hit = self.search(term, None, None, 1).into_iter().next()?;
            (hit.match_kind <= MatchKind::Keyword).then(|| self.lookup(hit.id)).flatten()
        })
    }

    /// Anti-hallucination check: `Some(warning)` when `term` names a PoE1-only mechanic or one
    /// that PoE2 redesigned; `None` for live/unknown terms.
    // @spec CAP-11#5
    pub fn check_poe1_trap(&self, term: &str) -> Option<TrapWarning> {
        let e = self.resolve(term)?;
        let message = match e.status {
            Status::PoE1Only => format!(
                "PoE1-ONLY: `{term}` ({}) does not exist in PoE2 {}. {}{}",
                e.title,
                e.patch,
                e.summary,
                e.poe1_difference.as_ref().map(|d| format!(" (PoE1: {d})")).unwrap_or_default()
            ),
            Status::Redesigned => format!(
                "REDESIGNED: `{term}` ({}) works differently in PoE2 {}. {}{}",
                e.title,
                e.patch,
                e.summary,
                e.poe1_difference.as_ref().map(|d| format!(" Do not use PoE1 rules: {d}")).unwrap_or_default()
            ),
            _ => return None,
        };
        Some(TrapWarning { term: term.to_string(), id: e.id.clone(), title: e.title.clone(), status: e.status, patch: e.patch.clone(), message })
    }

    /// Every PoE1-only and redesigned entry, sorted by `id`.
    // @spec CAP-11#5
    pub fn traps(&self) -> Vec<&EncyclopediaEntry> {
        let mut v: Vec<&EncyclopediaEntry> =
            self.catalog.entries.iter().filter(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned)).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

/// JSON Schema of the catalog file.
// @spec CAP-11#5
pub fn catalog_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Catalog)).expect("schema serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    // @spec CAP-01#4
    #[test]
    fn builtin_catalog_is_patch_stamped_and_large_enough() {
        let enc = Encyclopedia::builtin();
        assert_eq!(enc.patch(), "0.5.5");
        assert_eq!(enc.verified(), "2026-11-28");
        assert!(enc.entries().len() >= 35, "only {} entries", enc.entries().len());
        for e in enc.entries() {
            assert!(e.patch == "0.5.5" || (e.patch == "1.0" && e.status == Status::Coming1_0), "{}: patch {}", e.id, e.patch);
            assert!(!e.sources.is_empty(), "{} has no sources", e.id);
        }
    }

    // @spec CAP-01#4
    #[test]
    fn every_status_bucket_is_populated() {
        let enc = Encyclopedia::builtin();
        for s in [Status::Live, Status::Redesigned, Status::Coming1_0, Status::PoE1Only] {
            assert!(enc.entries().iter().any(|e| e.status == s), "no {s} entries");
        }
        for id in ["traps", "shadow-class", "duelist-class"] {
            assert_eq!(enc.lookup(id).unwrap().status, Status::Coming1_0);
        }
    }

    /// Structural guard: every `engine_stats` key must be a real `pob2-calc` stat key (it appears
    /// as a string literal in the calc sources), so the catalog cannot drift from the engine.
    // @spec CAP-01#4
    #[test]
    fn engine_stats_exist_in_pob2_calc() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pob2-calc/src");
        let mut src = String::new();
        for f in std::fs::read_dir(&dir).expect("pob2-calc/src") {
            let p = f.unwrap().path();
            if p.extension().is_some_and(|x| x == "rs") {
                src.push_str(&std::fs::read_to_string(p).unwrap());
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

    // @spec CAP-01#4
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

    // @spec CAP-11#5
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

    // @spec CAP-11#5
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

    // @spec CAP-11#5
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

    // @spec CAP-11#5
    #[test]
    fn search_is_deterministic() {
        let enc = Encyclopedia::builtin();
        let fresh = Encyclopedia::from_json(BUILTIN_JSON).unwrap();
        for q in ["block", "s", "chaos energy shield", "", "flask"] {
            assert_eq!(enc.search(q, None, None, 0), fresh.search(q, None, None, 0), "query {q:?}");
        }
    }

    // @spec CAP-11#5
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
        assert!(enc.check_poe1_trap("traps").is_none(), "coming 1.0 is not a PoE1 trap");
        assert!(enc.check_poe1_trap("zzz unknown").is_none());
        let traps = enc.traps();
        assert!(traps.iter().all(|e| matches!(e.status, Status::PoE1Only | Status::Redesigned)));
        assert!(traps.windows(2).all(|w| w[0].id < w[1].id));
    }

    // @spec CAP-11#5
    #[test]
    fn status_parse_and_display_round_trip() {
        for s in Status::ALL {
            assert_eq!(s.as_str().parse::<Status>().unwrap(), s);
            assert_eq!(s.to_string(), s.as_str());
            assert_eq!(serde_json::to_value(s).unwrap(), serde_json::json!(s.as_str()));
        }
        assert_eq!("coming 1.0".parse::<Status>().unwrap(), Status::Coming1_0);
        assert_eq!("poe1".parse::<Status>().unwrap(), Status::PoE1Only);
        assert!("nope".parse::<Status>().is_err());
    }

    // @spec CAP-11#5
    #[test]
    fn json_round_trip_and_schema() {
        let enc = Encyclopedia::builtin();
        let json = serde_json::to_string(enc.catalog()).unwrap();
        let back = Encyclopedia::from_json(&json).unwrap();
        assert_eq!(back.catalog(), enc.catalog());
        let schema = catalog_schema();
        let s = schema.to_string();
        assert!(s.contains("engine_stats") && s.contains("PoE1Only") && s.contains("Coming1_0"));
    }

    // @spec CAP-11#5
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
        assert!(per.as_micros() < 1000, "query round took {per:?}");
    }
}
