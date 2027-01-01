//! Pure-Rust PoE2 Steam `Bundles2/` and standalone `Content.ggpk` bundle extractor,
//! schema-validated `.datc64` decoder, `.psg` passive graph parser, `.csd` stat description
//! renderer, `.it`/`.ot` template reader, Slice #1–#5 decoders, and pack diff tool.

#![forbid(unsafe_code)]

pub mod build_pack;
pub mod bundle;
pub mod csd;
pub mod datc64;
pub mod detect;
pub mod diff;
pub mod dump_lists;
pub mod overlay;
pub mod psg;
pub mod semantics;
pub mod slice1;
pub mod slice3;
pub mod slice4;
pub mod slice5;
pub mod smoke_calc;
pub mod templates;
pub mod uniques;
