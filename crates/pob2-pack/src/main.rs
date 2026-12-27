//! pob2-pack: compile PoB2 Raw IR into a pob2 Data Pack and coverage report (CAP-01).

use pob2_data::{severity_counts, Pack};
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "pob2-pack — compile PoB2 game data into a pob2 Data Pack (CAP-01)

usage:
  pob2-pack build --fork <PathOfBuilding-PoE2 dir> [--ir-out DIR] [--luajit BIN] [--exporter FILE]
                  [--out packs/poe2-1_0.pack] [--coverage packs/coverage.json]
                  [--parser-rules FILE] [--config-rules FILE] [--no-rules]
  pob2-pack build --ir <Raw IR dir> [--out ...] [--coverage ...] [rules options]
  pob2-pack embed <pack> [--parser-rules FILE] [--config-rules FILE] [--out FILE]
                              fold the rule files into an existing pack (single-file pack)
  pob2-pack import-tree --base <base.pack> --tree-json <data.json> [--version 1_0]
                        [--game-version 1.0.0] [--source LABEL] --out <out.pack>
                              patch/append a GGG poe2-skilltree-export data.json onto a base pack
  pob2-pack verify <pack>     full verification (re-hash every section, decode everything)
  pob2-pack info <pack>       header + pack hash (cold open only)
  pob2-pack dump-items|dump-skills|dump-modcache <pack> [--out FILE]
                              bases, uniques, affixes and runes, or gems and skills, or PoB2's
                              ModCache, as JSON (raw deflate when FILE ends in .deflate)
  pob2-pack --selftest | --help | --version

build runs tools/pack-exporter/export.lua (LuaJIT, offline) when --fork is given, then
validates, normalises and compiles. Output: one JSON summary line on stdout.

Single-file pack (schema 2): build and embed fold parser and config rules into the pack as
deflate-compressed sections. Without --parser-rules / --config-rules they are taken from beside
the output pack (parser-rules.json / config-rules.json) when both exist, else build falls back
to the compiled rule assets in crates/pob2-ggpk/schemas/ (skip with --no-rules); embed defaults
--out to the input pack (rewritten in place) and the rule files to the input pack's directory.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args) {
        Ok(()) => 0,
        Err((code, msg)) => {
            eprintln!("pob2-pack: {msg}");
            code
        }
    };
    std::process::exit(code);
}

type Res = Result<(), (i32, String)>;

fn usage_err(msg: &str) -> (i32, String) {
    (2, format!("{msg}\n\n{USAGE}"))
}

fn run(args: &[String]) -> Res {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("--version") => {
            println!("{}", pob2_data::format::COMPILER_VERSION);
            Ok(())
        }
        Some("--selftest") => selftest(),
        Some("build") => build(&args[1..]),
        Some("embed") => embed(&args[1..]),
        Some("import-tree") => import_tree(&args[1..]),
        Some("verify") => open_cmd(&args[1..], true),
        Some("info") => open_cmd(&args[1..], false),
        Some("dump-items") => dump(&args[1..], |p| Ok(pob2_pack::items_json(p))),
        Some("dump-modcache") => dump(&args[1..], pob2_pack::modcache_json),
        Some("dump-skills") => dump(&args[1..], pob2_pack::skills_json),
        Some(other) => Err(usage_err(&format!("unknown command {other}"))),
    }
}

