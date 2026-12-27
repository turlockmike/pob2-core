//! CAP-03 §11.3 moonlaif coverage (and the CAP-12 adversarial builds): every item, rune, jewel
//! and passive-tree line of the fixture builds is parsed by the Rust parser and checked line by
//! line against the PoB2 oracle snapshots — parse status, unparsed remainder, mod count, and for
//! moonlaif's allocated passives the full mod tables.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use pob2_data::Pack;
use pob2_mods::lit::Lit;
use pob2_mods::{ModParser, ParseResult, ParseStatus};
use serde_json::{Map, Value as J};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Parser from the rules embedded in the pack.
fn parser() -> ModParser {
    let pack = Pack::open(repo().join("packs/poe2-1_0.pack")).expect("pack opens");
    let rules = pack.embedded_parser_rules().expect("embedded parser rules").expect("some");
    ModParser::from_rules_bytes(rules).expect("embedded rules load")
}

fn load(rel: &str) -> J {
    let path = repo().join(rel);
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).expect("fixture JSON")
}

/// One item line as the oracle saw it after PoB2's item processing.
struct OracleLine {
    origin: String,
    /// `rune` section: rebuilt by `Item:UpdateRunes`, which keeps `parseMod`'s own remainder.
    rune: bool,
    line: String,
    unparsed: Option<String>,
    mods: usize,
}

/// Item lines (`items.slots[].item.lines`) and custom modifier lines of an oracle probe.
fn oracle_item_lines(probe: &J) -> Vec<OracleLine> {
    let mut out = Vec::new();
    for slot in probe.pointer("/items/slots").and_then(J::as_array).into_iter().flatten() {
        let name = slot["slot"].as_str().unwrap_or("?");
        for l in slot.pointer("/item/lines").and_then(J::as_array).into_iter().flatten() {
            let section = l["section"].as_str().unwrap_or("?");
            out.push(OracleLine {
                origin: format!("{name}/{section}"),
                rune: section == "rune",
                line: l["line"].as_str().expect("line text").to_string(),
                unparsed: l["unparsed"].as_str().map(str::to_string),
                mods: l["mods"].as_u64().expect("mod count") as usize,
            });
        }
    }
    for l in probe["custom_mods"].as_array().into_iter().flatten() {
        out.push(OracleLine {
            origin: "custom".into(),
            rune: false,
            line: l["line"].as_str().expect("line text").to_string(),
            unparsed: l["unparsed"].as_str().map(str::to_string),
            mods: l["mods"].as_array().map_or(0, Vec::len),
        });
    }
    out
}

/// `line` with every `(min-max)` roll range at its maximum: PoB2 keeps the ranges of an imported
/// item in its text and the roll beside it.
fn highest_roll(line: &str) -> String {
    let max = |range: &str| {
        let (min, max) = range.split_at(range.char_indices().skip(1).find(|(_, c)| *c == '-')?.0);
        (min.parse::<f64>().is_ok() && max[1..].parse::<f64>().is_ok()).then(|| max[1..].to_string())
    };
    let (mut out, mut rest) = (String::new(), line);
    while let Some((before, tail)) = rest.split_once('(') {
        out.push_str(before);
        match tail.split_once(')').and_then(|(range, after)| Some((max(range)?, after))) {
            Some((roll, after)) => {
                out.push_str(&roll);
                rest = after;
            }
            None => {
                out.push('(');
                rest = tail;
            }
        }
    }
    out + rest
}

/// `line` in lower case without its numbers.
fn wording(line: &str) -> String {
    highest_roll(line).to_lowercase().chars().filter(|c| !c.is_ascii_digit() && *c != '.').collect()
}

