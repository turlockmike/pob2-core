//! CAP-11 contract tests against the real `pob2` binary: one-shot commands and exit codes, pack
//! discovery, schema, the stdio / Unix-socket / loopback HTTP+WebSocket servers (method set, error
//! taxonomy, batches, auth, Host/Origin guards), the UI launcher and the self-test.

use pob2_cli::client;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

// @spec CAP-11#6
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

// @spec CAP-11#6
fn pack_path() -> String {
    repo().join("packs/poe2-0_5.pack").display().to_string()
}

// @spec CAP-11#6
fn pob2(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pob2"));
    c.current_dir(repo()).args(args).env_remove("POB2_PACK");
    c
}

/// Run to completion with the repo pack: `(exit code, stdout, stderr)`.
// @spec CAP-11#6
fn run(args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
    let mut full: Vec<&str> = args.to_vec();
    let pp = pack_path();
    full.extend(["--pack", pp.as_str()]);
    run_raw(&full, stdin)
}

// @spec CAP-11#6
fn run_raw(args: &[&str], stdin: Option<&str>) -> (i32, String, String) {
    let mut c = pob2(args);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    {
        let mut si = child.stdin.take().unwrap();
        if let Some(s) = stdin {
            si.write_all(s.as_bytes()).unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

// @spec CAP-11#6.3
fn json_out(s: &str) -> Value {
    assert!(s.ends_with('\n') && !s.ends_with("\r\n"), "stdout must end with LF: {s:?}");
    assert_eq!(s.trim_end().lines().count(), 1, "one compact JSON line: {s}");
    serde_json::from_str(s).unwrap_or_else(|e| panic!("{e}: {s}"))
}

// @spec CAP-12#6.3.1
fn oracle(id: &str) -> Value {
    let snap: Value = serde_json::from_str(&std::fs::read_to_string(repo().join("fixtures/snapshots/moonlaif.phase0.oracle.json")).unwrap()).unwrap();
    snap["queries"].as_array().unwrap().iter().find(|q| q["id"] == id).unwrap()["outputs"].clone()
}

// @spec CAP-12#6.4
fn moonlaif() -> String {
    std::fs::read_to_string(repo().join("fixtures/moonlaif.char.json")).unwrap()
}

const POE1: &str = "<PathOfBuilding><Build/></PathOfBuilding>";
const UNRESOLVED_XML: &str = r#"<PathOfBuilding2><Build level="10" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
<Config activeConfigSet="1"><ConfigSet id="1"><Input name="notARealVar" boolean="true"/></ConfigSet></Config>
<Skills activeSkillSet="1"><SkillSet id="1"><Skill enabled="true" mainActiveSkill="1"><Gem nameSpec="Not A Gem" level="1" quality="0" enabled="true"/></Skill></SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="0_5" classId="3" ascendClassId="0" nodes="1,7960"/></Tree></PathOfBuilding2>"#;

// ---------------------------------------------------------------------------
// One-shot commands
// ---------------------------------------------------------------------------

// @spec CAP-11#6, CAP-11#6.2, CAP-11#6.3
#[test]
fn version_and_help() {
    let (code, out, _) = run(&["--version"], None);
    assert_eq!(code, 0);
    let v = json_out(&out);
    assert_eq!(v["schema"], "pob2/1");
    assert_eq!(v["protocol"], "pob2-rpc/1");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["pack_hash"].as_str().unwrap().len(), 64);
    let (code, out, _) = run_raw(&["--help"], None);
    assert_eq!(code, 0);
    assert!(out.contains("pob2 serve"));
}

// @spec CAP-11#6.2, CAP-02#6.3, CAP-02#7, CAP-02#11.8
#[test]
fn ggg_build_planner_import_and_export() {
    let path = "fixtures/ggg-build/moon_blaster.poe-ninja.build";
    let (code, out, _) = run(&["info", path], None);
    assert_eq!(code, 0, "{out}");
    let v = json_out(&out);
    assert_eq!((v["source"].as_str(), v["class"].as_str(), v["ascendancy"].as_str()), (Some("build"), Some("Mercenary"), Some("Gemling Legionnaire")), "{v}");
    // 156 .build passives; PoB's count leaves out the ascendancy start node.
    assert_eq!(v["allocatedNodes"], 155);
    let (code, out, _) = run(&["export", path, "--format", "build"], None);
    assert_eq!(code, 0, "{out}");
    let x = json_out(&out);
    assert_eq!(x["format"], "build");
    let b: Value = serde_json::from_str(x["build"].as_str().unwrap()).unwrap();
    assert_eq!((b["ascendancy"].as_str(), b["passives"].as_array().map(Vec::len), b["skills"].as_array().map(Vec::len)), (Some("Mercenary3"), Some(156), Some(12)));
    // The character JSON exports to .build too, and the result imports back.
    let (code, out, _) = run(&["export", "fixtures/moonlaif.char.json", "--format", "build"], None);
    assert_eq!(code, 0, "{out}");
    let (_, out, _) = run(&["info", "-"], Some(json_out(&out)["build"].as_str().unwrap()));
    assert_eq!(json_out(&out)["ascendancy"], "Lich");
}

// @spec CAP-11#6.2, CAP-11#6.3, CAP-11#15.2
#[test]
fn info_groups_inspect_match_the_oracle() {
    let path = "fixtures/moonlaif.char.json";
    let (code, out, _) = run(&["info", path], None);
    assert_eq!(code, 0);
    let v = json_out(&out);
    for (k, want) in oracle("info").as_object().unwrap() {
        assert_eq!(&v[k], want, "info.{k}");
    }
    assert_eq!(v["schema"], "pob2/1");
    assert!(v["wall_ms"].as_f64().unwrap() > 0.0);
    assert!(v["load_ms"].as_f64().unwrap() > 0.0);
    assert!(v["diagnostics"].is_array());

    let (code, out, _) = run(&["groups", path], None);
    assert_eq!(code, 0);
    let g = json_out(&out);
    assert_eq!(g["groups"], oracle("groups"));

    let (code, out, _) = run(&["inspect", path, "--pretty"], None);
    assert_eq!(code, 0);
    let i: Value = serde_json::from_str(&out).unwrap();
    assert!(out.lines().count() > 10, "--pretty indents");
    assert_eq!(i["tree"]["allocated"], 128);
    assert_eq!(i["gems"].as_array().unwrap().len(), 57);
}

// @spec CAP-11#6.1, CAP-11#6.3, CAP-11#9
#[test]
fn stdin_input_and_structured_import_errors() {
    let (code, out, _) = run(&["info", "-"], Some(&moonlaif()));
    assert_eq!(code, 0);
    assert_eq!(json_out(&out)["class"], "Witch");

    let (code, out, _) = run(&["info", "-"], Some(POE1));
    assert_eq!(code, 1);
    let e = json_out(&out);
    assert_eq!(e["error"]["code"], "import");
    assert_eq!(e["error"]["data"]["code"], "import.poe1_build");
    assert_eq!(e["error"]["data"]["diagnostics"][0]["code"], "import.poe1_build");

    let (code, out, _) = run(&["groups", "-"], Some("not a build at all!"));
    assert_eq!(code, 1);
    assert_eq!(json_out(&out)["error"]["data"]["code"], "import.unknown_format");
}

// @spec CAP-11#6.3, README#5.3
#[test]
fn diagnostics_levels_filter_output() {
    let count = |lvl: &str| {
        let (code, out, _) = run(&["inspect", "-", "--diagnostics", lvl], Some(UNRESOLVED_XML));
        assert_eq!(code, 0, "{out}");
        json_out(&out)["diagnostics"].as_array().unwrap().len()
    };
    let (none, full, warn) = (count("none"), count("full"), count("warnings"));
    assert_eq!(none, 0);
    assert!(full > 0, "unresolved gem/config produce diagnostics");
    assert!(warn <= full);
}

// @spec CAP-11#6.1, CAP-11#6.3, CAP-11#13
#[test]
fn usage_errors_exit_2_on_stderr() {
    for args in [&[][..], &["frobnicate"][..], &["info"][..], &["info", "a", "b"][..], &["--bogus"][..], &["pack"][..], &["schema", "a", "b"][..]] {
        let (code, out, err) = run(args, None);
        assert_eq!(code, 2, "{args:?}");
        assert!(out.is_empty(), "{args:?}: stdout must be empty on usage errors");
        assert!(err.starts_with("pob2: "), "{args:?}: {err}");
    }
    let (code, _, err) = run(&["info", "no-such-file.json"], None);
    assert_eq!(code, 2);
    assert!(err.contains("no-such-file.json"));
    let (code, _, err) = run(&["info", "."], None);
    assert_eq!(code, 2);
    assert!(err.contains("running server"));
}

// @spec CAP-11#6.2, CAP-11#10.3, CAP-11#10.3.1, CAP-11#9
#[test]
fn pack_which_list_and_not_found() {
    let (code, out, _) = run(&["pack", "which"], None);
    assert_eq!(code, 0);
    let w = json_out(&out);
    assert_eq!(w["step"], "--pack");
    assert_eq!(w["chosen"]["fork_commit"], "0a0f8e4ff27f58789e18c3bcd045407fd721a81c");
    assert_eq!(w["chosen"]["latest_tree_version"], "0_5");
    assert_eq!(w["searched"][0]["status"], "chosen");

    // Without --pack, ./packs/poe2-0_5.pack (cwd = repo root) wins.
    let (code, out, _) = run_raw(&["pack", "which"], None);
    assert_eq!(code, 0);
    let w = json_out(&out);
    assert_eq!(w["step"], "./packs");
    assert!(w["chosen"]["path"].as_str().unwrap().ends_with("poe2-0_5.pack"));

    let (code, out, _) = run(&["pack", "list"], None);
    assert_eq!(code, 0);
    let l = json_out(&out);
    assert!(!l["packs"].as_array().unwrap().is_empty());
    assert_eq!(l["packs"][0]["step"], "--pack");

    let (code, out, _) = run_raw(&["info", "fixtures/moonlaif.char.json", "--pack", "/no/such.pack"], None);
    assert_eq!(code, 1);
    let e = json_out(&out);
    assert_eq!(e["error"]["code"], "pack");
    assert_eq!(e["error"]["data"]["diagnostic"]["code"], "pack.not_found");
    let (code, out, _) = run_raw(&["pack", "which", "--pack", "/no/such.pack"], None);
    assert_eq!(code, 1);
    assert_eq!(json_out(&out)["error"]["code"], "pack");
}

// @spec CAP-11#6.2, CAP-11#5.1, CAP-11#15.4
#[test]
fn schema_command() {
    let (code, out, _) = run(&["schema"], None);
    assert_eq!(code, 0);
    let s = json_out(&out);
    assert_eq!(s["schema"], "pob2/1");
    assert!(s["json_schema"]["$defs"]["CapabilitiesResult"].is_object());
    assert!(s["json_schema"]["x-pob2-methods"]["load"].is_object());
    let (code, out, _) = run(&["schema", "ParityReport"], None);
    assert_eq!(code, 0);
    assert_eq!(json_out(&out)["json_schema"]["title"], "ParityReport");
    let (code, out, _) = run(&["schema", "load"], None);
    assert_eq!(code, 0);
    assert_eq!(json_out(&out)["json_schema"]["x-pob2-method"], "load");
    let (code, out, _) = run(&["schema", "NoSuchType"], None);
    assert_eq!(code, 1);
    assert_eq!(json_out(&out)["error"]["code"], "not_found");
}

// @spec CAP-11#6.2, CAP-11#6.4, CAP-11#6.3, CAP-10#6.7, CAP-08#10.2
#[test]
fn summary_main_group_offence_presets_and_errors() {
    let path = "fixtures/moonlaif.char.json";
    // Frost Bomb (group 5), saved config: the oracle's TotalDPS / CombinedDPS, bit for bit.
    let (code, out, _) = run(&["summary", path, "--main", "5"], None);
    assert_eq!(code, 0, "{out}");
    let s = json_out(&out);
    let p = &s["player"];
    assert_eq!((p["TotalDPS"].as_f64(), p["CombinedDPS"].as_f64()), (Some(575.6031666666668), Some(575.6031666666668)), "{p}");
    assert_eq!((p["AverageHit"].as_f64(), p["CritChance"].as_f64(), p["CritMultiplier"].as_f64(), p["HitChance"].as_f64()), (Some(1328.315), Some(13.0), Some(2.0), Some(100.0)));
    assert_eq!(p["Speed"].as_f64(), Some(0.43333333333333335));
    assert_eq!((p["Life"].as_f64(), p["EnergyShield"].as_f64(), p["Spirit"].as_f64()), (Some(1747.0), Some(10404.0), Some(451.0)));
    assert_eq!((s["build"]["mainSocketGroup"].as_u64(), s["build"]["mainSkill"].as_str()), (Some(5), Some("Frost Bomb")));
    assert!(s.get("build_id").is_none(), "one-shot output has no build identity");
    // Gem substring + preset; per-query only.
    let (code, out, _) = run(&["summary", path, "--main", "frost bomb", "--preset", "uber"], None);
    assert_eq!(code, 0);
    let u = json_out(&out);
    assert_eq!(u["player"]["CombinedDPS"].as_f64(), Some(172.68095000000002));
    assert_eq!(u["config"]["preset"], "uber");
    let (_, out, _) = run(&["summary", path, "--main", "5", "--config", "enemyIsBoss=None"], None);
    assert_eq!(json_out(&out)["player"]["CombinedDPS"].as_f64(), Some(986.6171250000001));
    // The saved main group (4: a minion skill) deals no player damage.
    let (_, out, _) = run(&["summary", path], None);
    let d = json_out(&out);
    assert_eq!((d["build"]["mainSocketGroup"].as_u64(), d["player"]["CombinedDPS"].as_f64()), (Some(4), Some(0.0)));
    // --fields restricts player; an absent key is reported.
    let (_, out, _) = run(&["summary", path, "--main", "5", "--fields", "TotalDPS,IgniteDPS", "--diagnostics", "full"], None);
    let f = json_out(&out);
    assert_eq!(f["player"], json!({ "TotalDPS": 575.6031666666668 }));
    assert!(f["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "output.field_unknown" && d["subject"] == "player.IgniteDPS"), "{f}");
    // Structured errors: unknown group / preset.
    let (code, out, _) = run(&["summary", path, "--main", "99"], None);
    assert_eq!((code, json_out(&out)["error"]["code"].as_str()), (1, Some("not_found")));
    let (code, out, _) = run(&["summary", path, "--main", "No Such Gem"], None);
    assert_eq!((code, json_out(&out)["error"]["code"].as_str()), (1, Some("not_found")));
    let (code, out, _) = run(&["summary", path, "--preset", "nightmare"], None);
    assert_eq!((code, json_out(&out)["error"]["code"].as_str()), (1, Some("bad_args")));
}

/// rel 1e-9 (abs 1e-9 near zero).
// @spec CAP-12#7.1, README#5.5
fn close(got: Option<f64>, want: f64) -> bool {
    got.is_some_and(|g| g == want || (g - want).abs() <= 1e-9 * want.abs().max(1.0))
}

// @spec CAP-11#6.4, CAP-11#6.2, CAP-07#10, CAP-07#6.6
#[test]
fn summary_main_minion_group_emits_minion_and_infernal_legion() {
    let path = "fixtures/moonlaif.char.json";
    // Group 4: Summon Spectre (PlagueBringer) with Infernal Legion.
    let (code, out, _) = run(&["summary", path, "--main", "4"], None);
    assert_eq!(code, 0, "{out}");
    let s = json_out(&out);
    let m = &s["minion"];
    assert_eq!(m["MinionType"], "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer", "{m}");
    assert!(m["MinionName"].is_string() && m["MinionLevel"].is_number(), "{m}");
    assert_eq!((m["Life"].as_f64(), m["LifeInc"].as_f64(), m["LifeMore"].as_f64()), (Some(81173.0), Some(279.0), Some(1.2)), "{m}");
    assert_eq!((m["FireResist"].as_f64(), m["ColdResist"].as_f64(), m["LightningResist"].as_f64(), m["ChaosResist"].as_f64()), (Some(86.0), Some(83.0), Some(83.0), Some(27.0)));
    assert!(close(m["CombinedDPS"].as_f64(), 58965.52393253295), "{m}");
    assert!(close(m["TotalDPS"].as_f64(), 58965.52393253295), "{m}");
    assert_eq!(m["CritMultiplier"].as_f64(), Some(2.17));
    let il = s["infernalLegionIgniteDPS"].as_f64();
    assert!(close(il, 207688.32), "{s}");
    // The IL ignite is reported beside, never inside, the minion's CombinedDPS.
    assert!(m["CombinedDPS"].as_f64().unwrap() < il.unwrap());
    // Group 8: BogCorpse.
    let (_, out, _) = run(&["summary", path, "--main", "8"], None);
    let s8 = json_out(&out);
    assert_eq!(s8["minion"]["Life"].as_f64(), Some(38144.0));
    assert!(close(s8["minion"]["CombinedDPS"].as_f64(), 22826.430764461387), "{s8}");
    assert!(close(s8["infernalLegionIgniteDPS"].as_f64(), 152753.664), "{s8}");
    // A non-minion main skill has no minion section and no IL member.
    let (_, out, _) = run(&["summary", path, "--main", "5"], None);
    let s5 = json_out(&out);
    assert!(s5.get("minion").is_none() && s5.get("infernalLegionIgniteDPS").is_none(), "{s5}");
}

// @spec CAP-11#6.2, CAP-10#5, CAP-10#6.1, CAP-10#6.7
#[test]
fn config_list_and_get_commands() {
    let (code, out, _) = run(&["config", "list", "--section", "Enemy Stats", "--keyword", "boss"], None);
    assert_eq!(code, 0, "{out}");
    let l = json_out(&out);
    let opts = l["options"].as_array().unwrap();
    assert!(!opts.is_empty() && opts.iter().all(|o| o["section"] == "Enemy Stats"), "{l}");
    let boss = opts.iter().find(|o| o["var"] == "enemyIsBoss").expect("enemyIsBoss listed");
    assert_eq!(boss["list"], json!([{ "val": "None" }, { "val": "Boss" }, { "val": "Pinnacle" }, { "val": "Uber" }]));
    assert_eq!(l["presets"], json!(["mapping", "boss", "pinnacle", "uber"]));
    let (_, out, _) = run(&["config", "list"], None);
    let all = json_out(&out)["options"].as_array().unwrap().len();
    let (_, out, _) = run(&["config", "list", "fixtures/moonlaif.char.json"], None);
    let relevant = json_out(&out)["options"].as_array().unwrap().len();
    assert!(relevant < all, "options gated on skills moonlaif lacks are dropped ({relevant} of {all})");

    let (code, out, _) = run(&["config", "get", "fixtures/moonlaif.char.json"], None);
    assert_eq!(code, 0, "{out}");
    let g = json_out(&out);
    let vals = g["values"].as_array().unwrap();
    assert_eq!(vals.len(), all, "every schema option has a value row");
    assert!(vals.iter().any(|v| v["status"] == "input"), "quest rewards / saved inputs are inputs");
    let boss = vals.iter().find(|v| v["var"] == "enemyIsBoss").unwrap();
    assert_eq!((boss["value"].as_str(), boss["default"].as_str()), (Some("Pinnacle"), Some("Pinnacle")));
    assert_eq!(g["context_hash"].as_str().map(str::len), Some(16));
    let (_, out, _) = run(&["config", "get", "fixtures/moonlaif.char.json", "--preset", "uber"], None);
    let u = json_out(&out);
    let boss = u["values"].as_array().unwrap().iter().find(|v| v["var"] == "enemyIsBoss").unwrap().clone();
    assert_eq!((boss["value"].as_str(), boss["status"].as_str(), u["preset"].as_str()), (Some("Uber"), Some("input"), Some("uber")));
    assert_ne!(u["context_hash"], g["context_hash"]);
    for args in [&["config"][..], &["config", "get"][..], &["config", "explode", "x"][..], &["config", "list", "a", "b"][..]] {
        assert_eq!(run(args, None).0, 2, "{args:?}");
    }
}

// ---------------------------------------------------------------------------
// Server harness
// ---------------------------------------------------------------------------

struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    out: Receiver<String>,
    err: Receiver<String>,
}

// @spec CAP-11#7.1
fn lines(r: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for l in BufReader::new(r).lines() {
            let Ok(l) = l else { return };
            if tx.send(l).is_err() {
                return;
            }
        }
    });
    rx
}

impl Server {
    // @spec CAP-11#7.1
    fn start(args: &[&str]) -> Server {
        let pp = pack_path();
        let mut full = args.to_vec();
        full.extend(["--pack", pp.as_str()]);
        let mut c = pob2(&full);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let out = lines(child.stdout.take().unwrap());
        let err = lines(child.stderr.take().unwrap());
        let stdin = child.stdin.take();
        Server { child, stdin, out, err }
    }
    // @spec CAP-11#7.1
    fn line(rx: &Receiver<String>) -> Value {
        let l = rx.recv_timeout(Duration::from_secs(30)).expect("server line");
        serde_json::from_str(&l).unwrap_or_else(|e| panic!("{e}: {l}"))
    }
    // @spec CAP-11#7.1
    fn send_raw(&mut self, s: &str) {
        let w = self.stdin.as_mut().unwrap();
        w.write_all(s.as_bytes()).unwrap();
        w.flush().unwrap();
    }
    // @spec CAP-11#7.1
    fn call(&mut self, v: Value) -> Value {
        self.send_raw(&format!("{v}\n"));
        Server::line(&self.out)
    }
    // @spec CAP-11#7.1
    fn wait(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s.code().unwrap_or(-1);
            }
            assert!(Instant::now() < deadline, "server did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// HTTP ready record → (addr, token, record).
    // @spec CAP-11#7.1
    fn http_ready(&self) -> (SocketAddr, String, Value) {
        let r = Server::line(&self.err);
        assert_eq!(r["ready"], true, "{r}");
        assert_eq!(r["transport"], "loopback-http");
        (r["endpoint"].as_str().unwrap().parse().unwrap(), r["token"].as_str().unwrap().to_owned(), r)
    }
}

impl Drop for Server {
    // @spec CAP-11#7.1
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// @spec CAP-11#7.1
fn result(r: &Value) -> &Value {
    assert!(r.get("error").is_none(), "unexpected error: {r}");
    &r["result"]
}

// @spec CAP-11#9
fn err_code(r: &Value) -> &str {
    r["error"]["code"].as_str().unwrap_or_else(|| panic!("expected error: {r}"))
}

// ---------------------------------------------------------------------------
// stdio
// ---------------------------------------------------------------------------

// @spec CAP-11#7.1, CAP-11#7.2, CAP-11#5.2, CAP-11#9, CAP-11#11, CAP-11#15.3
#[test]
fn stdio_server_phase0_session() {
    let mut s = Server::start(&["serve"]);
    let ready = Server::line(&s.out);
    assert_eq!(ready["id"], 0);
    assert_eq!(ready["result"]["ready"], true);
    assert_eq!(ready["result"]["transport"], "stdio");
    assert_eq!(ready["result"]["pack_hash"].as_str().unwrap().len(), 64);

    let caps = s.call(json!({ "id": 1, "method": "capabilities" }));
    let c = result(&caps);
    assert_eq!(c["protocol"], "pob2-rpc/1");
    assert_eq!(c["schemas"], json!(["pob2/1"]));
    assert_eq!(c["transport"], "stdio");
    assert!(c["features"].as_array().unwrap().iter().any(|f| f == "tree_layout"), "{c}");
    let methods: Vec<&str> = c["methods"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    for m in [
        "capabilities", "hello", "ping", "load", "info", "inspect", "groups", "builds", "drop", "selftest", "schema", "shutdown", "summary", "tree_layout", "tree_state",
        "node_detail", "set_main", "evaluate", "config_schema", "config_get",
    ] {
        assert!(methods.contains(&m), "{m}");
    }
    for m in ["set_fulldps", "allocate", "deallocate", "breakdown", "breakdown_tree", "export", "session_open", "session_apply", "session_undo", "session_redo", "session_diff", "session_commit"] {
        assert!(methods.contains(&m), "{m} (Phase 5)");
    }
    for f in ["breakdown", "edit_session", "export"] {
        assert!(c["features"].as_array().unwrap().iter().any(|x| x == f), "feature {f}");
    }
    for m in ["whatif", "hover_delta", "search", "subscribe"] {
        assert!(methods.contains(&m), "{m} (Phase 6)");
    }
    for m in ["nodepower", "heatmap", "upgrade"] {
        assert!(methods.contains(&m), "{m} (Phase 6 sweeps)");
    }
    assert!(!methods.contains(&"set_config"), "set_config is not served yet");
    assert_eq!(result(&s.call(json!({ "id": 2, "method": "hello" })))["protocol"], "pob2-rpc/1");
    let ping = s.call(json!({ "id": 3, "method": "ping" }));
    assert_eq!(result(&ping)["pong"], true);
    assert!(ping["ms"].is_number());

    // no_build before any load.
    assert_eq!(err_code(&s.call(json!({ "id": 4, "method": "info" }))), "no_build");

    let load = s.call(json!({ "id": 5, "method": "load", "params": { "json": moonlaif() } }));
    let l = result(&load);
    assert_eq!((l["build_id"].as_str(), l["snapshot_id"].as_str()), (Some("b1"), Some("s1")));
    assert_eq!(l["name"], "moonlaif");
    for (k, want) in oracle("info").as_object().unwrap() {
        assert_eq!(&l[k], want, "load.{k}");
    }
    let info = s.call(json!({ "id": 6, "method": "info", "params": { "build": "b1" } }));
    assert_eq!(result(&info)["mainSkill"], "Spectre: Gargantuan Wasp");
    let groups = s.call(json!({ "id": 7, "method": "groups" }));
    assert_eq!(result(&groups)["groups"], oracle("groups"));
    assert_eq!(result(&groups)["build_id"], "b1");
    let ins = s.call(json!({ "id": 8, "method": "inspect" }));
    assert_eq!(result(&ins)["tree"]["allocated"], 128);

    // A second build (XML, named) becomes the default.
    let load2 = s.call(json!({ "id": 9, "method": "load", "params": { "xml": pob2_cli::selftest::MICRO_XML, "name": "micro" } }));
    assert_eq!(result(&load2)["build_id"], "b2");
    assert_eq!(result(&load2)["name"], "micro");
    assert_eq!(result(&s.call(json!({ "id": 10, "method": "info" })))["build_id"], "b2");
    let builds = s.call(json!({ "id": 11, "method": "builds" }));
    assert_eq!(result(&builds)["builds"], json!([
        { "build_id": "b1", "snapshot_id": "s1", "name": "moonlaif" },
        { "build_id": "b2", "snapshot_id": "s2", "name": "micro" }
    ]));
    assert_eq!(result(&s.call(json!({ "id": 12, "method": "drop", "params": { "build": "b2" } })))["dropped"], "b2");
    assert_eq!(result(&s.call(json!({ "id": 13, "method": "info" })))["build_id"], "b1", "default falls back to the newest remaining");

    // Error taxonomy (CAP-11 §9) on stdio; the server keeps serving after each.
    assert_eq!(err_code(&s.call(json!({ "id": 14, "method": "drop", "params": { "build": "b2" } }))), "not_found");
    assert_eq!(err_code(&s.call(json!({ "id": 15, "method": "info", "params": { "build": "b99" } }))), "not_found");
    assert_eq!(err_code(&s.call(json!({ "id": 16, "method": "load", "params": {} }))), "bad_args");
    assert_eq!(err_code(&s.call(json!({ "id": 17, "method": "load", "params": { "xml": "<a/>", "json": "{}" } }))), "bad_args");
    assert_eq!(err_code(&s.call(json!({ "id": 18, "method": "info", "params": [1] }))), "bad_args");
    let imp = s.call(json!({ "id": 19, "method": "load", "params": { "xml": POE1 } }));
    assert_eq!(err_code(&imp), "import");
    assert_eq!(imp["error"]["data"]["code"], "import.poe1_build");
    // Phase 1 and 2 methods are served; later-phase methods stay `unsupported`.
    let summary = s.call(json!({ "id": 20, "method": "summary", "params": { "build": "b1" } }));
    assert_eq!(result(&summary)["player"]["Life"].as_f64(), Some(1747.0));
    // evaluate never mutates: per-query main group + preset, same snapshot, saved main group kept.
    let ev = s.call(json!({ "id": 201, "method": "evaluate", "params": { "build": "b1", "main": 5, "preset": "uber" } }));
    assert_eq!((result(&ev)["player"]["CombinedDPS"].as_f64(), result(&ev)["snapshot_id"].as_str()), (Some(172.68095000000002), Some("s1")));
    assert_eq!(result(&s.call(json!({ "id": 202, "method": "info", "params": { "build": "b1" } })))["mainSocketGroup"], 4);
    // set_main publishes a new snapshot; summary then follows the new main group.
    let sm = s.call(json!({ "id": 203, "method": "set_main", "params": { "build": "b1", "group": "Frost Bomb" } }));
    let smr = result(&sm);
    assert_eq!((smr["mainSocketGroup"].as_u64(), smr["build_id"].as_str(), smr["snapshot_id"].as_str()), (Some(5), Some("b1"), Some("s3")));
    let s5 = s.call(json!({ "id": 204, "method": "summary", "params": { "build": "b1" } }));
    assert_eq!((result(&s5)["player"]["TotalDPS"].as_f64(), result(&s5)["snapshot_id"].as_str()), (Some(575.6031666666668), Some("s3")));
    assert_eq!(err_code(&s.call(json!({ "id": 205, "method": "set_main", "params": { "group": 42 } }))), "not_found");
    let cg = s.call(json!({ "id": 206, "method": "config_get", "params": { "build": "b1" } }));
    assert_eq!(result(&cg)["context_hash"], result(&s5)["config"]["context_hash"]);
    let cs = s.call(json!({ "id": 207, "method": "config_schema", "params": { "keyword": "enemyIsBoss" } }));
    assert_eq!(result(&cs)["options"][0]["var"], "enemyIsBoss");
    let layout = s.call(json!({ "id": 21, "method": "tree_layout", "params": { "tree_version": "0_5" } }));
    assert_eq!(result(&layout)["nodes"].as_array().map(Vec::len), Some(4914));
    assert_eq!(err_code(&s.call(json!({ "id": 211, "method": "nodepower", "params": { "build": "b99" } }))), "not_found", "nodepower is served");
    assert_eq!(err_code(&s.call(json!({ "id": 212, "method": "whatif" }))), "bad_args", "whatif is served: no edits is bad_args");
    assert_eq!(err_code(&s.call(json!({ "id": 22, "method": "session_open", "params": { "build": "b99" } }))), "not_found");
    assert_eq!(err_code(&s.call(json!({ "id": 23, "method": "frobnicate" }))), "no_method");
    s.send_raw("this is not json\n");
    let p = Server::line(&s.out);
    assert_eq!(err_code(&p), "parse");
    assert!(p["id"].is_null());
    assert_eq!(err_code(&s.call(json!({ "id": 24 }))), "parse", "missing method");

    // Blank lines are ignored; jsonrpc is echoed; batches answer in order.
    s.send_raw("\n   \n");
    let rpc2 = s.call(json!({ "jsonrpc": "2.0", "id": "x", "method": "ping" }));
    assert_eq!((rpc2["jsonrpc"].as_str(), rpc2["id"].as_str()), (Some("2.0"), Some("x")));
    let batch = s.call(json!([{ "id": 30, "method": "ping" }, { "id": 31, "method": "nope" }, { "id": 32, "method": "builds" }]));
    let b = batch.as_array().unwrap();
    assert_eq!(b.len(), 3);
    assert_eq!(b[0]["id"], 30);
    assert_eq!(err_code(&b[1]), "no_method");
    assert_eq!(b[2]["id"], 32);
    assert_eq!(err_code(&s.call(json!([]))), "bad_args");
    let big: Vec<Value> = (0..65).map(|i| json!({ "id": i, "method": "ping" })).collect();
    assert_eq!(err_code(&s.call(Value::Array(big))), "bad_args");

    // schema / selftest / cancel.
    let sch = s.call(json!({ "id": 40, "method": "schema", "params": { "type": "InfoResult" } }));
    assert_eq!(result(&sch)["json_schema"]["title"], "InfoResult");
    assert_eq!(err_code(&s.call(json!({ "id": 41, "method": "schema", "params": { "type": "Nope" } }))), "not_found");
    let st = s.call(json!({ "id": 42, "method": "selftest" }));
    assert_eq!(result(&st)["failed"], 0, "{st}");
    assert_eq!(result(&s.call(json!({ "id": 43, "method": "cancel", "params": { "id": 7 } })))["ok"], false);

    let bye = s.call(json!({ "id": 99, "method": "shutdown" }));
    assert_eq!(result(&bye)["bye"], true);
    assert_eq!(s.wait(), 0);
}

// @spec CAP-11#7.1
#[test]
fn stdio_eof_ends_the_server() {
    let mut s = Server::start(&["serve", "--stdio"]);
    let _ = Server::line(&s.out);
    drop(s.stdin.take());
    assert_eq!(s.wait(), 0);
}

// ---------------------------------------------------------------------------
// Loopback HTTP + WebSocket
// ---------------------------------------------------------------------------

// @spec CAP-11#7.1
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pob2-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

// @spec CAP-11#7.1, CAP-11#9, CAP-11#5.2, CAP-13#5, CAP-11#15.8
#[test]
fn http_auth_guards_rpc_ws_fixtures_and_report() {
    let report = scratch("report.json");
    std::fs::write(&report, r#"{"header":{"schema":"pob2-parity/1"},"verdict":"green","entries":[]}"#).unwrap();
    let report_s = report.display().to_string();
    let mut s = Server::start(&[
        "serve", "--http", "127.0.0.1:0", "--corpus", "fixtures", "--report", &report_s, "--allow-origin", "http://localhost:5173",
    ]);
    let (addr, token, ready) = s.http_ready();
    assert_eq!(token.len(), 64);
    assert_eq!(ready["url"], format!("http://{addr}"));
    let auth = format!("Bearer {token}");
    let ping = json!({ "id": 1, "method": "ping" });

    // Token: missing / wrong ⇒ 401 with a structured body.
    let r = client::post_rpc(addr, None, &ping).unwrap();
    assert_eq!(r.status, 401);
    assert_eq!(r.json().unwrap()["error"]["code"], "unauthorized");
    assert_eq!(client::post_rpc(addr, Some("deadbeef"), &ping).unwrap().status, 401);
    let r = client::http(addr, "POST", "/rpc", &[("Authorization", &format!("Basic {token}"))], ping.to_string().as_bytes()).unwrap();
    assert_eq!(r.status, 401, "only the Bearer scheme");
    // Host (DNS rebinding) and Origin guards ⇒ 403.
    let r = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Host", "attacker.example")], ping.to_string().as_bytes()).unwrap();
    assert_eq!(r.status, 403);
    assert_eq!(r.json().unwrap()["error"]["data"]["diagnostic"]["code"], "rpc.origin_rejected");
    let r = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Origin", "http://evil.example")], ping.to_string().as_bytes()).unwrap();
    assert_eq!(r.status, 403);
    assert!(r.header("access-control-allow-origin").is_none(), "no wildcard CORS");
    // Same-origin and --allow-origin pass; only the allowed foreign origin gets a CORS header.
    let same = format!("http://{addr}");
    let r = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Origin", &same)], ping.to_string().as_bytes()).unwrap();
    assert_eq!(r.status, 200);
    assert!(r.header("access-control-allow-origin").is_none());
    let r = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Origin", "http://localhost:5173")], ping.to_string().as_bytes()).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.header("access-control-allow-origin"), Some("http://localhost:5173"));
    let r = client::http(addr, "OPTIONS", "/rpc", &[("Origin", "http://localhost:5173"), ("Access-Control-Request-Method", "POST")], b"").unwrap();
    assert_eq!(r.status, 204);
    assert!(r.header("access-control-allow-headers").unwrap().contains("Authorization"));

    // RPC: single, batch, parse error, transport label.
    let caps = client::post_rpc(addr, Some(&token), &json!({ "id": 2, "method": "capabilities" })).unwrap();
    assert_eq!(caps.status, 200);
    assert_eq!(caps.header("cache-control"), Some("no-store"));
    assert_eq!(caps.json().unwrap()["result"]["transport"], "loopback-http");
    let load = client::post_rpc(addr, Some(&token), &json!({ "id": 3, "method": "load", "params": { "json": moonlaif() } })).unwrap();
    assert_eq!(load.json().unwrap()["result"]["build_id"], "b1");
    let batch = client::post_rpc(addr, Some(&token), &json!([{ "id": 4, "method": "info" }, { "id": 5, "method": "groups" }])).unwrap();
    let b = batch.json().unwrap();
    assert_eq!(b[0]["result"]["class"], "Witch");
    assert_eq!(b[1]["result"]["groups"], oracle("groups"));
    let bad = client::http(addr, "POST", "/rpc", &[("Authorization", &auth)], b"{nope").unwrap();
    assert_eq!(bad.status, 200);
    assert_eq!(bad.json().unwrap()["error"]["code"], "parse");
    assert_eq!(client::http(addr, "GET", "/rpc", &[("Authorization", &auth)], b"").unwrap().status, 405);
    let huge = client::http(addr, "POST", "/rpc", &[("Authorization", &auth), ("Content-Length", "999999999999")], b"").unwrap();
    assert_eq!(huge.status, 413);

    // Fixtures and report: token required; ids never become paths.
    assert_eq!(client::http(addr, "GET", "/fixtures", &[], b"").unwrap().status, 401);
    assert_eq!(client::http(addr, "GET", "/report.json", &[], b"").unwrap().status, 401);
    assert_eq!(client::http(addr, "GET", "/fixtures/moonlaif", &[], b"").unwrap().status, 401);
    let f = client::http(addr, "GET", "/fixtures", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(f.json().unwrap(), json!({ "entries": [
        { "id": "moonlaif", "label": "moonlaif (Witch/Lich 97)", "format": "json" },
        { "id": "phase2_attack", "label": "phase2_attack (Ranger/Deadeye 85)", "format": "xml" },
        { "id": "phase2_dot", "label": "phase2_dot (Ranger/Pathfinder 85)", "format": "xml" }
    ] }));
    let atk = client::http(addr, "GET", "/fixtures/phase2_attack", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(atk.status, 200);
    assert!(atk.text().starts_with("<?xml") || atk.text().contains("<PathOfBuilding2"), "phase2_attack serves its XML");
    let fx = client::http(addr, "GET", "/fixtures/moonlaif", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(fx.status, 200);
    assert_eq!(fx.text(), moonlaif());
    let trav = client::http(addr, "GET", "/fixtures/..%2FCargo.toml", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(trav.status, 404);
    let rep = client::http(addr, "GET", "/report.json", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(rep.json().unwrap()["verdict"], "green");
    // `serve` does not mount the UI.
    assert_eq!(client::http(addr, "GET", "/", &[], b"").unwrap().status, 404);

    // WebSocket: token via query or Bearer; Host/Origin guards apply to the upgrade.
    assert!(matches!(client::ws_connect(addr, "/ws", &[]).unwrap(), Err(401)));
    assert!(matches!(client::ws_connect(addr, "/ws?token=bad", &[]).unwrap(), Err(401)));
    assert!(matches!(client::ws_connect(addr, &format!("/ws?token={token}"), &[("Origin", "http://evil.example")]).unwrap(), Err(403)));
    assert!(matches!(client::ws_connect(addr, &format!("/ws?token={token}"), &[("Host", "evil.example")]).unwrap(), Err(403)));
    let mut ws = client::ws_connect(addr, "/ws", &[("Authorization", &auth)]).unwrap().unwrap();
    assert_eq!(ws.call(&json!({ "id": 6, "method": "capabilities" })).unwrap()["result"]["transport"], "loopback-ws");
    ws.close().unwrap();
    let mut ws = client::ws_connect(addr, &format!("/ws?token={token}"), &[("Origin", &same)]).unwrap().unwrap();
    let r = ws.call(&json!([
        { "id": 7, "method": "builds" }, { "id": 8, "method": "summary" }, { "id": 81, "method": "whatif" }, { "id": 82, "method": "nodepower", "params": { "build": "b99" } },
        { "id": 83, "method": "evaluate", "params": { "main": "frost", "preset": "mapping" } }
    ])).unwrap();
    // Phase 2: `evaluate` on the shared build (Frost Bomb, mapping preset).
    assert_eq!(result(&r[4])["player"]["CombinedDPS"].as_f64(), Some(986.6171250000001), "{}", r[4]);
    assert_eq!(r[0]["result"]["builds"][0]["build_id"], "b1", "listeners share builds");
    // Phase 1: `summary` is served on the shared moonlaif build.
    let player = &result(&r[1])["player"];
    assert_eq!((player["Life"].as_f64(), player["EnergyShield"].as_f64(), player["Spirit"].as_f64()), (Some(1747.0), Some(10404.0), Some(451.0)), "{player}");
    // `whatif` and the sweeps are served (no edits ⇒ bad_args; unknown build ⇒ not_found).
    assert_eq!(err_code(&r[2]), "bad_args");
    assert_eq!(err_code(&r[3]), "not_found");
    // Large frame (>64 KiB, 8-byte length form) round-trips.
    let l = ws.call(&json!({ "id": 9, "method": "load", "params": { "json": moonlaif(), "name": "again" } })).unwrap();
    assert_eq!(l["result"]["build_id"], "b2");
    let bye = ws.call(&json!({ "id": 10, "method": "shutdown" })).unwrap();
    assert_eq!(bye["result"]["bye"], true);
    assert_eq!(s.wait(), 0);
}

// @spec CAP-11#12, CAP-11#13
#[test]
fn http_bind_errors() {
    for addr in ["0.0.0.0:0", "192.168.1.10:8080", "example.com:80"] {
        let (code, out, err) = run(&["serve", "--http", addr], None);
        assert_eq!(code, 2, "{addr}");
        assert!(out.is_empty());
        assert!(err.contains("cli.non_loopback_bind"), "{err}");
    }
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port().to_string();
    let (code, _, err) = run(&["serve", "--http", &format!("127.0.0.1:{port}")], None);
    assert_eq!(code, 1);
    assert!(err.contains("ipc.endpoint_in_use"), "{err}");
}

// ---------------------------------------------------------------------------
// Unix domain socket
// ---------------------------------------------------------------------------

// @spec CAP-11#7.1, CAP-11#12
#[cfg(unix)]
#[test]
fn unix_socket_mode_stale_in_use_and_cleanup() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = scratch("pob2.sock");
    let _ = std::fs::remove_file(&path);
    // A stale socket file (listener gone) is unlinked first.
    drop(UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    let ps = path.display().to_string();
    let mut s = Server::start(&["serve", "--socket", &ps]);
    let ready = Server::line(&s.err);
    assert_eq!(ready["transport"], "unix-socket");
    assert_eq!(ready["endpoint"], ps);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

    // A second server on the same endpoint fails with ipc.endpoint_in_use.
    let (code, _, err) = run(&["serve", "--socket", &ps], None);
    assert_eq!(code, 1);
    assert!(err.contains("ipc.endpoint_in_use"), "{err}");

    let conn = UnixStream::connect(&path).unwrap();
    let mut w = conn.try_clone().unwrap();
    let mut r = BufReader::new(conn);
    let mut call = |v: Value| {
        writeln!(w, "{v}").unwrap();
        let mut l = String::new();
        r.read_line(&mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()
    };
    assert_eq!(call(json!({ "id": 1, "method": "capabilities" }))["result"]["transport"], "unix-socket");
    assert_eq!(call(json!({ "id": 2, "method": "load", "params": { "json": moonlaif() } }))["result"]["class"], "Witch");
    assert_eq!(err_code(&call(json!({ "id": 3, "method": "nodepower", "params": { "build": "b99" } }))), "not_found");
    assert_eq!(err_code(&call(json!({ "id": 4, "method": "whatif" }))), "bad_args");

    // SIGTERM ⇒ graceful shutdown, endpoint removed.
    let st = Command::new("kill").args(["-TERM", &s.child.id().to_string()]).status().unwrap();
    assert!(st.success());
    assert_eq!(s.wait(), 0);
    assert!(!path.exists(), "socket removed on SIGTERM");

    // A regular file at the path is never replaced.
    std::fs::write(&path, "not a socket").unwrap();
    let (code, _, err) = run(&["serve", "--socket", &ps], None);
    assert_eq!(code, 1);
    assert!(err.contains("not a socket"), "{err}");
    std::fs::remove_file(&path).unwrap();
}

// ---------------------------------------------------------------------------
// UI launcher
// ---------------------------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.6, CAP-11#10.1
#[cfg(feature = "ui")]
#[test]
fn ui_serves_embedded_bundle_preloaded_builds_corpus_and_report() {
    let report = scratch("ui-report.json");
    std::fs::write(&report, r#"{"header":{"schema":"pob2-parity/1"},"verdict":"green","entries":[]}"#).unwrap();
    let rs = report.display().to_string();
    let mut s = Server::start(&["ui", "--no-open", "--port", "0", "fixtures/moonlaif.char.json", "--report", &rs]);
    let (addr, token, ready) = s.http_ready();
    assert_eq!(ready["url"], format!("http://{addr}/#token={token}"));
    for (path, ct, needle) in [
        ("/", "text/html", "<script type=\"module\" src=\"app.js\">"),
        ("/index.html", "text/html", "pob2"),
        ("/app.js", "text/javascript", "Pob2Client"),
        ("/sdk.js", "text/javascript", "export class Pob2Client"),
        ("/styles.css", "text/css", "{"),
    ] {
        let r = client::http(addr, "GET", path, &[], b"").unwrap();
        assert_eq!(r.status, 200, "{path}");
        assert!(r.header("content-type").unwrap().starts_with(ct), "{path}");
        assert!(r.text().contains(needle), "{path}");
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    }
    assert_eq!(client::http(addr, "GET", "/app.js", &[("Host", "evil.example")], b"").unwrap().status, 403);
    assert_eq!(client::http(addr, "GET", "/nope.js", &[], b"").unwrap().status, 404);
    let builds = client::post_rpc(addr, Some(&token), &json!({ "id": 1, "method": "builds" })).unwrap().json().unwrap();
    assert_eq!(builds["result"]["builds"][0]["name"], "moonlaif");
    let auth = format!("Bearer {token}");
    // fixtures default to ./fixtures because fixtures/corpus.json exists in the cwd.
    let f = client::http(addr, "GET", "/fixtures", &[("Authorization", &auth)], b"").unwrap();
    assert_eq!(f.json().unwrap()["entries"][0]["id"], "moonlaif");
    assert_eq!(client::http(addr, "GET", "/report.json", &[("Authorization", &auth)], b"").unwrap().json().unwrap()["verdict"], "green");
    let bye = client::post_rpc(addr, Some(&token), &json!({ "id": 2, "method": "shutdown" })).unwrap();
    assert_eq!(bye.json().unwrap()["result"]["bye"], true);
    assert_eq!(s.wait(), 0);
}

// @spec CAP-13#5, CAP-13#6.6, CAP-11#6.1, CAP-11#12
#[cfg(feature = "ui")]
#[test]
fn ui_rejects_bad_inputs() {
    let (code, _, err) = run(&["ui", "--no-open", "no-such-build.json"], None);
    assert_eq!(code, 2);
    assert!(err.contains("no-such-build.json"));
    let (code, _, _) = run(&["ui", "--no-open", "--report", "no-such-report.json"], None);
    assert_eq!(code, 2);
    let (code, out, _) = run(&["ui", "--no-open", "-"], Some(POE1));
    assert_eq!(code, 1);
    assert_eq!(json_out(&out)["error"]["code"], "import");
    let (code, _, err) = run(&["ui", "--no-open", "--http", "0.0.0.0:0"], None);
    assert_eq!(code, 2);
    assert!(err.contains("cli.non_loopback_bind"));
}

// @spec CAP-13#5, CAP-11#10.1, CAP-11#9
#[cfg(not(feature = "ui"))]
#[test]
fn ui_is_unsupported_without_the_feature() {
    let (code, out, _) = run(&["ui", "--no-open"], None);
    assert_eq!(code, 1);
    let e = json_out(&out);
    assert_eq!(e["error"]["code"], "unsupported");
    assert_eq!(e["error"]["data"]["feature"], "ui");
}

// ---------------------------------------------------------------------------
// Self-test
// ---------------------------------------------------------------------------

// @spec CAP-11#11, CAP-11#15.8, CAP-06#10.3
#[test]
fn selftest_passes_every_check() {
    let (code, out, _) = run(&["--selftest"], None);
    let v = json_out(&out);
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(v["failed"], 0);
    assert_eq!(v["passed"], 13);
    let p2 = v["checks"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().starts_with("phase 2:")).expect("phase 2 check");
    assert_eq!((p2["ok"].as_bool(), p2["detail"]["saved"]["CombinedDPS"].as_f64(), p2["detail"]["uber"]["CombinedDPS"].as_f64()), (Some(true), Some(575.6031666666668), Some(172.68095000000002)));
    let p3 = v["checks"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().starts_with("phase 3:")).expect("phase 3 check");
    let d3 = &p3["detail"];
    assert_eq!((p3["ok"].as_bool(), d3["Spirit"].as_f64(), d3["SpiritReserved"].as_f64(), d3["SpiritUnreserved"].as_f64()), (Some(true), Some(451.0), Some(219.0), Some(232.0)), "{p3}");
    assert_eq!(d3["groups"], json!({ "3": 12.0, "4": 54.0, "7": 26.0, "8": 35.0, "9": 74.0, "10": 18.0 }));
    assert_eq!(d3["over_reserved_diagnostics"], 0);
    let p4 = v["checks"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().starts_with("phase 4:")).expect("phase 4 check");
    let d4 = &p4["detail"];
    assert_eq!((p4["ok"].as_bool(), d4["4"]["Life"].as_f64(), d4["8"]["Life"].as_f64()), (Some(true), Some(81173.0), Some(38144.0)), "{p4}");
    assert_eq!(v["platform"]["os"], std::env::consts::OS);
    let (code, out, _) = run_raw(&["--selftest", "--pack", "/no/such.pack"], None);
    assert_eq!(code, 1);
    assert_eq!(json_out(&out)["failed"], 1);
}

// ---------------------------------------------------------------------------
// Phase 5: Full DPS, breakdowns, export, edit sessions
// ---------------------------------------------------------------------------

// @spec CAP-11#6.2, CAP-11#6.4, CAP-08#6.6, CAP-08#4, CAP-02#7
#[test]
fn phase5_summary_fulldps_breakdown_and_export_commands() {
    let path = "fixtures/moonlaif.char.json";
    let (code, out, _) = run(&["summary", path, "--fulldps", "4,8"], None);
    assert_eq!(code, 0, "{out}");
    let s = json_out(&out);
    assert!(close(s["player"]["FullDPS"].as_f64(), 289312.36818375153), "{}", s["player"]);
    assert!(close(s["player"]["TotalEHP"].as_f64(), 30655.75203249933), "{}", s["player"]);
    assert_eq!(s["player"]["PhysicalMaximumHitTaken"].as_f64(), Some(13987.0));
    let rows = s["fullDPS"].as_array().expect("fullDPS rows");
    assert!(rows.iter().any(|r| r["name"] == "Best Ignite DPS" && close(r["dps"].as_f64(), 207688.32)), "{rows:?}");
    let (code, out, _) = run(&["breakdown", path, "Life", "--tree"], None);
    assert_eq!(code, 0, "{out}");
    let b = json_out(&out);
    assert_eq!((b["stat"].as_str(), b["value"].as_f64(), b["root"]["node_id"].as_str()), (Some("Life"), Some(1747.0), Some("player.Life")), "{b}");
    let (_, out, _) = run(&["breakdown", path, "Life"], None);
    assert_eq!(json_out(&out)["value"].as_f64(), Some(1747.0));
    let (code, out, _) = run(&["export", path, "--format", "xml"], None);
    assert_eq!(code, 0);
    let x = json_out(&out);
    assert!(x["xml"].as_str().unwrap().contains("<PathOfBuilding2"), "{x}");
    let (_, out, _) = run(&["info", "-"], Some(x["xml"].as_str().unwrap()));
    assert_eq!(json_out(&out)["allocatedNodes"], 128);
    let (_, out, _) = run(&["export", path, "--format", "code"], None);
    let code_str = json_out(&out)["code"].as_str().unwrap().to_owned();
    let (_, out, _) = run(&["info", "-"], Some(&code_str));
    assert_eq!(json_out(&out)["source"], "code");
}

// @spec CAP-11#5.3, CAP-11#7.2, CAP-11#7.3, CAP-11#9, CAP-09#3
#[test]
fn phase5_rpc_sessions_mutations_and_conflicts() {
    let mut s = Server::start(&["serve"]);
    Server::line(&s.out);
    result(&s.call(json!({ "id": 1, "method": "load", "params": { "json": moonlaif() } })));
    let open = s.call(json!({ "id": 2, "method": "session_open" }));
    let sid = result(&open)["session"].as_str().unwrap().to_owned();
    assert_eq!((result(&open)["revision"].as_u64(), result(&open)["snapshot_id"].as_str()), (Some(0), Some("s1")));
    let ap = s.call(json!({ "id": 3, "method": "session_apply", "params": { "session": sid, "base_revision": 0, "edits": [{ "kind": "set_fulldps", "groups": [4, 8] }] } }));
    let a = result(&ap);
    assert_eq!(a["revision"], 1, "{ap}");
    assert_eq!(a["summary_delta"]["delta"]["Life"].as_f64(), Some(0.0), "{ap}");
    assert!(a["summary_delta"]["pct"].is_object(), "{ap}");
    assert_eq!(err_code(&s.call(json!({ "id": 4, "method": "session_apply", "params": { "session": sid, "base_revision": 0, "edits": [{ "kind": "set_main", "group": 5 }] } }))), "conflict");
    let sum = s.call(json!({ "id": 5, "method": "summary", "params": { "session": sid } }));
    assert!(close(result(&sum)["player"]["FullDPS"].as_f64(), 289312.36818375153), "{sum}");
    assert_eq!(result(&sum)["revision"], 1);
    assert_eq!(result(&s.call(json!({ "id": 6, "method": "session_undo", "params": { "session": sid } })))["revision"], 0);
    assert_eq!(err_code(&s.call(json!({ "id": 7, "method": "session_undo", "params": { "session": sid } }))), "not_found");
    assert_eq!(result(&s.call(json!({ "id": 8, "method": "session_redo", "params": { "session": sid } })))["revision"], 1);
    let diff = s.call(json!({ "id": 9, "method": "session_diff", "params": { "session": sid, "from": 0, "to": 1 } }));
    let d = result(&diff);
    assert_eq!(d["edits"], json!([{ "kind": "set_fulldps", "groups": [4, 8] }]));
    assert_eq!(d["build_diff"], json!(["skills.fullDPS"]));
    assert!(close(d["output_deltas"]["FullDPS"]["to"].as_f64(), 289312.36818375153), "{diff}");
    let commit = s.call(json!({ "id": 10, "method": "session_commit", "params": { "session": sid } }));
    assert_eq!((result(&commit)["snapshot_id"].as_str(), result(&commit)["revision"].as_u64()), (Some("s2"), Some(1)));
    let groups = s.call(json!({ "id": 11, "method": "groups" }));
    let flags: Vec<bool> = result(&groups)["groups"].as_array().unwrap().iter().map(|g| g["includeInFullDPS"].as_bool().unwrap()).collect();
    assert_eq!(flags.iter().enumerate().filter(|(_, f)| **f).map(|(i, _)| i + 1).collect::<Vec<_>>(), vec![4, 8]);
    // v0 mutations publish new snapshots.
    let sf = s.call(json!({ "id": 12, "method": "set_fulldps", "params": { "groups": "none" } }));
    assert_eq!(result(&sf)["snapshot_id"], "s3");
    assert_eq!(err_code(&s.call(json!({ "id": 13, "method": "set_fulldps", "params": { "groups": [42] } }))), "not_found");
    let ex = s.call(json!({ "id": 14, "method": "export", "params": { "session": sid, "revision": 0 } }));
    assert!(result(&ex)["xml"].as_str().unwrap().contains("<PathOfBuilding2"));
    let ex_b = s.call(json!({ "id": 17, "method": "export", "params": { "format": "build" } }));
    let ex_b_json: Value = serde_json::from_str(result(&ex_b)["build"].as_str().unwrap()).unwrap();
    assert_eq!(ex_b_json["ascendancy"], "Witch3");
    let bt = s.call(json!({ "id": 15, "method": "breakdown_tree", "params": { "stat": "Life" } }));
    assert_eq!(result(&bt)["value"].as_f64(), Some(1747.0));
    assert_eq!(err_code(&s.call(json!({ "id": 16, "method": "allocate", "params": { "ids": [] } }))), "bad_args");
    assert_eq!(result(&s.call(json!({ "id": 99, "method": "shutdown" })))["bye"], true);
    assert_eq!(s.wait(), 0);
}

// @spec CAP-02#6.2, CAP-05#6.3, CAP-09#5, CAP-09#9, CAP-11#6.2
#[test]
fn phase7_clipboard_items_in_whatif_upgrade_and_rpc() {
    let build = "fixtures/moonlaif.char.json";
    let rare_body = "crates/pob2-model/tests/fixtures/clipboard/rare_body_armour.txt";
    let magic_charm = "crates/pob2-model/tests/fixtures/clipboard/magic_charm.txt";

    // CLI whatif --replace-item with raw PoE2 Ctrl+C clipboard text (with (rune) lines) + Scorecard.
    let (code, out, _) = run(
        &["whatif", build, "--replace-item", &format!("Body Armour={rare_body}"), "--scorecard", "--fast"],
        None,
    );
    assert_eq!(code, 0, "{out}");
    let w = json_out(&out);
    assert_eq!(w["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5), "{w}");
    assert!(w["red_flags"].is_array(), "{w}");
    assert!(w["delta"]["Life"].as_f64().is_some(), "{w}");

    // CLI whatif --replace-item with a Magic PoE2 Ctrl+C charm (affix-wrapped base name).
    let (code, out, _) = run(
        &["whatif", build, "--replace-item", &format!("Charm 1={magic_charm}"), "--scorecard", "--fast"],
        None,
    );
    assert_eq!(code, 0, "{out}");
    let wc = json_out(&out);
    assert_eq!(wc["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5), "{wc}");
    assert!(wc["red_flags"].is_array(), "{wc}");

    // CLI upgrade --kind item with raw PoE2 Ctrl+C clipboard text.
    let (code, out, _) = run(
        &["upgrade", build, "--kind", "item", "--slot", "Body Armour", "--item", rare_body, "--stat", "Life", "--scorecard", "--fast"],
        None,
    );
    assert_eq!(code, 0, "{out}");
    let up = json_out(&out);
    let rows = up["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{up}");
    assert_eq!(rows[0]["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5), "{up}");
    assert!(rows[0]["red_flags"].is_array(), "{up}");

    // RPC whatif (replace_item) with raw PoE2 Ctrl+C clipboard text.
    let clip_text = std::fs::read_to_string(repo().join(rare_body)).unwrap();
    let mut s = Server::start(&["serve"]);
    Server::line(&s.out);
    result(&s.call(json!({ "id": 1, "method": "load", "params": { "json": moonlaif() } })));
    let wi = s.call(json!({
        "id": 2,
        "method": "whatif",
        "params": {
            "edits": [{ "kind": "replace_item", "slot": "Body Armour", "item": clip_text }],
            "scorecard": true,
            "fast": true
        }
    }));
    let wr = result(&wi);
    assert_eq!(wr["scorecard"]["dimensions"].as_array().map(Vec::len), Some(5), "{wr}");
    assert!(wr["red_flags"].is_array(), "{wr}");
    assert_eq!(result(&s.call(json!({ "id": 99, "method": "shutdown" })))["bye"], true);
    assert_eq!(s.wait(), 0);
}
