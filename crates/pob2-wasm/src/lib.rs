//! `pob2-wasm` — pure-Rust `wasm32-unknown-unknown` engine (CAP-11 §5.4, §10.1).
//!
//! Zero filesystem, zero network, zero OS threads, zero `wasm-bindgen`. Exposes a minimal
//! linear-memory C ABI (`pob2_alloc`, `pob2_dealloc`, `pob2_init`, `pob2_call`,
//! `pob2_result_ptr`, `pob2_result_len`) over the shared [`pob2_runtime::Engine`].

pub use pob2_runtime::{calc, engine, search, sessions, CalcData};

use std::alloc::{alloc, dealloc, Layout};
use std::ops::Deref;
use std::sync::Mutex;

use pob2_runtime::Engine;
use pob2_sdk::{ErrorCode, ErrorObject, RpcError};
use serde_json::{json, Value};

/// Thin WASM-mode wrapper over [`pob2_runtime::Engine`].
pub struct WasmEngine(Engine);

impl WasmEngine {
    /// Initialize from in-memory Data Pack and rule bytes (CAP-11 §5.4).
    // @spec CAP-11#5.4, CAP-01#6
    pub fn from_bytes(pack_bytes: Vec<u8>, parser_rules: &[u8], config_rules: &[u8]) -> Result<Self, ErrorObject> {
        Engine::from_bytes(pack_bytes, parser_rules, config_rules).map(Self)
    }

    /// Handle one UTF-8 JSON-RPC request or batch payload on the `"wasm"` transport.
    // @spec CAP-11#5.4, CAP-11#7.1
    pub fn handle_text(&self, text: &str) -> Option<Value> {
        self.0.handle_text(text, "wasm").map(|o| o.response)
    }

    /// Handle one parsed JSON-RPC request object or batch array on the `"wasm"` transport.
    // @spec CAP-11#5.4, CAP-11#7.1
    pub fn handle_value(&self, v: Value) -> Value {
        self.0.handle_value(v, "wasm").response
    }
}

impl Deref for WasmEngine {
    type Target = Engine;

    // @spec CAP-11#5.4
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

static ENGINE: Mutex<Option<WasmEngine>> = Mutex::new(None);
static RESULT_BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Replace the module-level result buffer with `bytes`.
// @spec CAP-11#5.4
fn set_result(bytes: Vec<u8>) {
    let mut guard = RESULT_BUF.lock().unwrap_or_else(|e| e.into_inner());
    *guard = bytes;
}

/// Write a serialized JSON value into the module-level result buffer.
// @spec CAP-11#5.4
fn set_result_json(v: &serde_json::Value) {
    let s = serde_json::to_vec(v).unwrap_or_else(|_| b"null".to_vec());
    set_result(s);
}

/// Safely read a host-supplied byte slice from linear memory.
// @spec CAP-11#5.4
unsafe fn read_slice<'a>(ptr: *const u8, len: usize) -> Result<&'a [u8], &'static str> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err("null pointer with non-zero length");
    }
    Ok(std::slice::from_raw_parts(ptr, len))
}

/// Allocate `len` bytes in linear memory for the host to write into (CAP-11 §5.4).
/// Returns null when `len == 0` or allocation fails.
// @spec CAP-11#5.4, CAP-11#10.1
#[no_mangle]
pub extern "C" fn pob2_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `len > 0` and alignment 1 is a valid non-zero power-of-two layout.
    unsafe { alloc(layout) }
}

/// Free a buffer previously returned by [`pob2_alloc`] (CAP-11 §5.4).
// @spec CAP-11#5.4, CAP-11#10.1
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn pob2_dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: `ptr` was allocated with `pob2_alloc(len)` using alignment 1.
        unsafe { dealloc(ptr, layout) };
    }
}

