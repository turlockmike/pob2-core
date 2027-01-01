//! pob2-mods — modifier system (docs/specs/CAP-03): typed `Mod` algebra, PoB2 rounding
//! primitives, damage/keyword flag bitsets, the lossless Lua-value model, the PoE2 mod-text
//! parser (a port of PoB2 `ModParser.lua` over extracted rule tables) and the ModDB query engine.
//!
//! The parser is built from in-memory rule bytes (`ModParser::from_rules_json`), produced by
//! `gen/extract_rules.lua` into `packs/parser-rules.json`; the core never reads the filesystem.

#![forbid(unsafe_code)]

pub mod db;
pub mod flags;
pub mod lit;
pub mod local;
pub mod luapat;
pub mod model;
pub mod native;
pub mod parser;
pub mod poe2_ext;
pub mod poe2_ext_items;
pub mod poe2_ext_tree;
pub mod round;
pub mod rules;
pub mod template;

pub use db::{kind_bit, source_prefix, ActorCtx, CowFlatMap, ExactEq, GemInfo, HighPrecisionMods, HighPrecisionTable, ItemInfo, ModDB, QueryConfig, ReadEntry, ReadTrace, StatGroup, StatId, TabulateRow};
#[cfg(feature = "profile-counters")]
pub use db::{reset_profile_counters, snapshot_profile_counters, ProfileCounters};
pub use flags::{KeywordFlags, ModFlags};
pub use lit::{Lit, LitTable};
pub use model::{Conversion, ListPayload, Mod, ModKind, ModValue, PayloadKind, Source, SourceId, SourceKind, SourceTable, Tag, TagKind, TagParams};
pub use parser::{ItemKind, LineContext, ModParser, ParseResult, ParseStatus};
pub use rules::{ListId, RuleId, RuleSet, RulesError};
