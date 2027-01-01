//! CAP-11 §8 `search` over the loaded Data Pack: deterministic, case-insensitive (Unicode simple
//! case folding, char by char) substring search across tree nodes (name and stat lines), gems,
//! uniques (name and lines), item bases and runes (name and lines).
//!
//! Every hit carries `match_spans` in **code-point** offsets into the matched field (`name`,
//! `stats.<i>`, `lines.<i>`). Ranking is a total order: exact name, then name prefix, then name
//! substring, then a text-line match; then (nodes with a build) allocated / path distance with
//! unreachable last; then name, domain and id ascending.

use pob2_data::Pack;
use pob2_sdk::{ErrorObject, MatchSpan, NodeRef, SearchHit};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Domains `search` serves; `all` = every one of them.
pub const SEARCH_DOMAINS: [&str; 6] = ["nodes", "gems", "uniques", "bases", "runes", "spectres"];

/// Default `limit` (CAP-11 §6.2).
pub const DEFAULT_LIMIT: u32 = 20;

/// Simple case folding of one code point (multi-char lowercase mappings keep the original, so
/// offsets stay code-point exact on every platform and locale).
fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// Folded code points of `s`.
pub fn folded(s: &str) -> Vec<char> {
    s.chars().map(fold).collect()
}

/// First code-point span of `needle` in `hay` (both folded).
pub fn find_span(hay: &[char], needle: &[char]) -> Option<(u32, u32)> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle).map(|i| (i as u32, (i + needle.len()) as u32))
}

/// Node annotation of a build: `(allocated, path distance)` of a node hash.
pub type NodeAnnot<'a> = &'a dyn Fn(u32) -> Option<(bool, Option<u32>)>;

/// One ranked candidate.
struct Ranked {
    score: u32,
    /// Nodes with a build: 0 allocated, 1 + dist reachable, `u32::MAX` unreachable.
    dist_key: u32,
    domain: &'static str,
    id_key: String,
    hit: SearchHit,
}

/// The `name` span and rank of a name (0 exact, 1 prefix, 2 substring).
fn name_match(name: &str, q: &[char]) -> Option<(u32, MatchSpan)> {
    let f = folded(name);
    let (start, end) = find_span(&f, q)?;
    let score = if f.len() == q.len() { 0 } else if start == 0 { 1 } else { 2 };
    Some((score, MatchSpan { field: "name".into(), start, end }))
}

/// Spans of the text lines that contain `q` (`<prefix>.<i>`).
fn line_spans<'a>(lines: impl Iterator<Item = &'a str>, prefix: &str, q: &[char]) -> Vec<MatchSpan> {
    lines.enumerate().filter_map(|(i, l)| find_span(&folded(l), q).map(|(start, end)| MatchSpan { field: format!("{prefix}.{i}"), start, end })).collect()
}

/// A plain hit.
fn hit(id: NodeRef, name: &str, domain: &str, spans: Vec<MatchSpan>, other: BTreeMap<String, Value>) -> SearchHit {
    SearchHit { id, name: name.to_owned(), node_type: None, alloc: None, dist: None, stats: None, domain: Some(domain.to_owned()), match_spans: Some(spans), other }
}

/// Domains named by `in` (default `nodes`); `bad_args` for an unknown one.
pub fn domains(domain: Option<&str>) -> Result<Vec<&'static str>, ErrorObject> {
    match domain.unwrap_or("nodes").trim() {
        "all" => Ok(SEARCH_DOMAINS.to_vec()),
        d => SEARCH_DOMAINS.iter().find(|x| **x == d).map(|x| vec![*x]).ok_or_else(|| {
            ErrorObject::bad_args(format!("search: in must be one of {} or all, got {d:?}", SEARCH_DOMAINS.join(", "))).with_data(json!({ "in": d, "supported": SEARCH_DOMAINS }))
        }),
    }
}

