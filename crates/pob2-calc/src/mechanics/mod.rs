//! Native PoE2 0.5.5 mechanics registry (Phase 11 Track 2, CAP-08 §6.3, CAP-06 §6.5): the
//! "zero-trust" layer for mechanics PoB2 leaves unmodelled. Each module owns one responsibility,
//! carries the 0.5.5 description it implements and its own tests:
//!
//! - [`chains_and_area`]: `ChainMax` / `ChainRemaining` and `AreaOfEffectRadius`;
//! - [`conditions`]: PoE2 `Condition:` / `Multiplier:` vars no PoB2 module sets;
//! - [`poe2_stats`]: Layer-C math for parsed PoE2 stats (recoup speed, aggravation, aftershocks,
//!   lucky spell crits, overflow caps, Remnants, Meta energy);
//! - [`supports`]: native stat-map entries for gem stats PoB2 has no `statMap` entry for (supports
//!   and skills such as Shield Charge's distance bonus), consulted by
//!   [`crate::gem::translate_stats`] through [`native_stat_mods`].
//!
//! Anything here that changes a number PoB2 also computes is registered in
//! `docs/divergences.json` (`beyond_pob.*`).

pub mod chains_and_area;
pub mod conditions;
pub mod poe2_stats;
pub mod supports;

pub use supports::native_stat_mods;
