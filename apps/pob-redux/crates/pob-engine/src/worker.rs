//! Runs a pure-Rust [`Engine`] on a dedicated worker thread so callers invoke it
//! safely from async Tauri commands without blocking the UI thread.

use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use crate::{Engine, EngineConfig, Error, Result};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EngineState {
    Booting,
    Ready,
    Error,
    Stopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub state: EngineState,
    pub message: Option<String>,
    pub boot_ms: Option<u128>,
    pub pob_root: String,
    pub user_dir: String,
}

enum Job {
    Call {
        method: String,
        params: Value,
        reply: SyncSender<Result<CallOutcome>>,
    },
    Eval {
        code: String,
        reply: SyncSender<Result<Value>>,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize)]
pub struct CallOutcome {
    pub result: Value,
    /// Wall time spent inside `pob2-core` for this call (ms).
    pub elapsed_ms: f64,
}

#[derive(Clone)]
pub struct EngineHandle {
    tx: Sender<Job>,
    status: Arc<Mutex<EngineStatus>>,
    _thread: Arc<Option<JoinHandle<()>>>,
}

impl EngineHandle {
    /// Spawns the engine thread and boots `pob2-core` immediately (~20 ms).
    pub fn spawn(cfg: EngineConfig) -> Self {
        Self::start(cfg)
    }

    /// Alias of `spawn` (no Lua item-db idle parse is needed with `pob2-core`).
    pub fn spawn_with_idle_work(cfg: EngineConfig) -> Self {
        Self::start(cfg)
    }

    fn start(cfg: EngineConfig) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let status = Arc::new(Mutex::new(EngineStatus {
            state: EngineState::Booting,
            message: None,
            boot_ms: None,
            pob_root: cfg.pob_root.to_string_lossy().to_string(),
            user_dir: cfg.user_dir.to_string_lossy().to_string(),
        }));
        let status2 = status.clone();
        let thread = std::thread::Builder::new()
            .name("pob2-core-engine".into())
            .spawn(move || run(cfg, rx, status2))
            .expect("spawn pob2-core-engine thread");
        Self { tx, status, _thread: Arc::new(Some(thread)) }
    }

    pub fn status(&self) -> EngineStatus {
        self.status.lock().unwrap().clone()
    }

    /// Blocks until the engine has finished booting (or failed).
    pub fn wait_ready(&self) -> Result<()> {
        loop {
            let st = self.status();
            match st.state {
                EngineState::Booting => std::thread::sleep(std::time::Duration::from_millis(5)),
                EngineState::Ready => return Ok(()),
                EngineState::Error | EngineState::Stopped => {
                    return Err(Error::NotRunning(st.message.unwrap_or_default()));
                }
            }
        }
    }

    /// Blocking call; safe to invoke from any thread.
    pub fn call(&self, method: &str, params: Value) -> Result<CallOutcome> {
        let (reply, rx) = sync_channel(1);
        self.tx
            .send(Job::Call { method: method.to_string(), params, reply })
            .map_err(|_| Error::NotRunning("engine thread is gone".into()))?;
        rx.recv()
            .map_err(|_| Error::NotRunning("engine thread dropped the request".into()))?
    }

    pub fn eval(&self, code: &str) -> Result<Value> {
        let (reply, rx) = sync_channel(1);
        self.tx
            .send(Job::Eval { code: code.to_string(), reply })
            .map_err(|_| Error::NotRunning("engine thread is gone".into()))?;
        rx.recv()
            .map_err(|_| Error::NotRunning("engine thread dropped the request".into()))?
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Job::Shutdown);
    }
}

fn run(cfg: EngineConfig, rx: Receiver<Job>, status: Arc<Mutex<EngineStatus>>) {
    let mut engine = match Engine::boot(cfg) {
        Ok(e) => {
            let mut st = status.lock().unwrap();
            st.state = EngineState::Ready;
            st.boot_ms = Some(e.boot_ms);
            e
        }
        Err(e) => {
            log::error!("pob2-core engine boot failed: {e}");
            let mut st = status.lock().unwrap();
            st.state = EngineState::Error;
            st.message = Some(e.to_string());
            return;
        }
    };

    while let Ok(job) = rx.recv() {
        match job {
            Job::Call { method, params, reply } => {
                let t0 = Instant::now();
                let res = engine.call(&method, &params).map(|result| CallOutcome {
                    result,
                    elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                });
                let _ = reply.send(res);
            }
            Job::Eval { code, reply } => {
                let _ = reply.send(engine.eval(&code));
            }
            Job::Shutdown => break,
        }
    }

    let mut st = status.lock().unwrap();
    st.state = EngineState::Stopped;
}