fn workspace_root() -> PathBuf {
    // crates/pob2-pack → workspace root (for default exporter path).
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build(args: &[String]) -> Res {
    let mut fork = None;
    let mut ir = None;
    let mut ir_out = None;
    let mut luajit = "luajit".to_owned();
    let mut exporter = workspace_root().join("tools/pack-exporter/export.lua");
    let mut out = PathBuf::from("packs/poe2-1_0.pack");
    let mut coverage = PathBuf::from("packs/coverage.json");
    let mut rules = RulesArgs::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| usage_err(&format!("{a} needs a value")));
        match a.as_str() {
            "--fork" => fork = Some(PathBuf::from(val()?)),
            "--ir" => ir = Some(PathBuf::from(val()?)),
            "--ir-out" => ir_out = Some(PathBuf::from(val()?)),
            "--luajit" => luajit = val()?,
            "--exporter" => exporter = PathBuf::from(val()?),
            "--out" => out = PathBuf::from(val()?),
            "--coverage" => coverage = PathBuf::from(val()?),
            "--parser-rules" => rules.parser = Some(PathBuf::from(val()?)),
            "--config-rules" => rules.config = Some(PathBuf::from(val()?)),
            "--no-rules" => rules.skip = true,
            other => return Err(usage_err(&format!("unknown option {other}"))),
        }
    }
    let t0 = Instant::now();
    let ir_dir = match (fork, ir) {
        (Some(_), Some(_)) => return Err(usage_err("give --fork or --ir, not both")),
        (None, None) => return Err(usage_err("build needs --fork or --ir")),
        (None, Some(dir)) => dir,
        (Some(fork), None) => {
            let dir = ir_out.unwrap_or_else(|| out.with_extension("ir"));
            std::fs::create_dir_all(&dir).map_err(|e| (1, format!("{}: {e}", dir.display())))?;
            pob2_pack::run_exporter(&luajit, &exporter, &fork, &dir).map_err(|e| (1, e))?;
            dir
        }
    };
    let export_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let mut built = pob2_pack::build_from_ir_dir(&ir_dir).map_err(|e| (1, e))?;
    let rule_files = rules.resolve(out.parent())?;
    if let Some((parser, config)) = &rule_files {
        let (p, c) = (read_file(parser)?, read_file(config)?);
        built = pob2_pack::embed_rules(built, &p, &c).map_err(|e| (1, e))?;
    }
    let compile_ms = t1.elapsed().as_secs_f64() * 1000.0;
    for p in [&out, &coverage] {
        if let Some(parent) = p.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| (1, format!("{}: {e}", parent.display())))?;
        }
    }
    std::fs::write(&out, &built.bytes).map_err(|e| (1, format!("{}: {e}", out.display())))?;
    let mut cov = serde_json::to_string_pretty(&built.coverage).map_err(|e| (1, e.to_string()))?;
    cov.push('\n');
    std::fs::write(&coverage, cov).map_err(|e| (1, format!("{}: {e}", coverage.display())))?;
    let (e, w, i) = severity_counts(&built.diagnostics);
    let summary = serde_json::json!({
        "pack": out.display().to_string(),
        "coverage": coverage.display().to_string(),
        "ir": ir_dir.display().to_string(),
        "pack_hash": built.pack_hash,
        "pack_bytes": built.bytes.len(),
        "schema": if rule_files.is_some() { 2 } else { 1 },
        "rules": rule_files.as_ref().map(|(p, c)| serde_json::json!({"parser": p.display().to_string(), "config": c.display().to_string()})),
        "diagnostics": {"error": e, "warning": w, "info": i},
        "export_ms": (export_ms * 10.0).round() / 10.0,
        "compile_ms": (compile_ms * 10.0).round() / 10.0,
    });
    println!("{summary}");
    if e > 0 {
        return Err((1, format!("{e} error diagnostic(s); see {}", coverage.display())));
    }
    Ok(())
}

/// `--parser-rules` / `--config-rules` / `--no-rules`.
#[derive(Default)]
struct RulesArgs {
    parser: Option<PathBuf>,
    config: Option<PathBuf>,
    skip: bool,
}

impl RulesArgs {
    /// The rule files to embed: both explicit, or both found in `dir`; `None` = schema 1 pack.
    fn resolve(&self, dir: Option<&Path>) -> Result<Option<(PathBuf, PathBuf)>, (i32, String)> {
        if self.skip {
            if self.parser.is_some() || self.config.is_some() {
                return Err(usage_err("--no-rules conflicts with --parser-rules / --config-rules"));
            }
            return Ok(None);
        }
        let dir = dir.filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        match (&self.parser, &self.config) {
            (Some(p), Some(c)) => Ok(Some((p.clone(), c.clone()))),
            (Some(_), None) | (None, Some(_)) => {
                let (p, c) = (self.parser.clone().unwrap_or_else(|| dir.join(PARSER_RULES)), self.config.clone().unwrap_or_else(|| dir.join(CONFIG_RULES)));
                if p.is_file() && c.is_file() {
                    Ok(Some((p, c)))
                } else {
                    Err(usage_err("give both --parser-rules and --config-rules (the other was not found beside the pack)"))
                }
            }
            (None, None) => {
                let (p, c) = (dir.join(PARSER_RULES), dir.join(CONFIG_RULES));
                if p.is_file() && c.is_file() {
                    Ok(Some((p, c)))
                } else {
                    let schemas = workspace_root().join("crates/pob2-ggpk/schemas");
                    let (dp, dc) = (
                        schemas.join("parser-rules-1.0.1.p2pr.deflate"),
                        schemas.join("config-rules-1.0.1.p2cr.deflate"),
                    );
                    Ok((dp.is_file() && dc.is_file()).then_some((dp, dc)))
                }
            }
        }
    }
}

