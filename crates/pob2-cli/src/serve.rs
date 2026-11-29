//! `pob2 serve` and `pob2 ui`: run the listeners over one shared [`Engine`] until `shutdown`,
//! SIGINT/SIGTERM, or (stdio as the only listener) EOF on stdin (CAP-11 §7.1, CAP-13 §6.5).

use crate::corpus::Fixture;
use crate::engine::Engine;
use crate::http::{self, HttpOptions};
use pob2_sdk::to_json_line;
use serde_json::json;
use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// Listener selection and HTTP extras.
#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    pub stdio: bool,
    pub socket: Option<PathBuf>,
    pub http: Option<SocketAddr>,
    pub allow_origins: Vec<String>,
    pub corpus: Option<Vec<Fixture>>,
    pub report: Option<PathBuf>,
    /// Mount the embedded UI at `/` and print the tokenised UI URL.
    pub ui: bool,
    pub open_browser: bool,
}

/// Startup failure: `(diagnostic code, message, exit code)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupError {
    pub code: &'static str,
    pub message: String,
    pub exit: i32,
}

impl StartupError {
    // @spec CAP-11#12
    fn new(code: &'static str, message: impl Into<String>, exit: i32) -> StartupError {
        StartupError { code, message: message.into(), exit }
    }
}

// @spec CAP-11#7.1
fn eprint_line(v: &serde_json::Value) {
    let mut e = io::stderr().lock();
    let _ = e.write_all(to_json_line(v).as_bytes());
    let _ = e.flush();
}

/// Run until shutdown. Returns the process exit code.
// @spec CAP-11#7.1, CAP-13#6.6
pub fn run(engine: Arc<Engine>, opts: ServeOptions) -> Result<i32, StartupError> {
    #[cfg(unix)]
    let unix = match &opts.socket {
        Some(p) => Some((unix_socket::bind(p)?, p.clone())),
        None => None,
    };
    #[cfg(not(unix))]
    if let Some(p) = &opts.socket {
        return Err(StartupError::new(
            "platform.feature_unavailable",
            format!("--socket {}: Windows named pipes are not implemented in this build; use --http 127.0.0.1:0 or --stdio", p.display()),
            1,
        ));
    }
    let http_listener = match opts.http {
        Some(addr) => Some(std::net::TcpListener::bind(addr).map_err(|e| {
            if e.kind() == io::ErrorKind::AddrInUse {
                StartupError::new("ipc.endpoint_in_use", format!("{addr} is already in use"), 1)
            } else {
                StartupError::new("ipc.endpoint_in_use", format!("cannot bind {addr}: {e}"), 1)
            }
        })?),
        None => None,
    };

    signals::install(engine.clone());

    #[cfg(unix)]
    if let Some((listener, path)) = unix {
        let rec = engine.ready_record("unix-socket", Some(path.display().to_string()), None, None);
        unix_socket::spawn(listener, engine.clone());
        signals::register_cleanup(path);
        eprint_line(&serde_json::to_value(rec).unwrap_or_default());
    }

    if let Some(listener) = http_listener {
        let token = http::new_token().map_err(|e| StartupError::new("rpc.unauthorized", e.to_string(), 1))?;
        let hopts = HttpOptions {
            token: token.clone(),
            allow_origins: opts.allow_origins.clone(),
            corpus: opts.corpus.clone(),
            report: opts.report.clone(),
            ui: opts.ui,
        };
        let addr = http::spawn(listener, engine.clone(), Arc::new(hopts)).map_err(|e| StartupError::new("ipc.endpoint_in_use", e.to_string(), 1))?;
        let url = if opts.ui { format!("http://{addr}/#token={token}") } else { format!("http://{addr}") };
        let rec = engine.ready_record("loopback-http", Some(addr.to_string()), Some(token), Some(url.clone()));
        eprint_line(&serde_json::to_value(rec).unwrap_or_default());
        if opts.open_browser {
            if let Err(e) = open_browser(&url) {
                eprint_line(&json!({ "diagnostic": {
                    "code": "platform.feature_unavailable", "severity": "info", "cap": "CAP-13", "subject": "browser",
                    "message": format!("could not open a browser ({e}); open the URL above manually")
                }}));
            }
        }
    }

    if opts.stdio {
        let rec = engine.ready_record("stdio", None, None, None);
        {
            let mut out = io::stdout().lock();
            let _ = out.write_all(to_json_line(&json!({ "id": 0, "result": rec })).as_bytes());
            let _ = out.flush();
        }
        let only_listener = opts.socket.is_none() && opts.http.is_none();
        let e = engine.clone();
        std::thread::Builder::new()
            .name("pob2-stdio".into())
            .spawn(move || {
                let asked = stdio_loop(&e);
                if asked || only_listener {
                    e.request_shutdown();
                }
            })
            .map_err(|e| StartupError::new("ipc.endpoint_in_use", e.to_string(), 1))?;
    }

    engine.wait_shutdown();
    signals::cleanup();
    let _ = io::stdout().flush();
    Ok(0)
}