/// Compare one oracle item line with the Rust parse; `None` when they agree.
///
/// PoB2 `Item:ParseRaw` semantics: a `"<a>\n<b>"` line was parsed as `"<a> <b>"` (lines joined
/// after the first failed alone), and when `parseMod` returns nil the item stores the raw line
/// itself as the remainder. Rune lines (`Item:UpdateRunes`) keep `parseMod`'s remainder as is.
///
/// * PoB2 left a remainder → Rust leaves the same remainder.
/// * PoB2 produced mods → Rust parses the line fully into the same number of mods.
/// * PoB2 produced nothing without a remainder (display lines such as "Reflects opposite Ring"
///   that the item class handles) → Rust must not invent mods for it.
fn check_item_line(p: &ModParser, l: &OracleLine) -> Option<String> {
    let r = p.parse_item_line(&highest_roll(&l.line).replace('\n', " "));
    let item_extra = if r.raw.is_none() && !l.rune { Some(l.line.clone()) } else { r.extra.clone() };
    let ok = match &l.unparsed {
        Some(rem) => r.status != ParseStatus::Parsed && item_extra.as_deref() == Some(rem.as_str()),
        None if l.mods > 0 => r.status == ParseStatus::Parsed && r.mods.len() == l.mods,
        None => r.mods.is_empty(),
    };
    (!ok).then(|| {
        format!("{} {:?}: oracle mods={} unparsed={:?}; rust {:?} mods={} extra={:?}", l.origin, l.line, l.mods, l.unparsed, r.status, r.mods.len(), item_extra)
    })
}

/// PoB2 0.28.1's `Data/ModCache.lua` (`pob2-pack dump-modcache`): line, mod list (`None` = PoB2
/// cannot parse it), unparsed remainder.
fn modcache() -> Vec<(String, Option<serde_json::Value>, Option<String>)> {
    let bytes = std::fs::read(repo().join("fixtures/snapshots/modcache.json.deflate")).expect("ModCache fixture");
    serde_json::from_slice(&pob2_data::format::inflate("modcache", &bytes).expect("inflate")).expect("ModCache JSON")
}

/// PoB2's verdict for every ModCache line: `true` = parsed fully (mods, no remainder).
fn modcache_verdicts() -> HashMap<String, bool> {
    modcache().into_iter().map(|(line, mods, extra)| (line, mods.is_some() && extra.is_none())).collect()
}

/// PoB2 `PassiveTree:ProcessNode` line handling: a line that does not parse fully is retried
/// combined with the following lines; fully parsed lines contribute their mods in order.
/// Returns `(mods, unparsed lines)`.
fn node_mods(p: &ModParser, stats: &[String]) -> (Vec<Lit>, Vec<String>) {
    let lines: Vec<String> = stats.iter().flat_map(|s| s.split('\n').map(str::to_string)).collect();
    let full = |r: &ParseResult| r.raw.is_some() && r.extra.is_none();
    let (mut mods, mut bad) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < lines.len() {
        let mut r = p.parse_uncached(&lines[i]);
        let mut next = i + 1;
        if !full(&r) {
            for end in i + 1..lines.len() {
                let comb = lines[i..=end].join(" ");
                let c = p.parse_uncached(&comb);
                if full(&c) {
                    r = c;
                    next = end + 1;
                    break;
                }
            }
        }
        if full(&r) {
            if let Some(Lit::Table(t)) = &r.raw {
                mods.extend(t.seq.iter().cloned());
            }
        } else {
            bad.push(lines[i].clone());
        }
        i = next;
    }
    (mods, bad)
}

/// Oracle serialisation of a mod (`phase1_probe.lua` `ser_mod`): tags in a `tags` array,
/// `source` attached by `modLib.setSource`. Normalised to the ModCache table shape (tags as
/// `"1"`, `"2"`, …), without sources, numbers as floats.
fn canon_oracle_mod(m: &J) -> J {
    let mut o = m.as_object().cloned().unwrap_or_default();
    if let Some(J::Array(tags)) = o.remove("tags") {
        for (i, t) in tags.into_iter().enumerate() {
            o.insert((i + 1).to_string(), t);
        }
    }
    canon(&J::Object(o))
}

/// Strip `source` keys recursively and make every number a float.
fn canon(v: &J) -> J {
    match v {
        J::Number(n) => J::from(n.as_f64().expect("finite number")),
        J::Array(a) => J::Array(a.iter().map(canon).collect()),
        J::Object(o) => J::Object(o.iter().filter(|(k, _)| k.as_str() != "source").map(|(k, x)| (k.clone(), canon(x))).collect::<Map<_, _>>()),
        other => other.clone(),
    }
}

fn strings(v: &J) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(J::as_str).map(str::to_string).collect()
}