const PARSER_RULES: &str = "parser-rules.json";
const CONFIG_RULES: &str = "config-rules.json";

fn read_file(p: &Path) -> Result<Vec<u8>, (i32, String)> {
    std::fs::read(p).map_err(|e| (1, format!("{}: {e}", p.display())))
}

/// `embed <pack>`: fold the rule files into an existing pack (required sections untouched).
fn embed(args: &[String]) -> Res {
    let mut input = None;
    let mut out = None;
    let mut rules = RulesArgs::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| usage_err(&format!("{a} needs a value")));
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(val()?)),
            "--parser-rules" => rules.parser = Some(PathBuf::from(val()?)),
            "--config-rules" => rules.config = Some(PathBuf::from(val()?)),
            s if s.starts_with("--") => return Err(usage_err(&format!("unknown option {s}"))),
            s if input.is_none() => input = Some(PathBuf::from(s)),
            s => return Err(usage_err(&format!("unexpected argument {s}"))),
        }
    }
    let input = input.ok_or_else(|| usage_err("embed needs a pack path"))?;
    let out = out.unwrap_or_else(|| input.clone());
    let t0 = Instant::now();
    let Some((parser, config)) = rules.resolve(input.parent())? else {
        return Err((1, format!("{PARSER_RULES} and {CONFIG_RULES} not found beside {}; pass --parser-rules / --config-rules", input.display())));
    };
    let bytes = read_file(&input)?;
    let (p, c) = (read_file(&parser)?, read_file(&config)?);
    let (p_bin, c_bin) = pob2_pack::compile_rules(&p, &c).map_err(|e| (1, e))?;
    let (packed, hash) = pob2_data::format::with_optional_sections(&bytes, &[("parser_rules", &p_bin), ("config_rules", &c_bin)]).map_err(|e| (1, e.to_string()))?;
    // Never write something that does not open, verify, and decode its binary rules.
    let pack = Pack::from_bytes(packed.clone()).map_err(|e| (1, e.to_string()))?;
    pack.verify().map_err(|e| (1, e.to_string()))?;
    if let Some(pb) = pack.embedded_parser_rules().map_err(|e| (1, e.to_string()))? {
        pob2_mods::rules::RuleSet::from_postcard(pb).map_err(|e| (1, e.to_string()))?;
    }
    if let Some(cb) = pack.embedded_config_rules().map_err(|e| (1, e.to_string()))? {
        pob2_calc::config::ConfigRules::from_postcard(cb).map_err(|e| (1, e))?;
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| (1, format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(&out, &packed).map_err(|e| (1, format!("{}: {e}", out.display())))?;
    let summary = serde_json::json!({
        "pack": out.display().to_string(),
        "pack_hash": pob2_data::format::hex(&hash),
        "pack_bytes": packed.len(),
        "input_bytes": bytes.len(),
        "rules": {
            "format": "postcard+deflate",
            "parser": parser.display().to_string(),
            "parser_json_bytes": p.len(),
            "parser_postcard_bytes": p_bin.len(),
            "config": config.display().to_string(),
            "config_json_bytes": c.len(),
            "config_postcard_bytes": c_bin.len(),
        },
        "schema": pack.schema(),
        "embed_ms": (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0,
    });
    println!("{summary}");
    Ok(())
}

/// `dump-items|dump-skills|dump-modcache <pack>`: one section with every symbol resolved.
fn dump(args: &[String], section: fn(&Pack) -> Result<serde_json::Value, String>) -> Res {
    let (mut input, mut out) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(it.next().ok_or_else(|| usage_err("--out needs a value"))?)),
            s if s.starts_with("--") => return Err(usage_err(&format!("unknown option {s}"))),
            s if input.is_none() => input = Some(PathBuf::from(s)),
            s => return Err(usage_err(&format!("unexpected argument {s}"))),
        }
    }
    let input = input.ok_or_else(|| usage_err("a dump needs a pack path"))?;
    let pack = Pack::open(&input).map_err(|e| (1, e.to_string()))?;
    let text = serde_json::to_string_pretty(&section(&pack).map_err(|e| (1, e))?).map_err(|e| (1, e.to_string()))?;
    match out {
        Some(p) if p.extension().is_some_and(|e| e == "deflate") => {
            let bytes = pob2_data::format::deflate(text.as_bytes()).map_err(|e| (1, e.to_string()))?;
            std::fs::write(&p, bytes).map_err(|e| (1, format!("{}: {e}", p.display())))
        }
        Some(p) => std::fs::write(&p, text + "\n").map_err(|e| (1, format!("{}: {e}", p.display()))),
        None => {
            println!("{text}");
            Ok(())
        }
    }
}