/// Initialize the WASM engine from in-memory Data Pack, `parser-rules.json` and
/// `config-rules.json` bytes (CAP-11 §5.4). Pass zero-length rule slices with a schema 2
/// single-file pack to use its embedded rules. Returns `0` on success, non-zero on error; a JSON
/// status / error object is written into the result buffer (`pob2_result_ptr` / `pob2_result_len`).
// @spec CAP-11#5.4, CAP-11#10.1
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn pob2_init(
    pack_ptr: *const u8,
    pack_len: usize,
    parser_ptr: *const u8,
    parser_len: usize,
    config_ptr: *const u8,
    config_len: usize,
) -> i32 {
    let init = || -> Result<serde_json::Value, ErrorObject> {
        // SAFETY: host allocated or pinned these slices for the duration of `pob2_init`.
        let pack_bytes = unsafe { read_slice(pack_ptr, pack_len) }.map_err(ErrorObject::bad_args)?.to_vec();
        let parser_bytes = unsafe { read_slice(parser_ptr, parser_len) }.map_err(ErrorObject::bad_args)?;
        let config_bytes = unsafe { read_slice(config_ptr, config_len) }.map_err(ErrorObject::bad_args)?;
        let eng = WasmEngine::from_bytes(pack_bytes, parser_bytes, config_bytes)?;
        let out = json!({
            "ok": true,
            "pack_hash": eng.pack().pack_hash(),
            "tree_versions": eng.pack().header().tree_versions,
        });
        let mut slot = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(eng);
        Ok(out)
    };
    match init() {
        Ok(v) => {
            set_result_json(&v);
            0
        }
        Err(e) => {
            set_result_json(&json!({ "error": e }));
            1
        }
    }
}

/// Execute one JSON-RPC request (or batch array) UTF-8 JSON payload against the initialized engine
/// (CAP-11 §5.4). Returns `0` when a JSON-RPC response envelope was written into the result buffer,
/// `1` for malformed UTF-8 / empty request, or `2` when `pob2_init` has not been called yet.
// @spec CAP-11#5.4, CAP-11#7.1, CAP-11#9
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "C" fn pob2_call(req_ptr: *const u8, req_len: usize) -> i32 {
    // SAFETY: host allocated or pinned the request slice for the duration of `pob2_call`.
    let bytes = match unsafe { read_slice(req_ptr, req_len) } {
        Ok(b) => b,
        Err(msg) => {
            let err = RpcError { jsonrpc: None, id: None, error: ErrorObject::bad_args(msg) };
            set_result_json(&serde_json::to_value(err).unwrap_or(serde_json::Value::Null));
            return 1;
        }
    };
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            let err = RpcError { jsonrpc: None, id: None, error: ErrorObject::new(ErrorCode::Parse, format!("request is not valid UTF-8: {e}")) };
            set_result_json(&serde_json::to_value(err).unwrap_or(serde_json::Value::Null));
            return 1;
        }
    };
    let guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = guard.as_ref() else {
        let err = RpcError {
            jsonrpc: None,
            id: None,
            error: ErrorObject::new(ErrorCode::Pack, "engine not initialized; call pob2_init first"),
        };
        set_result_json(&serde_json::to_value(err).unwrap_or(serde_json::Value::Null));
        return 2;
    };
    match eng.handle_text(text) {
        Some(v) => {
            set_result_json(&v);
            0
        }
        None => {
            let err = RpcError { jsonrpc: None, id: None, error: ErrorObject::new(ErrorCode::Parse, "empty request") };
            set_result_json(&serde_json::to_value(err).unwrap_or(serde_json::Value::Null));
            1
        }
    }
}

/// Pointer to the UTF-8 JSON bytes produced by the most recent [`pob2_init`] or [`pob2_call`].
// @spec CAP-11#5.4, CAP-11#10.1
#[no_mangle]
pub extern "C" fn pob2_result_ptr() -> *const u8 {
    let guard = RESULT_BUF.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ptr()
}

