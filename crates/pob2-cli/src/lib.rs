//! pob2-cli — the `pob2` binary's library half (CAP-11 §6, §7, §10.3, §11; CAP-13 §6.5):
//! pack discovery, the shared RPC [`engine::Engine`], the stdio / Unix-socket / loopback
//! HTTP+WebSocket listeners, the embedded M0 UI bundle (feature `ui`) and the self-test.
//!
//! Pure Rust over `std::net` / `std::os::unix::net`: no async runtime, no TLS, no C dependencies.
//! `pob2-parity` drives [`engine::Engine`] in-process as its system under test.

pub mod assets;
pub mod cli;
pub mod client;
pub mod corpus;
pub mod discovery;
pub mod engine;
pub mod http;
pub mod selftest;
pub mod serve;
pub mod wire;

pub use engine::{Engine, EngineOptions, Outcome};