#[test]
fn moonlaif_item_lines_match_oracle_parse_status() {
    let p = parser();
    let snap = load("fixtures/snapshots/moonlaif.phase1.oracle.json");
    let lines = oracle_item_lines(&snap["probe"]);
    assert_eq!(lines.len(), 103, "moonlaif oracle item lines");
    let bad: Vec<String> = lines.iter().filter_map(|l| check_item_line(&p, l)).collect();
    let pob_unparsed = lines.iter().filter(|l| l.unparsed.is_some()).count();
    eprintln!("moonlaif items: lines={} pob_unparsed={pob_unparsed} mismatches={}", lines.len(), bad.len());
    assert!(bad.is_empty(), "item lines disagree with the oracle:\n{}", bad.join("\n"));
}

#[test]
fn moonlaif_char_json_lines_parse_unless_pob_cannot() {
    let p = parser();
    let ch = load("fixtures/moonlaif.char.json");
    let snap = load("fixtures/snapshots/moonlaif.phase1.oracle.json");
    // lines PoB2 itself leaves unparsed (the oracle's per-line remainders, or its ModCache)
    let oracle = oracle_item_lines(&snap["probe"]).into_iter().filter(|l| l.unparsed.is_some()).map(|l| wording(&l.line));
    let pob_unparsed: BTreeSet<String> = oracle.chain(modcache_verdicts().iter().filter(|(_, ok)| !**ok).map(|(l, _)| wording(l))).collect();
    let mut total = 0;
    let mut bad = Vec::new();
    for group in ["equipment", "jewels"] {
        for item in ch.pointer(&format!("/character/{group}")).and_then(J::as_array).into_iter().flatten() {
            let slot = item["inventoryId"].as_str().unwrap_or("?");
            // the sections PoB2's ImportTab reads; `utilityMods` (charm/flask buff text) is not
            // imported — those buffs come from base data and are checked as oracle `buff` lines
            for key in ["enchantMods", "runeMods", "implicitMods", "explicitMods"] {
                let Some(mods) = item.get(key) else { continue };
                for m in mods.as_array().into_iter().flatten() {
                    let text = m.as_str().or_else(|| m["description"].as_str()).expect("mod text");
                    for r in p.parse_text(text) {
                        total += 1;
                        if r.status != ParseStatus::Parsed && !pob_unparsed.contains(&wording(&r.line)) {
                            bad.push(format!("{slot}/{key} {:?}: {:?} extra={:?}", r.line, r.status, r.extra));
                        }
                    }
                }
            }
        }
    }
    eprintln!("moonlaif char.json: lines={total} unexpected_unparsed={}", bad.len());
    // 97 imported mod entries; the Boots rune splits in two, the Ritual Cadence jewel re-joins
    assert_eq!(total, 98, "char.json item/rune/jewel lines");
    assert!(bad.is_empty(), "stat lines Rust cannot parse but PoB2 can:\n{}", bad.join("\n"));
}

#[test]
fn moonlaif_passive_nodes_match_oracle_mods() {
    let p = parser();
    let snap = load("fixtures/snapshots/moonlaif.phase1.oracle.json");
    let nodes = snap.pointer("/probe/tree/nodes").and_then(J::as_object).expect("tree nodes");
    assert_eq!(nodes.len(), 148);
    let mut bad = Vec::new();
    let (mut n_lines, mut n_unparsed) = (0, 0);
    for (id, n) in nodes {
        let stats = strings(&n["stats"]);
        n_lines += stats.len();
        // node.modList holds the mods of fully parsed lines only, so it pins both the parse
        // status of every line and the mods it produced
        let (mods, unparsed) = node_mods(&p, &stats);
        n_unparsed += unparsed.len();
        let rust: Vec<J> = mods.iter().map(|m| canon(&m.to_json())).collect();
        let pob: Vec<J> = n["mods"].as_array().expect("node mods").iter().map(canon_oracle_mod).collect();
        if rust != pob {
            bad.push(format!("node {id} {:?}: unparsed={unparsed:?}\n  rust {}\n  pob  {}", n["name"], J::from(rust), J::from(pob)));
        }
    }
    eprintln!("moonlaif tree: nodes={} stat_lines={n_lines} unparsed_by_both={n_unparsed} mismatches={}", nodes.len(), bad.len());
    assert!(bad.is_empty(), "passive nodes disagree with the oracle:\n{}", bad.join("\n"));
}