/// Byte length of the UTF-8 JSON bytes produced by the most recent [`pob2_init`] or [`pob2_call`].
// @spec CAP-11#5.4, CAP-11#10.1
#[no_mangle]
pub extern "C" fn pob2_result_len() -> usize {
    let guard = RESULT_BUF.lock().unwrap_or_else(|e| e.into_inner());
    guard.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_sdk::{ErrorCode, PHASE10_FEATURES, PHASE10_METHODS, PHASE5_FEATURES, PHASE5_METHODS, PHASE9_METHODS, REALISM_METHODS};
    use std::path::PathBuf;

    /// Serializes the tests that drive the process-global C ABI state (engine + result buffer).
    static ABI_LOCK: Mutex<()> = Mutex::new(());

    // @spec CAP-11#5.4
    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    // @spec CAP-11#5.4
    fn load_assets() -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
        let root = repo_root();
        let pack = std::fs::read(root.join("packs/poe2-0_5.pack")).expect("pack bytes");
        let parser = std::fs::read(root.join("packs/parser-rules.json")).expect("parser-rules.json");
        let config = std::fs::read(root.join("packs/config-rules.json")).expect("config-rules.json");
        let moonlaif = std::fs::read_to_string(root.join("fixtures/moonlaif.char.json")).expect("moonlaif fixture");
        (pack, parser, config, moonlaif)
    }

    // @spec CAP-11#5.4, CAP-11#10.1
    fn read_result_json() -> Value {
        let ptr = pob2_result_ptr();
        let len = pob2_result_len();
        // SAFETY: `pob2_result_ptr` and `pob2_result_len` point to valid UTF-8 JSON bytes.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        serde_json::from_slice(slice).expect("valid JSON in result buffer")
    }

    // @spec CAP-11#5.4, CAP-11#10.1, CAP-11#7.1, CAP-11#7.2
    fn abi_call(req: &Value) -> Value {
        let bytes = serde_json::to_vec(req).unwrap();
        let ptr = pob2_alloc(bytes.len());
        assert!(!ptr.is_null());
        // SAFETY: `ptr` has `bytes.len()` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
        let rc = pob2_call(ptr, bytes.len());
        pob2_dealloc(ptr, bytes.len());
        assert_eq!(rc, 0, "pob2_call failed: {}", read_result_json());
        read_result_json()
    }

    /// Phase 9: the WASM engine advertises `encyclopedia` and its results are byte-identical to
    /// the shared SDK handler the native server calls (`pob2-cli`
    /// `engine::tests::encyclopedia_rpc_matches_the_sdk_handler` checks the native side).
    // @spec CAP-11#7.2, CAP-11#5.4
    #[test]
    fn wasm_encyclopedia_is_byte_identical_to_native() {
        let (pack, parser, config, _) = load_assets();
        let eng = WasmEngine::from_bytes(pack, &parser, &config).expect("init engine");
        let caps = eng.call("capabilities", json!({})).unwrap();
        assert!(caps["methods"].as_array().unwrap().iter().any(|m| m == "encyclopedia"));
        for params in [
            json!({ "query": "energy shield", "limit": 5 }),
            json!({ "topic": "Runic Ward" }),
            json!({ "check_trap": "Acrobatics dodges spells" }),
            json!({ "check_trap": "Spell Block cap" }),
            json!({ "status": "1.0" }),
        ] {
            let got = serde_json::to_string(&eng.call("encyclopedia", params.clone()).unwrap()).unwrap();
            let p: pob2_sdk::EncyclopediaParams = serde_json::from_value(params.clone()).unwrap();
            assert_eq!(got, serde_json::to_value(pob2_sdk::encyclopedia(&p).unwrap()).unwrap().to_string(), "{params}");
        }
        assert_eq!(eng.call("encyclopedia", json!({ "querry": "x" })).unwrap_err().code, ErrorCode::BadArgs);
        let v = eng.handle_value(json!({ "id": 1, "method": "encyclopedia", "params": { "check_trap": "Ward breaks on hit" } }));
        assert_eq!(v["result"]["traps"][0]["id"], "runic-ward");
    }

    /// Phase 8 innate item skills over the WASM session API (mirrors `pob2-cli`
    /// `tests/phase8_innate.rs`): `replace_item` on Weapon 1 keeps group 1 and its supports,
    /// reports re-bind / disable notices, and undo restores the imported build.
    // @spec CAP-06#8, CAP-11#5.3, CAP-11#5.4, CAP-09#4
    #[test]
    fn wasm_session_replace_item_keeps_innate_group() {
        let (pack, parser, config, moonlaif) = load_assets();
        let eng = WasmEngine::from_bytes(pack, &parser, &config).expect("init engine");
        eng.call("load", json!({ "json": moonlaif })).unwrap();
        let sid = eng.call("session_open", json!({})).unwrap()["session"].as_str().unwrap().to_owned();
        let group1 = |rev: u64| {
            let g = eng.call("groups", json!({ "session": sid, "revision": rev })).unwrap();
            (g["groups"][0]["slot"].clone(), g["groups"][0]["enabled"].clone(), g["groups"][0]["gems"].as_array().unwrap().len())
        };
        let codes = |r: &Value| -> Vec<String> { r["diagnostics"].as_array().unwrap().iter().filter_map(|d| d["code"].as_str()).filter(|c| c.starts_with("skill.")).map(str::to_owned).collect() };
        let base = group1(0);
        assert_eq!(base, (json!("Weapon 1"), json!(true), 5));
        let swaps = [
            ("Rarity: NORMAL
Rattling Sceptre
Implicits: 1
Grants Skill: Level 19 Skeletal Warrior Minion", None),
            ("Rarity: NORMAL
Ashen Staff
Implicits: 1
Grants Skill: Level 19 Firebolt", Some("skill.innate_rebound")),
            ("Rarity: NORMAL
Wooden Club", Some("skill.innate_unbound")),
        ];
        for (rev, (item, notice)) in swaps.iter().enumerate() {
            let r = eng.call("session_apply", json!({ "session": sid, "base_revision": rev, "edits": [{ "kind": "replace_item", "slot": "Weapon 1", "item": item }] })).unwrap();
            let c = codes(&r);
            match notice {
                None => assert!(!c.iter().any(|x| x.starts_with("skill.innate_")), "{r}"),
                Some(n) => assert!(c.iter().any(|x| x == n), "{r}"),
            }
            if rev == 1 {
                assert!(c.iter().any(|x| x == "skill.support_ineligible"), "incompatible supports reported: {r}");
            }
            assert_eq!(group1(rev as u64 + 1), base, "doc group and supports untouched");
        }
        for want in [2, 1, 0] {
            assert_eq!(eng.call("session_undo", json!({ "session": sid })).unwrap()["revision"], want);
        }
        assert_eq!(group1(0), base);
    }

    // @spec CAP-08#6.10, CAP-09#14.2, CAP-11#5.4, CAP-11#7.2
    #[test]
    fn wasm_engine_phase10_combo_and_optimize() {
        let (pack, parser, config, moonlaif) = load_assets();
        let eng = WasmEngine::from_bytes(pack, &parser, &config).expect("init engine");
        let caps = eng.call("capabilities", json!({})).unwrap();
        use pob2_sdk::{ComboResult, OptimizeResult, PHASE10_METHODS};
        for m in PHASE10_METHODS {
            assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "missing method {m}");
            assert!(caps["features"].as_array().unwrap().iter().any(|x| x == m), "missing feature {m}");
        }
        eng.call("load", json!({ "json": moonlaif })).unwrap();
        let q = json!({ "main": 4, "fulldps_groups": [4, 8], "config": { "enemyIsBoss": "Pinnacle" }, "timeline": false });
        let a: ComboResult = serde_json::from_value(eng.call("combo", q.clone()).unwrap()).unwrap();
        let exp = a.report.states.iter().find(|s| s.id == "exposure").expect("exposure");
        assert_eq!(exp.group, 5);
        assert!(exp.enabled_dps_static > 50_000.0);
        // wasm32 has no wall clock: the memo timings are 0 there; natively strip them to compare.
        let strip = |mut r: ComboResult| {
            r.report.memo.cold_ms = 0.0;
            r.report.memo.timeline_ms = 0.0;
            serde_json::to_string(&r).unwrap()
        };
        let b: ComboResult = serde_json::from_value(eng.call("combo", q).unwrap()).unwrap();
        assert_eq!(strip(a), strip(b));
        let o: OptimizeResult = serde_json::from_value(eng.call("optimize", json!({ "kind": "respec", "points": 2, "stat": "Life", "main": 4, "fulldps_groups": [4, 8], "config": { "enemyIsBoss": "Pinnacle" } })).unwrap()).unwrap();
        let r = o.respec.unwrap();
        assert!(o.improved && r.connected && r.points_before == r.points_after);
    }

    // @spec CAP-11#5.4, CAP-11#5.2, CAP-11#5.3, CAP-11#6.4, CAP-11#7.2, CAP-11#8, CAP-11#9, CAP-11#10.1, CAP-11#11
    #[test]
    fn wasm_engine_full_phase6_surface() {
        let (pack, parser, config, moonlaif) = load_assets();
        let eng = WasmEngine::from_bytes(pack, &parser, &config).expect("init engine");

        let caps = eng.call("capabilities", json!({})).unwrap();
        assert_eq!(caps["transport"], "wasm");
        assert_eq!(caps["protocol"], "pob2-rpc/1");
        for f in PHASE5_FEATURES.iter().chain(engine::WASM_PHASE6_FEATURES.iter()).chain(PHASE10_FEATURES.iter()) {
            assert!(caps["features"].as_array().unwrap().iter().any(|x| x == f), "missing feature {f}");
        }
        for m in PHASE5_METHODS
            .iter()
            .chain(engine::WASM_PHASE6_METHODS.iter())
            .chain(PHASE9_METHODS.iter())
            .chain(REALISM_METHODS.iter())
            .chain(PHASE10_METHODS.iter())
        {
            assert!(caps["methods"].as_array().unwrap().iter().any(|x| x == m), "missing method {m}");
        }
        assert_eq!(eng.call("subscribe", json!({})).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(eng.call("set_config", json!({})).unwrap_err().code, ErrorCode::Unsupported);
        assert_eq!(eng.call("unknown_xyz", json!({})).unwrap_err().code, ErrorCode::NoMethod);
        assert_eq!(eng.call("info", json!({})).unwrap_err().code, ErrorCode::NoBuild);

        let st = eng.call("selftest", json!({})).unwrap();
        assert_eq!(st["failed"], 0);
        let sch = eng.call("schema", json!({ "type": "SummaryResult" })).unwrap();
        assert!(sch["json_schema"].is_object());

        let loaded = eng.call("load", json!({ "json": moonlaif })).unwrap();
        assert_eq!(loaded["build_id"], "b1");
        assert_eq!(loaded["snapshot_id"], "s1");

        let info = eng.call("info", json!({})).unwrap();
        assert_eq!(info["class"], "Witch");
        let groups = eng.call("groups", json!({})).unwrap();
        assert!(!groups["groups"].as_array().unwrap().is_empty());
        let inspect = eng.call("inspect", json!({})).unwrap();
        assert!(!inspect["items"].as_array().unwrap().is_empty());

        let summary = eng.call("summary", json!({})).unwrap();
        assert!(summary["player"]["Life"].as_f64().unwrap() > 1000.0);
        assert!(summary["player"]["TotalEHP"].as_f64().unwrap() > 1000.0);
        let eval = eng.call("evaluate", json!({ "preset": "uber" })).unwrap();
        assert!(eval["player"]["Life"].as_f64().unwrap() > 1000.0);

        let cs = eng.call("config_schema", json!({ "keyword": "boss" })).unwrap();
        assert!(!cs["options"].as_array().unwrap().is_empty());
        let cg = eng.call("config_get", json!({})).unwrap();
        assert_eq!(cg["context_hash"], summary["config"]["context_hash"]);

        let layout = eng.call("tree_layout", json!({ "tree_version": "0_5" })).unwrap();
        assert_eq!(layout["nodes"].as_array().map(Vec::len), Some(4914));
        let tstate = eng.call("tree_state", json!({})).unwrap();
        let reachable_id = tstate["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["allocated"] == false && n["dist"] == 1)
            .and_then(|n| n["id"].as_u64())
            .expect("distance-1 unallocated node");
        let nd = eng.call("node_detail", json!({ "node": reachable_id })).unwrap();
        assert_eq!(nd["id"], reachable_id);

        let bd = eng.call("breakdown_tree", json!({ "stat": "Life" })).unwrap();
        assert_eq!(bd["stat"], "Life");
        assert!(bd["root"]["value"].as_f64().unwrap() > 1000.0);
        let bd_flat = eng.call("breakdown", json!({ "stat": "Life" })).unwrap();
        assert_eq!(bd_flat["value"], bd["value"]);

        let hd = eng.call("hover_delta", json!({ "node": reachable_id })).unwrap();
        assert_eq!(hd["action"], "add");
        assert_eq!(hd["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5));
        assert!(hd["red_flags"].is_array());

        let wi = eng.call("whatif", json!({ "edits": [{ "kind": "add_nodes", "ids": [reachable_id] }] })).unwrap();
        assert_eq!(wi["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5));
        assert!(wi["red_flags"].is_array());

        let sess = eng.call("session_open", json!({})).unwrap();
        let sid = sess["session"].as_str().unwrap().to_owned();
        let a1 = eng.call("session_apply", json!({ "session": sid, "base_revision": 0, "edits": [{ "kind": "add_nodes", "ids": [reachable_id] }] })).unwrap();
        assert_eq!(a1["revision"], 1);
        // B1: replace_rune index is 1-based in WASM session_apply too.
        let r0 = eng.call("session_apply", json!({ "session": sid, "base_revision": 1, "edits": [{ "kind": "replace_rune", "slot": "Body Armour", "index": 0, "rune": "Desert Rune" }] })).unwrap_err();
        assert_eq!(r0.code, pob2_sdk::ErrorCode::BadArgs);
        let r1_rune = eng.call("session_apply", json!({ "session": sid, "base_revision": 1, "edits": [{ "kind": "replace_rune", "slot": "Body Armour", "index": 1, "rune": "Desert Rune" }] })).unwrap();
        assert_eq!(r1_rune["revision"], 2);
        // W6: add_support uses natural_max_level.max(1) without out-of-range warnings.
        let sup = eng.call("session_apply", json!({ "session": sid, "base_revision": 2, "edits": [{ "kind": "add_support", "group": 4, "gem": "Rapid Attacks I" }] })).unwrap();
        assert!(!sup["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "import.gem_level_out_of_range"));
        let u0 = eng.call("session_undo", json!({ "session": sid })).unwrap();
        assert_eq!(u0["revision"], 2);
        let u0b = eng.call("session_undo", json!({ "session": sid })).unwrap();
        assert_eq!(u0b["revision"], 1);
        let u1 = eng.call("session_undo", json!({ "session": sid })).unwrap();
        assert_eq!(u1["revision"], 0);
        let r1 = eng.call("session_redo", json!({ "session": sid })).unwrap();
        assert_eq!(r1["revision"], 1);
        let diff = eng.call("session_diff", json!({ "session": sid, "from": 0, "to": 1 })).unwrap();
        assert_eq!(diff["edits"].as_array().map(Vec::len), Some(1));
        let committed = eng.call("session_commit", json!({ "session": sid })).unwrap();
        assert_eq!(committed["build_id"], "b1");

        let np = eng.call("nodepower", json!({ "stat": "Life", "max_depth": 1, "limit": 5 })).unwrap();
        assert!(!np["rows"].as_array().unwrap().is_empty());
        let hm = eng.call("heatmap", json!({ "stat": "Life", "max_depth": 1, "limit": 5 })).unwrap();
        assert!(hm["scale"].is_object());
        let up = eng.call("upgrade", json!({ "kind": "config", "var": "enemyIsBoss", "stat": "Life" })).unwrap();
        assert!(!up["rows"].as_array().unwrap().is_empty());

        let sr = eng.call("search", json!({ "query": "Life", "limit": 5, "build": "b1" })).unwrap();
        assert_eq!(sr["results"].as_array().map(Vec::len), Some(5));

        let ex = eng.call("export", json!({ "format": "xml" })).unwrap();
        assert!(ex["xml"].as_str().unwrap().contains("<PathOfBuilding2"));
        let ex_code = eng.call("export", json!({ "format": "code" })).unwrap();
        assert!(!ex_code["code"].as_str().unwrap().is_empty());
        let ex_build = eng.call("export", json!({ "format": "build" })).unwrap();
        let ex_build_json: Value = serde_json::from_str(ex_build["build"].as_str().unwrap()).unwrap();
        assert_eq!(ex_build_json["ascendancy"], "Witch3");
        assert!(!ex_build_json["passives"].as_array().unwrap().is_empty());

        // Phase 7 clipboard replace_item inside WASM produces the 5-Dimension Scorecard + red flags.
        let clip_body = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pob2-model/tests/fixtures/clipboard/rare_body_armour.txt"),
        )
        .unwrap();
        let wi_clip = eng
            .call(
                "whatif",
                json!({ "edits": [{ "kind": "replace_item", "slot": "Body Armour", "item": clip_body }], "scorecard": true }),
            )
            .unwrap();
        assert_eq!(wi_clip["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5));
        assert!(wi_clip["red_flags"].is_array());
        assert!(wi_clip["delta"]["Life"].is_number());

        let fd = eng.call("set_fulldps", json!({ "groups": "all" })).unwrap();
        assert!(!fd["groups"].as_array().unwrap().is_empty());
        let al = eng.call("allocate", json!({ "ids": [reachable_id] })).unwrap();
        assert_eq!(al["build_id"], "b1");
        let de = eng.call("deallocate", json!({ "ids": [reachable_id] })).unwrap();
        assert_eq!(de["build_id"], "b1");
    }

    // @spec CAP-11#5.4, CAP-11#10.1, CAP-11#7.1, CAP-11#5.5
    #[test]
    fn c_abi_roundtrip_and_batch() {
        let _abi = ABI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (pack, parser, config, moonlaif) = load_assets();
        let rc = pob2_init(pack.as_ptr(), pack.len(), parser.as_ptr(), parser.len(), config.as_ptr(), config.len());
        assert_eq!(rc, 0, "pob2_init failed: {}", read_result_json());
        let init_res = read_result_json();
        assert_eq!(init_res["ok"], true);

        let caps = abi_call(&json!({ "id": 1, "method": "capabilities", "params": {} }));
        assert_eq!(caps["id"], 1);
        assert_eq!(caps["result"]["transport"], "wasm");

        let batch = abi_call(&json!([
            { "id": 2, "method": "ping", "params": {} },
            { "id": 3, "method": "load", "params": { "json": moonlaif } }
        ]));
        let arr = batch.as_array().expect("batch response array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["result"]["pong"], true);
        assert_eq!(arr[1]["result"]["build_id"], "b1");

        // Zero-length allocation and deallocation are safe no-ops.
        assert!(pob2_alloc(0).is_null());
        pob2_dealloc(std::ptr::null_mut(), 0);
    }

    /// Drop volatile keys (`ms`, `*_ms`, `pack_hash`) so results from two packs compare.
    // @spec CAP-11#5.4
    fn strip_volatile(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.retain(|k, _| k != "ms" && !k.ends_with("_ms") && k != "pack_hash");
                m.values_mut().for_each(strip_volatile);
            }
            Value::Array(a) => a.iter_mut().for_each(strip_volatile),
            _ => {}
        }
    }

    // @spec CAP-11#5.4, CAP-01#6
    #[test]
    fn wasm_engine_single_file_pack_uses_embedded_rules() {
        let (pack, parser, config, moonlaif) = load_assets();
        let p_bin = pob2_mods::rules::RuleSet::from_json(&parser).unwrap().to_postcard().unwrap();
        let c_bin = pob2_calc::config::ConfigRules::from_json(&config).unwrap().to_postcard().unwrap();
        let single = pob2_data::format::with_optional_sections(&pack, &[("parser_rules", &p_bin), ("config_rules", &c_bin)]).expect("embed rules").0;
        let schema1 = pob2_data::format::with_optional_sections(&pack, &[]).expect("strip optional sections").0;
        // Zero-length rule slices: the engine reads the binary postcard rules from the pack itself.
        let a = WasmEngine::from_bytes(single.clone(), &[], &[]).expect("single-file init");
        assert_eq!(a.pack().schema(), 2);
        let b = WasmEngine::from_bytes(schema1.clone(), &parser, &config).expect("external-rules init");
        let mut sums = Vec::new();
        for eng in [&a, &b] {
            eng.call("load", json!({ "json": moonlaif })).unwrap();
            let mut s = eng.call("summary", json!({})).unwrap();
            strip_volatile(&mut s);
            sums.push(s);
        }
        assert_eq!(sums[0], sums[1], "embedded and external rules give the same summary");
        assert_eq!(sums[0]["player"]["Life"], 1747.0);
        // A schema 1 pack with no rule bytes is a clean `pack` error, not a panic.
        let err = WasmEngine::from_bytes(schema1, &[], &[]).err().expect("rules required");
        assert_eq!(err.code, ErrorCode::Pack);
        // Through the C ABI as well: zero-length rule slices with the single-file pack.
        let _abi = ABI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ptr = pob2_alloc(single.len());
        // SAFETY: `ptr` has `single.len()` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(single.as_ptr(), ptr, single.len()) };
        let rc = pob2_init(ptr, single.len(), std::ptr::null(), 0, std::ptr::null(), 0);
        pob2_dealloc(ptr, single.len());
        assert_eq!(rc, 0, "pob2_init with embedded rules: {}", read_result_json());
        assert_eq!(read_result_json()["pack_hash"], a.pack().pack_hash());
    }

    // @spec CAP-08#6.11, CAP-11#5.4, CAP-11#7.2
    #[test]
    fn wasm_engine_realism_rpc_surface() {
        let (pack, parser, config, moonlaif) = load_assets();
        let eng = WasmEngine::from_bytes(pack, &parser, &config).expect("init engine");
        eng.call("load", json!({ "json": moonlaif })).expect("load moonlaif");

        let r = eng
            .call(
                "realism",
                json!({ "main": 5, "scenario": "pack-clear", "slam_interval": 6.0 }),
            )
            .expect("realism rpc");
        assert_eq!(r["schema"], "pob2/1");
        assert_eq!(r["scenario"], "pack-clear");
        assert_eq!(r["slam_interval_s"], 6.0);
        assert!(r["survival"]["red_flash_slam"]["guaranteed_max_hit"]["physical"].as_f64().unwrap_or(0.0) > 0.0);
        assert_eq!(r["survival"]["pack_swarm"]["es_recharge_active_in_swarm"], false);
        assert!(r["resources"]["net_mana_rate"].is_number());
        assert!(r["geometry"]["flammability"]["rolling_window_s"].as_f64() == Some(8.0));

        // Bad scenario produces structured BadArgs error
        let err = eng.call("realism", json!({ "scenario": "bogus" })).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadArgs);
    }
}