fn import_tree(args: &[String]) -> Res {
    let mut base = None;
    let mut tree_json = None;
    let mut version = "1_0".to_owned();
    let mut game_version = "1.0.0".to_owned();
    let mut source = "https://github.com/grindinggear/poe2-skilltree-export".to_owned();
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| usage_err(&format!("{a} needs a value")));
        match a.as_str() {
            "--base" => base = Some(PathBuf::from(val()?)),
            "--tree-json" => tree_json = Some(PathBuf::from(val()?)),
            "--version" => version = val()?,
            "--game-version" => game_version = val()?,
            "--source" => source = val()?,
            "--out" => out = Some(PathBuf::from(val()?)),
            other => return Err(usage_err(&format!("unknown option {other}"))),
        }
    }
    let base = base.ok_or_else(|| usage_err("import-tree needs --base"))?;
    let tree_json = tree_json.ok_or_else(|| usage_err("import-tree needs --tree-json"))?;
    let out = out.ok_or_else(|| usage_err("import-tree needs --out"))?;
    let t0 = Instant::now();
    let base_pack = Pack::open(&base).map_err(|e| (1, e.to_string()))?;
    let json_bytes = read_file(&tree_json)?;
    let (built, s) = pob2_pack::ggg_tree::import_ggg_tree_into_pack(
        &base_pack,
        &json_bytes,
        &version,
        &game_version,
        &source,
    )
    .map_err(|e| (1, e))?;
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| (1, format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(&out, &built.bytes).map_err(|e| (1, format!("{}: {e}", out.display())))?;
    let compile_ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    let summary = serde_json::json!({
        "pack": out.display().to_string(),
        "pack_hash": built.pack_hash,
        "pack_bytes": built.bytes.len(),
        "tree_version": s.version,
        "game_version": game_version,
        "nodes": s.nodes,
        "groups": s.groups,
        "edges": s.edges,
        "edges_line": s.edges_line,
        "edges_arc": s.edges_arc,
        "edges_hidden": s.edges_hidden,
        "classes": s.classes,
        "ascendancies": s.ascendancies,
        "notables": s.notables,
        "keystones": s.keystones,
        "jewel_sockets": s.jewel_sockets,
        "jewel_slots": s.jewel_slots,
        "switchable_nodes": s.switchable_nodes,
        "filtered_nodes": s.filtered_nodes,
        "compile_ms": compile_ms,
    });
    println!("{summary}");
    Ok(())
}

