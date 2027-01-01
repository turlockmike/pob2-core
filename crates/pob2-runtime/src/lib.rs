//! `pob2-runtime` — shared pure-Rust, `wasm32`-safe RPC engine and calculation runtime backing
//! both native `pob2-cli` and browser/Node `pob2-wasm` (CAP-11 §5.4, §7).
//!
//! Zero network, zero C dependencies, zero `Instant::now()` or filesystem calls on `wasm32`.
//! Both transports share one implementation of [`calc`], [`sessions`], [`search`], [`phase6`],
//! [`server`] (cancellation / coalescing / subscriber hub) and [`engine`] so native and WASM
//! responses stay byte-identical by construction.

#![forbid(unsafe_code)]

pub mod audit;
pub mod calc;
pub mod clock;
pub mod engine;
pub mod gems;
pub mod listings;
pub mod phase6;
pub mod search;
pub mod server;
pub mod sessions;
pub mod weights;

pub use calc::CalcData;
pub use engine::{Engine, EngineOptions, Outcome, SelftestHook, MICRO_XML};