/// Search `query` in `domains` of `pack` (`tree_version`: node tree, default the latest).
/// `annot` annotates node hits with the build's `alloc` / `dist`.
pub fn search(pack: &Pack, query: &str, domains: &[&'static str], tree_version: Option<&str>, limit: usize, annot: Option<NodeAnnot<'_>>) -> Vec<SearchHit> {
    let q = folded(query.trim());
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut out: Vec<Ranked> = Vec::new();
    for &d in domains {
        match d {
            "nodes" => {
                let version = tree_version.unwrap_or(&pack.header().latest_tree_version).to_owned();
                let Some(tree) = pack.tree(&version) else { continue };
                for n in &tree.nodes {
                    let name = pack.str(n.name);
                    if name.is_empty() {
                        continue;
                    }
                    let stats: Vec<String> = n.stats.iter().map(|&s| pack.str(s).to_owned()).collect();
                    let nm = name_match(name, &q);
                    let mut spans: Vec<MatchSpan> = nm.iter().map(|(_, s)| s.clone()).collect();
                    spans.extend(line_spans(stats.iter().map(String::as_str), "stats", &q));
                    if spans.is_empty() {
                        continue;
                    }
                    let score = nm.map(|(s, _)| s).unwrap_or(3);
                    let a = annot.and_then(|f| f(n.hash));
                    let dist_key = match a {
                        Some((true, _)) => 0,
                        Some((false, Some(d))) => d.saturating_add(1),
                        _ if annot.is_some() => u32::MAX,
                        _ => 0,
                    };
                    let h = SearchHit {
                        id: NodeRef::Id(n.hash),
                        name: name.to_owned(),
                        node_type: Some(n.kind.as_str().to_owned()),
                        alloc: a.map(|(al, _)| al),
                        dist: a.map(|(al, d)| if al { Some(0) } else { d }),
                        stats: Some(stats),
                        domain: Some(d.to_owned()),
                        match_spans: Some(spans),
                        other: BTreeMap::new(),
                    };
                    out.push(Ranked { score, dist_key, domain: d, id_key: format!("{:010}", n.hash), hit: h });
                }
            }
            "gems" => {
                for g in &pack.skills().gems {
                    if g.tags.iter().any(|&t| pack.str(t).eq_ignore_ascii_case("legacy")) {
                        continue;
                    }
                    let name = pack.str(g.name);
                    let Some((score, span)) = name_match(name, &q) else { continue };
                    let id = pack.str(g.id).to_owned();
                    let mut other = BTreeMap::new();
                    other.insert("support".to_owned(), json!(g.support));
                    if let Some(t) = pack.opt_str(g.gem_type) {
                        other.insert("gem_type".to_owned(), json!(t));
                    }
                    out.push(Ranked { score, dist_key: 0, domain: d, id_key: id.clone(), hit: hit(NodeRef::Text(id), name, d, vec![span], other) });
                }
            }
            "bases" => {
                for b in pack.items().bases.iter().filter(|b| !b.hidden) {
                    let name = pack.str(b.name);
                    let Some((score, span)) = name_match(name, &q) else { continue };
                    let other = BTreeMap::from([("item_type".to_owned(), json!(pack.str(b.item_type)))]);
                    out.push(Ranked { score, dist_key: 0, domain: d, id_key: name.to_owned(), hit: hit(NodeRef::Text(name.to_owned()), name, d, vec![span], other) });
                }
            }
            "uniques" => {
                for u in &pack.items().uniques {
                    let name = pack.str(u.name);
                    let nm = name_match(name, &q);
                    let mut spans: Vec<MatchSpan> = nm.iter().map(|(_, s)| s.clone()).collect();
                    spans.extend(line_spans(u.lines.iter().map(|&s| pack.str(s)), "lines", &q));
                    if spans.is_empty() {
                        continue;
                    }
                    let id = format!("{name}#{}:{}", pack.str(u.file), u.ordinal);
                    let mut other = BTreeMap::from([("base".to_owned(), json!(pack.str(u.base)))]);
                    let divine_sources: Vec<&str> = u
                        .meta
                        .iter()
                        .filter(|&&(k, _)| pack.str(k) == "DivineRerollsModIdentity")
                        .map(|&(_, v)| pack.str(v))
                        .collect();
                    if !divine_sources.is_empty() {
                        other.insert("divine_rerolls_mod_identity".to_owned(), json!(true));
                        other.insert("divine_reroll_sources".to_owned(), json!(divine_sources));
                    }
                    out.push(Ranked { score: nm.map(|(s, _)| s).unwrap_or(3), dist_key: 0, domain: d, id_key: id.clone(), hit: hit(NodeRef::Text(id), name, d, spans, other) });
                }
            }
            "runes" => {
                // One hit per rune name; its slot categories are listed.
                let mut by_name: BTreeMap<&str, Vec<&pob2_data::model::RuneEntry>> = BTreeMap::new();
                for r in &pack.items().runes {
                    by_name.entry(pack.str(r.name)).or_default().push(r);
                }
                for (name, entries) in by_name {
                    let nm = name_match(name, &q);
                    let lines: Vec<&str> = entries[0].lines.iter().map(|&s| pack.str(s)).collect();
                    let mut spans: Vec<MatchSpan> = nm.iter().map(|(_, s)| s.clone()).collect();
                    spans.extend(line_spans(lines.iter().copied(), "lines", &q));
                    if spans.is_empty() {
                        continue;
                    }
                    let slots: Vec<&str> = entries.iter().map(|r| pack.str(r.slot)).collect();
                    let other = BTreeMap::from([("slots".to_owned(), json!(slots)), ("rune_type".to_owned(), json!(pack.str(entries[0].kind)))]);
                    out.push(Ranked { score: nm.map(|(s, _)| s).unwrap_or(3), dist_key: 0, domain: d, id_key: name.to_owned(), hit: hit(NodeRef::Text(name.to_owned()), name, d, spans, other) });
                }
            }
            "spectres" => {
                for sp in &pack.monsters().spectres {
                    let name = pack.str(sp.name);
                    let id = pack.str(sp.id);
                    let nm = name_match(name, &q);
                    let mut spans: Vec<MatchSpan> = nm.iter().map(|(_, s)| s.clone()).collect();
                    if let Some((start, end)) = find_span(&folded(id), &q) {
                        spans.push(MatchSpan { field: "id".into(), start, end });
                    }
                    if spans.is_empty() {
                        continue;
                    }
                    let mut other = BTreeMap::new();
                    if let Some(res) = sp.spectre_reservation {
                        other.insert("spirit_cost".to_owned(), json!(res));
                        other.insert("spectre_reservation".to_owned(), json!(res));
                        // The 1.0 discount for weak monsters is not in the client data.
                        other.insert("spirit_cost_estimated".to_owned(), json!(true));
                    }
                    if let Some(cres) = sp.companion_reservation {
                        other.insert("companion_reservation".to_owned(), json!(cres));
                    }
                    if let Some(cat) = sp.monster_category.map(|c| pack.str(c)) {
                        other.insert("monster_category".to_owned(), json!(cat));
                    }
                    other.insert("life_mult".to_owned(), json!(sp.life));
                    other.insert("damage_mult".to_owned(), json!(sp.damage));
                    let skills: Vec<&str> = sp.skill_list.iter().map(|&s| pack.str(s)).collect();
                    if !skills.is_empty() {
                        other.insert("skills".to_owned(), json!(skills));
                    }
                    out.push(Ranked {
                        score: nm.map(|(s, _)| s).unwrap_or(3),
                        dist_key: 0,
                        domain: d,
                        id_key: id.to_owned(),
                        hit: hit(NodeRef::Text(id.to_owned()), name, d, spans, other),
                    });
                }
            }
            _ => {}
        }
    }
    out.sort_by(|a, b| (a.score, a.dist_key, &a.hit.name, a.domain, &a.id_key).cmp(&(b.score, b.dist_key, &b.hit.name, b.domain, &b.id_key)));
    out.truncate(limit);
    out.into_iter().map(|r| r.hit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_are_code_point_offsets_with_simple_folding() {
        assert_eq!(find_span(&folded("Éclair Dü"), &folded("dü")), Some((7, 9)));
        assert_eq!(find_span(&folded("abc"), &folded("")), None);
        assert_eq!(find_span(&folded("ab"), &folded("abc")), None);
        let (s, m) = name_match("Fire Damage", &folded("fire damage")).unwrap();
        assert_eq!((s, m.start, m.end), (0, 0, 11));
        assert_eq!(name_match("Fire Damage", &folded("FIRE")).unwrap().0, 1);
        assert_eq!(name_match("Fire Damage", &folded("dam")).unwrap().0, 2);
        assert!(domains(Some("mods")).is_err());
        assert_eq!(domains(Some("all")).unwrap().len(), 6);
        assert_eq!(domains(Some("spectres")).unwrap(), vec!["spectres"]);
        assert_eq!(domains(None).unwrap(), vec!["nodes"]);
    }

    #[test]
    fn search_spectres_domain_returns_ids_names_and_spirit_costs() {
        let pack_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/poe2-1_0.pack");
        let pack = pob2_data::Pack::open(&pack_path).unwrap();
        let hits = search(&pack, "Vaal Guard", &["spectres"], None, 10, None);
        assert!(!hits.is_empty(), "expected Vaal Guard spectre hit in poe2-1_0.pack");
        let h = &hits[0];
        assert_eq!(h.domain.as_deref(), Some("spectres"));
        assert!(h.other.get("spirit_cost").and_then(Value::as_f64).unwrap_or(0.0) > 0.0);
        match &h.id {
            NodeRef::Text(id) => assert!(id.starts_with("Metadata/Monsters/"), "unexpected spectre id {id}"),
            other => panic!("expected Text monster id, got {other:?}"),
        }
    }
}
