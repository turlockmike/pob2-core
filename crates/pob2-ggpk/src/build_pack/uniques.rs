//! Unique item catalog / stub assembly for `ItemsSection`.

use super::UniqueOverlayEntry;
use crate::csd::CsdDatabase;
use crate::datc64::{decode_passive_skills, decode_unique_mages_legacy, Dat64Table};
use crate::diff::strip_ggg_markup;
use crate::uniques::{detect_divine_rerollable_identity_mods, LoadedUniqueCatalog};
use pob2_data::model::Unique;
use pob2_data::Interner;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Metadata key emitted on [`Unique::meta`] whenever client `Mods.datc64` + `stat_descriptions.csd`
/// prove a Divine Orb rerolls a discrete identity-selecting stat (`lo < hi`) on this Unique.
pub const DIVINE_REROLLS_MOD_IDENTITY_META_KEY: &str = "DivineRerollsModIdentity";

/// Strip PoB `{tag:...}` brace prefixes and normalize numeric `(lo-hi)` ranges to `(#)` so
/// client-rendered `.csd` lines match `UniqueOverlayEntry.lines` deterministically.
fn normalize_unique_line(raw: &str) -> String {
    let mut s = raw.trim();
    while s.starts_with('{') {
        if let Some(close) = s.find('}') {
            s = s[close + 1..].trim_start();
        } else {
            break;
        }
    }
    let clean = strip_ggg_markup(s);
    // Replace parenthetical numeric ranges like `(100-8000)` or `(79-30977)` with `(#)`.
    let bytes = clean.as_bytes();
    let mut out = String::with_capacity(clean.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'(' {
            if let Some(rel_end) = clean[idx + 1..].find(')') {
                let inner = &clean[idx + 1..idx + 1 + rel_end];
                if inner.contains('-')
                    && inner
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'+'))
                {
                    out.push_str("(#)");
                    idx += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = clean[idx..].chars().next().unwrap();
        out.push(ch);
        idx += ch.len_utf8();
    }
    out.trim().to_ascii_lowercase()
}

/// Build data-driven concrete line matchers from client `Mods.datc64` + `Stats.datc64` +
/// `stat_descriptions.csd` + `UniqueMagesLegacy` + `PassiveSkills` for every equippable Unique
/// modifier whose rollable interval (`lo < hi`) varies an identity-selecting stat.
struct DivineIdentityMatcher {
    meta_value: String,
    exact_lines: BTreeSet<String>,
    prefix_suffix: Option<(String, String)>,
}

fn build_divine_identity_matchers(
    tables: &HashMap<String, Dat64Table>,
    csd_general: &CsdDatabase,
) -> Vec<DivineIdentityMatcher> {
    let (Some(mods_tbl), Some(stats_tbl)) = (tables.get("Mods"), tables.get("Stats")) else {
        return Vec::new();
    };
    let hits = detect_divine_rerollable_identity_mods(mods_tbl, stats_tbl, csd_general);
    if hits.is_empty() {
        return Vec::new();
    }

    // Lookup tables already present in the client schema.
    let mages_legacy_lines: BTreeSet<String> = tables
        .get("UniqueMagesLegacy")
        .map(|t| {
            decode_unique_mages_legacy(t)
                .into_iter()
                .map(|row| normalize_unique_line(&format!("Legacy of {}", strip_ggg_markup(&row.name))))
                .collect()
        })
        .unwrap_or_default();

    let keystone_lines: BTreeSet<String> = tables
        .get("PassiveSkills")
        .map(|t| {
            decode_passive_skills(t)
                .into_iter()
                .filter(|p| p.keystone && !p.name.trim().is_empty())
                .map(|p| normalize_unique_line(&strip_ggg_markup(&p.name)))
                .collect()
        })
        .unwrap_or_default();

    // Index Mods rows by Id so discrete_enum matchers can hold sibling stats at their true ranges.
    let mut mod_row_by_id: HashMap<String, usize> = HashMap::new();
    for r in 0..mods_tbl.row_count {
        mod_row_by_id.insert(mods_tbl.get_str(r, "Id"), r);
    }

    let mut matchers = Vec::new();
    let mut seen_key: BTreeSet<(String, String)> = BTreeSet::new();
    for h in hits {
        // Equippable unique explicit mods only (Item=1, Jewel=11, UniqueJewel=22, GenType=3).
        if !matches!(h.domain, 1 | 11 | 22) || h.generation_type != 3 {
            continue;
        }
        // Corrupted-only mods cannot be Divined in-game.
        if h.stat_kind == "handler:headhunter_indexable_monster_mod_name" {
            continue;
        }

        let meta_value = format!("{} [{}..={}] ({})", h.stat_id, h.min, h.max, h.stat_kind);
        // Key by `(mod_id, meta_value)` so distinct mods sharing the same stat range
        // (e.g. Kalguur / Karui / Vaal Timeless Jewels all rolling keystone [1..=3]) each emit
        // their own concrete line matcher; per-unique results are deduplicated afterwards.
        if !seen_key.insert((h.mod_id.clone(), meta_value.clone())) {
            continue;
        }

        if h.stat_kind == "handler:mages_legacy_index" {
            if !mages_legacy_lines.is_empty() {
                matchers.push(DivineIdentityMatcher {
                    meta_value,
                    exact_lines: mages_legacy_lines.clone(),
                    prefix_suffix: None,
                });
            }
        } else if h.stat_kind == "handler:passive_keystone_index" {
            if !keystone_lines.is_empty() {
                matchers.push(DivineIdentityMatcher {
                    meta_value,
                    exact_lines: keystone_lines.clone(),
                    prefix_suffix: None,
                });
            }
        } else if h.stat_kind == "handler:lesser_affinity" {
            matchers.push(DivineIdentityMatcher {
                meta_value,
                exact_lines: BTreeSet::new(),
                prefix_suffix: Some(("grants lesser ".into(), " affinity".into())),
            });
        } else if h.stat_kind == "handler:medium_affinity" {
            matchers.push(DivineIdentityMatcher {
                meta_value,
                exact_lines: BTreeSet::new(),
                prefix_suffix: Some(("grants moderate ".into(), " affinity".into())),
            });
        } else if h.stat_kind == "handler:greater_affinity" {
            matchers.push(DivineIdentityMatcher {
                meta_value,
                exact_lines: BTreeSet::new(),
                prefix_suffix: Some(("grants greater ".into(), " affinity".into())),
            });
        } else if h.stat_kind.starts_with("discrete_enum") {
            let Some(&row) = mod_row_by_id.get(&h.mod_id) else {
                continue;
            };
            let mut base_stats: BTreeMap<String, (i64, i64)> = BTreeMap::new();
            for n in 1..=6 {
                let scol = format!("Stat{n}");
                let vcol = format!("Stat{n}Value");
                if let Some(sr) = mods_tbl.get_key(row, &scol).filter(|&k| k < stats_tbl.row_count) {
                    let sid = stats_tbl.get_str(sr, "Id");
                    let (lo, hi) = mods_tbl.get_interval(row, &vcol);
                    if lo != 0 || hi != 0 {
                        base_stats.insert(sid, (i64::from(lo), i64::from(hi)));
                    }
                }
            }
            // Enumerate each discrete integer value in `[h.min, h.max]` and collect lines that
            // actually vary across `k` (ignoring shared invariant lines like `"Historic"`).
            let mut per_k_lines: Vec<BTreeSet<String>> = Vec::new();
            for k in h.min..=h.max {
                let mut smap = base_stats.clone();
                smap.insert(h.stat_id.clone(), (k, k));
                let rendered: BTreeSet<String> = csd_general
                    .describe_stats(&smap)
                    .into_iter()
                    .map(|l| normalize_unique_line(&l))
                    .filter(|l| !l.is_empty())
                    .collect();
                per_k_lines.push(rendered);
            }
            // Keep lines that are NOT present for every `k` (i.e. the discrete variant lines).
            let mut variant_lines: BTreeSet<String> = BTreeSet::new();
            if per_k_lines.len() >= 2 {
                for set in &per_k_lines {
                    for line in set {
                        if !per_k_lines.iter().all(|other| other.contains(line)) {
                            variant_lines.insert(line.clone());
                        }
                    }
                }
            }
            if variant_lines.len() >= 2 {
                matchers.push(DivineIdentityMatcher {
                    meta_value,
                    exact_lines: variant_lines,
                    prefix_suffix: None,
                });
            }
        }
    }
    matchers
}

fn match_divine_identity_meta(u: &UniqueOverlayEntry, matchers: &[DivineIdentityMatcher]) -> Vec<String> {
    if u.variants.is_empty() || matchers.is_empty() {
        return Vec::new();
    }
    let norm_lines: BTreeSet<String> = u
        .lines
        .iter()
        .filter(|l| l.contains("{variant:"))
        .map(|l| normalize_unique_line(l))
        .filter(|l| !l.is_empty())
        .collect();
    if norm_lines.len() < 2 {
        return Vec::new();
    }
    let mut matched = Vec::new();
    for m in matchers {
        let count = if !m.exact_lines.is_empty() {
            norm_lines.intersection(&m.exact_lines).count()
        } else if let Some((pref, suf)) = &m.prefix_suffix {
            norm_lines
                .iter()
                .filter(|l| l.starts_with(pref.as_str()) && l.ends_with(suf.as_str()))
                .count()
        } else {
            0
        };
        if count >= 2 {
            matched.push(m.meta_value.clone());
        }
    }
    matched.sort();
    matched.dedup();
    matched
}

pub(super) fn build_uniques(
    tables: &HashMap<String, Dat64Table>,
    csd_general: &CsdDatabase,
    loaded_uniques: Option<&LoadedUniqueCatalog>,
    base_name_set: &BTreeSet<String>,
    i: &mut Interner,
) -> Vec<Unique> {
    // Uniques: from standalone versioned catalog (`pob2-uniques/1`), else name stubs from `UniqueStashLayout -> Words`
    let uniques_slice: &[UniqueOverlayEntry] = loaded_uniques
        .map(|lu| lu.catalog.uniques.as_slice())
        .unwrap_or(&[]);
    let divine_matchers = build_divine_identity_matchers(tables, csd_general);
    let mut uniques: Vec<Unique> = Vec::new();
    if !uniques_slice.is_empty() {
        let catalog_file = i.intern("catalog");
        let divine_key = i.intern(DIVINE_REROLLS_MOD_IDENTITY_META_KEY);
        for (ord, u) in uniques_slice.iter().enumerate() {
            let mut meta: Vec<(pob2_data::Sym, pob2_data::Sym)> = u
                .meta
                .iter()
                .filter(|(k, _)| k != DIVINE_REROLLS_MOD_IDENTITY_META_KEY)
                .map(|(k, v)| (i.intern(k), i.intern(v)))
                .collect();
            for val in match_divine_identity_meta(u, &divine_matchers) {
                meta.push((divine_key, i.intern(&val)));
            }
            uniques.push(Unique {
                name: i.intern(&u.name),
                base: i.intern(&u.base),
                base_resolved: base_name_set.contains(&u.base),
                file: catalog_file,
                ordinal: ord as u32,
                variants: u.variants.iter().map(|s| i.intern(s)).collect(),
                meta,
                implicits: u.implicits,
                lines: u.lines.iter().map(|s| i.intern(s)).collect(),
            });
        }
    } else {
        let usl_tbl = &tables["UniqueStashLayout"];
        let words_tbl = &tables["Words"];
        let stub_file = i.intern("ggpk-stub");
        let empty_base = i.intern("");
        let mut seen_u = BTreeSet::new();
        for r in 0..usl_tbl.row_count {
            if let Some(wr) = usl_tbl.get_key(r, "WordsKey") {
                if wr < words_tbl.row_count {
                    let nm = strip_ggg_markup(&words_tbl.get_str(wr, "Text"));
                    if !nm.is_empty() && !nm.starts_with("[DNT") && seen_u.insert(nm.clone()) {
                        uniques.push(Unique {
                            name: i.intern(&nm),
                            base: empty_base,
                            base_resolved: false,
                            file: stub_file,
                            ordinal: r as u32,
                            variants: Vec::new(),
                            meta: Vec::new(),
                            implicits: 0,
                            lines: Vec::new(),
                        });
                    }
                }
            }
        }
    }
    uniques.sort_by(|a, b| {
        (i.get(a.name), i.get(a.file), a.ordinal).cmp(&(i.get(b.name), i.get(b.file), b.ordinal))
    });
    uniques
}