#[test]
fn adversarial_builds_match_oracle_parse_status() {
    let p = parser();
    let verdict = modcache_verdicts();
    let snap = load("fixtures/adversarial/phase1_adversarial.oracle.json");
    let builds = snap["builds"].as_object().expect("builds");
    assert_eq!(builds.len(), 12);
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut bad = Vec::new();
    for (name, b) in builds {
        for (variant, v) in b["variants"].as_object().into_iter().flatten() {
            let probe = &v["probe"];
            let lines = oracle_item_lines(probe);
            let c = counts.entry(name.as_str()).or_default();
            c.0 += lines.len();
            bad.extend(lines.iter().filter_map(|l| check_item_line(&p, l)).map(|m| format!("{name}/{variant} {m}")));
            for (id, n) in probe.pointer("/tree/nodes").and_then(J::as_object).into_iter().flatten() {
                let stats = strings(&n["stats"]);
                c.1 += stats.len();
                // these snapshots carry no node mod lists: a line Rust leaves unparsed must be
                // one PoB2's own ModCache records as not fully parsed
                let (_, unparsed) = node_mods(&p, &stats);
                // (blank stat lines — conquered nodes in adv12 — carry no modifier text)
                bad.extend(
                    unparsed.into_iter().filter(|u| !u.trim().is_empty() && verdict.get(u.as_str()) != Some(&false)).map(|u| format!("{name}/{variant} node {id} {u:?} unparsed (ModCache: {:?})", verdict.get(u.as_str()))),
                );
            }
        }
    }
    eprintln!("adversarial: {counts:?} mismatches={}", bad.len());
    assert!(counts.values().all(|c| c.0 > 0), "every adversarial build has item lines");
    assert!(bad.is_empty(), "adversarial lines disagree with the oracle:\n{}", bad.join("\n"));
}

#[test]
fn upstream_pob2_2607_and_1804_rules_parse_with_poe2_extensions() {
    use pob2_mods::{ModKind, TagKind};

    let p = parser().with_poe2_extensions(true);

    // PoB2 #2607: general "for each time they have Pierced" modTagList alias (Drillneck + arbitrary mods).
    for (line, stat, val) in [
        ("Projectiles deal 50% increased Damage with Hits for each time they have Pierced", "Damage", 50.0),
        ("Projectiles have 50% increased Critical Hit chance for each time they have Pierced", "CritChance", 50.0),
        ("20% increased Projectile Speed for each time they have Pierced", "ProjectileSpeed", 20.0),
    ] {
        let r = p.parse_uncached(line);
        assert_eq!(r.status, pob2_mods::ParseStatus::Parsed, "{line}: {r:?}");
        assert!(r.extra.is_none(), "{line}: unexpected extra {:?}", r.extra);
        assert_eq!(r.mods.len(), 1, "{line}: {:?}", r.mods);
        assert_eq!(r.mods[0].name, stat);
        assert_eq!(r.mods[0].kind, ModKind::Inc);
        assert_eq!(r.mods[0].number(), Some(val));
        assert!(
            r.mods[0].tags.iter().any(|t| t.kind == Some(TagKind::PerStat) && t.get("stat").and_then(|v| v.as_str()) == Some("PiercedCount")),
            "{line}: missing PerStat(PiercedCount) tag: {:?}",
            r.mods[0].tags
        );
    }

    // PoB2 #1804: Baryanic Leylines (Disciple of Varashta).
    let r = p.parse_uncached("Non-Unique Time-Lost Jewels have 40% increased radius");
    assert_eq!(r.status, pob2_mods::ParseStatus::Parsed, "{r:?}");
    assert!(r.extra.is_none());
    assert_eq!(r.mods.len(), 1);
    assert_eq!(r.mods[0].name, "NonUniqueTimeLostJewelRadius");
    assert_eq!(r.mods[0].kind, ModKind::Inc);
    assert_eq!(r.mods[0].number(), Some(40.0));
}