fn open_cmd(args: &[String], full: bool) -> Res {
    let [path] = args else { return Err(usage_err("expected exactly one pack path")) };
    let t0 = Instant::now();
    let pack = Pack::open(path).map_err(|e| (1, e.to_string()))?;
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut verify_ms = None;
    if full {
        let t1 = Instant::now();
        pack.verify().map_err(|e| (1, e.to_string()))?;
        verify_ms = Some(t1.elapsed().as_secs_f64() * 1000.0);
    }
    let h = pack.header();
    let out = serde_json::json!({
        "pack_hash": pack.pack_hash(),
        "pack_bytes": pack.byte_len(),
        "game_version": h.game_version,
        "fork_commit": h.fork_commit,
        "exporter_version": h.exporter_version,
        "compiler_version": h.compiler_version,
        "tree_versions": h.tree_versions,
        "schema": pack.schema(),
        "embedded_rules": pack.has_embedded_rules(),
        "sections": h.sections.iter().map(|s| serde_json::json!({"name": s.name, "bytes": s.len})).collect::<Vec<_>>(),
        "verified": full,
        "open_ms": open_ms,
        "verify_ms": verify_ms,
    });
    println!("{out}");
    Ok(())
}

fn selftest() -> Res {
    let mut failed = 0;
    let mut check = |name: &str, ok: bool| {
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            failed += 1;
        }
    };
    check("strip markup", pob2_data::strip_markup("+100 to [Spirit|Spirit]") == "+100 to Spirit");
    check("hex", pob2_data::format::hex(&[0, 255]) == "00ff");
    check("sha256 abc", pob2_data::format::hex(&pob2_data::format::sha256(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let dir = std::env::temp_dir().join(format!("pob2-pack-selftest-{}", std::process::id()));
    let ok = pob2_pack_selftest_ir(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    check("synthetic IR compiles, is deterministic and loads", ok);
    let dir = std::env::temp_dir().join(format!("pob2-pack-selftest-rules-{}", std::process::id()));
    let ok = selftest_embed(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    check("rules embed into a schema 2 single-file pack and inflate back", ok);
    if failed == 0 {
        println!("selftest: all passed");
        Ok(())
    } else {
        Err((1, format!("selftest: {failed} failed")))
    }
}

fn selftest_embed(dir: &Path) -> bool {
    if pob2_pack::testkit::write_synthetic_ir(dir).is_err() {
        return false;
    }
    let parser_json = br#"{"schema":"pob2-mods-rules/1","lists":{"formList":[{"p":"^(%d+)%% increased","v":"INC"}]}}"#;
    let config_json = br#"{"rules":{"testOpt":{"mods":[{"name":"Life","type":"BASE","value":{"kind":"num","num":10}}]}}}"#;
    let Ok(a) = pob2_pack::build_from_ir_dir(dir) else { return false };
    let Ok(b) = pob2_pack::embed_rules(a, parser_json, config_json) else { return false };
    let Ok((p_bin, c_bin)) = pob2_pack::compile_rules(parser_json, config_json) else { return false };
    let (Ok(p_def), Ok(c_def)) = (pob2_data::format::deflate(&p_bin), pob2_data::format::deflate(&c_bin)) else { return false };
    let Ok((p_bin2, c_bin2)) = pob2_pack::compile_rules(&p_def, &c_def) else { return false };
    if p_bin != p_bin2 || c_bin != c_bin2 {
        return false;
    }
    let Ok(pack) = Pack::from_bytes(b.bytes) else { return false };
    let Ok(Some(pb)) = pack.embedded_parser_rules() else { return false };
    let Ok(Some(cb)) = pack.embedded_config_rules() else { return false };
    pack.schema() == 2
        && pb.starts_with(pob2_mods::rules::POSTCARD_MAGIC)
        && cb.starts_with(pob2_calc::config::CONFIG_RULES_POSTCARD_MAGIC)
        && pob2_mods::rules::RuleSet::from_postcard(pb).is_ok()
        && pob2_calc::config::ConfigRules::from_postcard(cb).is_ok()
        && pack.verify().is_ok()
}

fn pob2_pack_selftest_ir(dir: &Path) -> bool {
    if pob2_pack::testkit::write_synthetic_ir(dir).is_err() {
        return false;
    }
    let (Ok(a), Ok(b)) = (pob2_pack::build_from_ir_dir(dir), pob2_pack::build_from_ir_dir(dir)) else { return false };
    let Ok(pack) = Pack::from_bytes(a.bytes.clone()) else { return false };
    a.bytes == b.bytes && pack.pack_hash() == a.pack_hash && pack.gem("Metadata/Items/Gems/SkillGemTest").is_some() && pack.verify().is_ok()
}
