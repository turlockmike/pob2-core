//! Unique item catalog / stub assembly for `ItemsSection`.

use super::UniqueOverlayEntry;
use crate::datc64::Dat64Table;
use crate::diff::strip_ggg_markup;
use crate::uniques::LoadedUniqueCatalog;
use pob2_data::model::Unique;
use pob2_data::Interner;
use std::collections::{BTreeSet, HashMap};

// @spec CAP-01#4, CAP-01#5, CAP-01#6
pub(super) fn build_uniques(
    tables: &HashMap<String, Dat64Table>,
    loaded_uniques: Option<&LoadedUniqueCatalog>,
    base_name_set: &BTreeSet<String>,
    i: &mut Interner,
) -> Vec<Unique> {
    // Uniques: from standalone versioned catalog (`pob2-uniques/1`), else name stubs from `UniqueStashLayout -> Words`
    let uniques_slice: &[UniqueOverlayEntry] = loaded_uniques
        .map(|lu| lu.catalog.uniques.as_slice())
        .unwrap_or(&[]);
    let mut uniques: Vec<Unique> = Vec::new();
    if !uniques_slice.is_empty() {
        let catalog_file = i.intern("catalog");
        for (ord, u) in uniques_slice.iter().enumerate() {
            uniques.push(Unique {
                name: i.intern(&u.name),
                base: i.intern(&u.base),
                base_resolved: base_name_set.contains(&u.base),
                file: catalog_file,
                ordinal: ord as u32,
                variants: u.variants.iter().map(|s| i.intern(s)).collect(),
                meta: u
                    .meta
                    .iter()
                    .map(|(k, v)| (i.intern(k), i.intern(v)))
                    .collect(),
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
