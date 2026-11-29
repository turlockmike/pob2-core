//! Pure-Rust PoE2 Steam `Bundles2/` and standalone `Content.ggpk` bundle extractor,
//! schema-validated `.datc64` decoder, `.psg` passive graph parser, `.csd` stat description
//! renderer, Slice #5/#1/#2 decoders, and `poe2-0_5.pack` diff tool.

pub mod bundle;
pub mod csd;
pub mod datc64;
pub mod diff;
pub mod psg;
pub mod slice1;
pub mod slice5;
