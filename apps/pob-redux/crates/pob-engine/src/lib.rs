//! Headless Path of Building (PoE2) engine backed by pure-Rust `pob2-core` (zero LuaJIT).
//!
//! Preserves `pob-engine`'s exact JSON-in / JSON-out method table (`Engine::call`,
//! `EngineHandle`, `EnginePool`) so PoB Redux's Tauri 2 shell and Svelte 5 UI run
//! directly on `pob2-core` without embedding LuaJIT (`mlua`).

mod engine;
mod poe2_features;
pub mod pool;
mod worker;

pub use engine::{Engine, EngineConfig};
pub use pool::{EnginePool, PoolStatus};
pub use worker::{CallOutcome, EngineHandle, EngineState, EngineStatus};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine is not running: {0}")]
    NotRunning(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

// reqwest's rustls-no-provider panics without a process default; ring is what tauri-plugin-updater installs.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
