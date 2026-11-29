//! pob2-cli — the `pob2` binary's library half (CAP-11 §6, §7, §10.3, §11; CAP-13 §6.5):
//! pack discovery, the shared RPC [`engine::Engine`], the stdio / Unix-socket / loopback
//! HTTP+WebSocket listeners, the embedded UI bundle (feature `ui`), the self-test and the Phase 1
//! calculation bridge ([`calc`]: rule loading, `summary`, `inspect` item facts, Full DPS and
//! breakdowns) and the Phase 5 edit sessions ([`sessions`]).
//!
//! Pure Rust over `std::net` / `std::os::unix::net`: no async runtime, no TLS, no C dependencies.
//! `pob2-parity` drives [`engine::Engine`] in-process as its system under test.

pub mod assets;
pub mod calc;
pub mod cli;
pub mod client;
pub mod corpus;
pub mod discovery;
pub mod engine;
pub mod http;
pub mod phase6;
pub mod search;
pub mod selftest;
pub mod server;
pub mod sessions;
pub mod serve;
pub mod wire;

pub use engine::{Engine, EngineOptions, Outcome};