/// JSON lines on stdin/stdout. Returns true when a `shutdown` request ended the loop.
// @spec CAP-11#7.1
fn stdio_loop(engine: &Engine) -> bool {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {}
        }
        if let Some(o) = engine.handle_text(&line, "stdio") {
            let mut out = io::stdout().lock();
            if out.write_all(to_json_line(&o.response).as_bytes()).and_then(|_| out.flush()).is_err() {
                return false;
            }
            if o.shutdown {
                return true;
            }
        }
    }
}

/// Open `url` with the platform's URL handler (non-fatal on failure, CAP-13 §6.6).
// @spec CAP-13#6.6
pub fn open_browser(url: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut candidates: Vec<Command> = Vec::new();
    if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        candidates.push(c);
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        candidates.push(c);
    } else {
        for prog in ["xdg-open", "wslview"] {
            let mut c = Command::new(prog);
            c.arg(url);
            candidates.push(c);
        }
    }
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no URL handler");
    for mut c in candidates {
        match c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(unix)]
mod unix_socket {
    use super::StartupError;
    use crate::engine::Engine;
    use pob2_sdk::to_json_line;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::Arc;

    /// Bind with mode 0600, unlinking a stale socket; a live server ⇒ `ipc.endpoint_in_use`.
    // @spec CAP-11#7.1, CAP-11#12
    pub fn bind(path: &Path) -> Result<UnixListener, StartupError> {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err(StartupError::new("ipc.endpoint_in_use", format!("{} exists and is not a socket; refusing to replace it", path.display()), 1));
            }
            if UnixStream::connect(path).is_ok() {
                return Err(StartupError::new("ipc.endpoint_in_use", format!("a server is already listening on {}", path.display()), 1));
            }
            std::fs::remove_file(path).map_err(|e| StartupError::new("ipc.endpoint_in_use", format!("cannot remove stale socket {}: {e}", path.display()), 1))?;
        }
        // SAFETY: umask is process-global and only changed around this bind, at startup.
        let old = unsafe { libc::umask(0o177) };
        let r = UnixListener::bind(path);
        unsafe { libc::umask(old) };
        let l = r.map_err(|e| StartupError::new("ipc.endpoint_in_use", format!("cannot bind {}: {e}", path.display()), 1))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| StartupError::new("ipc.endpoint_in_use", format!("cannot chmod {}: {e}", path.display()), 1))?;
        Ok(l)
    }

    // @spec CAP-11#7.1
    pub fn spawn(listener: UnixListener, engine: Arc<Engine>) {
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { continue };
                let e = engine.clone();
                std::thread::spawn(move || serve_conn(stream, &e));
            }
        });
    }

    // @spec CAP-11#7.1
    fn serve_conn(stream: UnixStream, engine: &Engine) {
        let Ok(mut w) = stream.try_clone() else { return };
        let mut r = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if let Some(o) = engine.handle_text(&line, "unix-socket") {
                if w.write_all(to_json_line(&o.response).as_bytes()).and_then(|_| w.flush()).is_err() {
                    return;
                }
                if o.shutdown {
                    engine.request_shutdown();
                    return;
                }
            }
        }
    }
}

/// SIGINT/SIGTERM ⇒ graceful shutdown; socket files registered here are removed on exit.
mod signals {
    use crate::engine::Engine;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    static CLEANUP: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    // @spec CAP-11#7.1
    #[cfg(unix)]
    pub fn register_cleanup(p: PathBuf) {
        CLEANUP.lock().unwrap_or_else(|e| e.into_inner()).push(p);
    }

    // @spec CAP-11#7.1
    pub fn cleanup() {
        for p in CLEANUP.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = std::fs::remove_file(p);
        }
    }

    #[cfg(unix)]
    static SIGNALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    // @spec CAP-11#7.1
    #[cfg(unix)]
    extern "C" fn on_signal(_sig: libc::c_int) {
        // Async-signal-safe: only an atomic store; the watcher thread does the rest.
        SIGNALLED.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    // @spec CAP-11#7.1
    #[cfg(unix)]
    pub fn install(engine: Arc<Engine>) {
        let handler = on_signal as extern "C" fn(libc::c_int) as *const () as libc::sighandler_t;
        // SAFETY: installs a handler that performs a single atomic store.
        unsafe {
            libc::signal(libc::SIGINT, handler);
            libc::signal(libc::SIGTERM, handler);
        }
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if SIGNALLED.load(std::sync::atomic::Ordering::SeqCst) {
                engine.request_shutdown();
                return;
            }
            if engine.is_shutdown() {
                return;
            }
        });
    }

    /// Windows: Ctrl+C terminates the process; there are no endpoint files to remove.
    // @spec CAP-11#7.1
    #[cfg(not(unix))]
    pub fn install(_engine: Arc<Engine>) {}
}
