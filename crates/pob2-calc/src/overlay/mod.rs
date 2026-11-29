//! CAP-09 §4 / §5 overlays: `whatif(snapshot, overlay, stats, opts)` over an immutable
//! [`BaseSnapshot`], with the 5-Dimension [`Scorecard`] and the [`RedFlag`] constraint gate.
//!
//! An overlay is an ordered list of [`OverlayEdit`]s. Applying one never mutates the snapshot:
//!
//! - **pure tree edits** (`add_nodes`, `remove_nodes`, `set_attribute_choice`) go through
//!   [`BaseSnapshot::evaluate_tree_delta_req`] (trace-proven stage reuse, bit-exact);
//! - **pure item edits** (`replace_item` / `replace_rune` into an occupied slot, `toggle_flask`,
//!   `toggle_charm`) take the item fast path: the snapshot's config, per-weapon-set effective
//!   tree / tree input and parsed item table are reused, and only the one replaced (or
//!   rune-edited) item is parsed, through [`crate::equipment::EquipOverrides`];
//! - **everything else** (`grant_passive`, gems, supports, config, custom mods, main group, Full
//!   DPS selection, mixed overlays) evaluates a non-destructive clone of the BuildDoc and
//!   options, reusing the snapshot's config, tree and parsed items whenever the edits leave them
//!   unchanged (edited items always get a fresh item id, so the cached parse table stays sound).
//!
//! With [`WhatifOptions::debug_verify`] the edited BuildDoc is also evaluated from scratch and
//! every computed output is compared bit for bit (`f64::to_bits`); a difference is a
//! `cache.reuse_mismatch` error diagnostic.

// `Diagnostic` is the engine's error type (as in `item.rs` / `config.rs`).
#![allow(clippy::result_large_err)]

mod edits;
mod eval;
mod scorecard;

pub use edits::{edits_from_json, OverlayEdit};
pub use eval::{innate_swap_diagnostics, overlay_doc, overlay_full_dps, overlay_main_eval, whatif, Engine, WhatifOptions, WhatifPath, WhatifResult};
pub use scorecard::{offence_defence, red_flags, scorecard, RedFlag, Scorecard, ScorecardEntry, ScorecardMetric, StatSelector, StatSource, DEFAULT_STATS, IL_SUFFIX, RED_FLAG_CODES, SCORECARD_DIMENSIONS};

#[allow(unused_imports)]
use crate::snapshot::BaseSnapshot;
