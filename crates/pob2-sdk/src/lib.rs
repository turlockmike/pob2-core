//! pob2-sdk — the typed wire contract of pob2 (CAP-11 Phases 0-6; CAP-12 §12 ParityReport).
//!
//! Pure Rust, no network or GUI dependencies. Every type serializes deterministically
//! (struct field order, `Vec` in document order, `BTreeMap` keyed maps), and every type the
//! server, CLI or parity harness emits has a JSON Schema in [`generate_schema`], the code
//! generation source for `@pob2/sdk` (sdk/ts) and other clients.
//!
//! Modules:
//! - [`protocol`]: version tags, feature/method tables, RPC envelopes, error taxonomy.
//! - [`params`]: request params. [`results`]: result objects and notifications.
//! - [`build`]: `info` / `inspect` / `groups` results derived from a [`pob2_model::BuildDoc`].
//! - [`phase1`]: `summary`, `tree_layout`, `tree_state`, `node_detail` and the `inspect` item facts.
//! - [`phase2`]: offence summary keys, `set_main`, `evaluate`, `config_schema`, `config_get`.
//! - [`phase3`]: reservation / regeneration / charge / curse-limit summary keys.
//! - [`phase4`]: `summary.minion` keys (minion / spectre actor) beside `infernalLegionIgniteDPS`.
//! - [`phase5`]: EHP / max-hit / Full DPS keys, `set_fulldps`, `allocate`, `breakdown(_tree)`, `export`, edit sessions.
//! - [`phase6`]: `whatif`, `hover_delta`, `nodepower`, `heatmap`, `upgrade`, `search`, `subscribe`, Scorecard and Red Flags.
//! - [`phase9`]: `encyclopedia` (offline PoE2 mechanics lookup and PoE1-trap checks, pack-free).
//! - [`parity`]: typed `pob2-parity/1` reports and the validator the TS SDK mirrors.
//! - [`schema`]: JSON Schema generation.

#![forbid(unsafe_code)]

pub mod build;
pub mod params;
pub mod parity;
pub mod phase1;
pub mod phase10;
pub mod phase2;
pub mod phase3;
pub mod phase4;
pub mod phase5;
pub mod phase6;
pub mod phase9;
pub mod protocol;
pub mod realism;
pub mod results;
pub mod schema;

pub use params::*;
pub use parity::*;
pub use phase1::*;
pub use phase10::*;
pub use phase2::*;
pub use phase3::*;
pub use phase4::*;
pub use phase5::*;
pub use phase6::*;
pub use phase9::*;
pub use protocol::*;
pub use realism::*;
pub use results::*;
pub use schema::{generate_schema, schema_names};

pub use pob2_data::{Diagnostic, Severity};
