//! CLI usage string, `DiagLevel`, `Args`, and argument parser (`parse_args`).

use std::path::PathBuf;

use pob2_data::{Diagnostic, Severity};
use pob2_sdk::{OPTIMIZE_KINDS, UPGRADE_KINDS};

pub const USAGE: &str = "\
pob2 — Path of Building 2 engine CLI (Phase 6)

usage:
  pob2 info BUILD | inspect BUILD | groups BUILD     one-shot queries (BUILD: file path or - for stdin)
  pob2 summary BUILD [--main G] [--config k=v]... [--preset mapping|boss|pinnacle|uber] [--weapon-set 1|2]
                     [--fulldps 4,8|all|none] [--fields a,b]
                                                     main skill offence / ailments, pools, attributes, defences
                                                     and resistances (CAP-11 §6.4); G = index or gem/label substring
  pob2 batch [BUILD] --specs FILE [--mains 7,6] [--fields a,b] [--preset P] [--config k=v]...
                                                     load the Data Pack ONCE and evaluate a JSON array of build
                                                     variants (FILE or - for stdin), returning merged player +
                                                     multi-skill minion/offence summaries per variant
  pob2 realism BUILD [--scenario single-boss|boss-adds|pack-clear] [--slam-interval S] [--slam-raw N]
                     [--pack-size N] [--main G] [--preset P] [--config k=v]... [--weapon-set 1|2]
                                                     Phase 10 PoE2 Realism Layer (CAP-08 §6.11): 4-Profile Survival
                                                     Matrix, Resource Economy / Remnants, HitGeometry & Ailments
  pob2 breakdown BUILD STAT [--tree] [--actor player|minion] [--main G] [--preset P] [--config k=v]...
                                                     CAP-08 breakdown of one output (--tree: the full formula tree)
  pob2 export BUILD [--format xml|code|build]        re-export the build as PoB2 XML (default), a share code or
                                                     a GGG in-game Build Planner .build JSON (field `build`)
  pob2 import-ggg CHAR_JSON [--into BUILD.xml] [--out FILE]
                                                     import GGG character JSON (file or - for stdin), optionally
                                                     merging Config/minion counts/FullDPS from --into BUILD.xml
                                                     via pob2_model::merge_character_sync, and export PoB2 XML
  pob2 whatif BUILD [--add IDS] [--remove IDS] [--anoint NODE] [--replace-item SLOT=FILE]...
                    [--config k=v]... [--stat S]... [--fulldps 4,8|all|saved|none] [--no-fulldps]
                    [--fast] [--scorecard] [--main G] [--preset P] [--weapon-set 1|2]
                                                     CAP-09 what-if: before / after / delta / pct of the stats
                                                     (IDS: comma-separated node ids or names; --replace-item
                                                     accepts PoB or PoE2 Ctrl+C clipboard item text;
                                                     --scorecard adds the 5-Dimension Scorecard; red flags
                                                     are always reported)
  pob2 search [BUILD] QUERY [--in nodes|gems|uniques|bases|runes|spectres|all] [--limit N]
                                                     search the pack (with BUILD: node hits carry alloc / dist)
  pob2 gem-table GEM [--levels 1-40] [--quality Q]   pure-Rust 1-40 gem level scaling table over SkillCatalog
  pob2 rank-gems [--level 20] [--metric attack_mult|spell_dmg|mana|spirit] [--limit N]
                                                     cross-gem ranking at a target gem level
  pob2 nodepower BUILD [--stat S] [--max-depth N] [--per-point] [--allocated] [--limit N] [--threads N]
                       [--shard I/N] [--ids A,B] [--type T,..] [--keyword K] [--fulldps 4,8|all|saved|none]
                       [--main G] [--preset P] [--config k=v]...
                                                     CAP-09 Node Power: one row per candidate node, ranked
                                                     (default stat: the offence/defence pair)
  pob2 power-report BUILD [--stat S] [--max-depth N] [--limit N] [--threads N] [--ids A,B]
                          [--fulldps ...] [--main G] [--preset P]
                                                     CAP-09 Power Report: Node Power plus pathValue, path and
                                                     cumulative path_steps per target
  pob2 upgrade BUILD --kind anoint|support|item|rune|config [--stat S] [--group G] [--slot S]
               [--item FILE]... [--rune NAME]... [--index N] [--ids A,B] [--sample N]
               [--var V] [--values a,b] [--limit N] [--threads N] [--scorecard]
                                                     CAP-09 upgrade sweep ranked by the delta of --stat
                                                     (default AllDPS); also `pob2 upgrade KIND BUILD`
  pob2 weights BUILD --slot S [--unique NAME] [--mode balanced|damage|survival] [--league L]
               [--max-price N] [--currency divine|chaos|exalted|relative] [--no-flux] [--min-es N]
               [--min-minion N] [--min-weight N] [--min-sockets N] [--main G] [--preset P] [--config k=v]...
                                                     character-specific marginal stat weights (sum_to_beat,
                                                     linearity_check, martial other_bases, --unique roll spreads)
                                                     + Flux-aware PoE2 1.0 Trade2 Weighted Sum link for slot S
  pob2 rank-listings BUILD [--file FILE|-] [--slot SLOT] [--stat STAT] [--no-keep-runes] [--limit N]
                     [--threads N] [--main G] [--preset P] [--config k=v]... [--weapon-set 1|2]
                                                     zero-API clipboard Trade2 results-page & stacked item
                                                     ranker: ranked deltas, per-currency Pareto price_steps,
                                                     and single-RedFlag better_but_break listings
  pob2 audit-gear BUILD [--stat STAT] [--include-jewels] [--threads N] [--main G] [--preset P]
                  [--config k=v]... [--weapon-set 1|2]
                                                     single-snapshot weakest-slot gear audit: strip-slot
                                                     impact, leave-one-mod-out dead-mod detection, and grade
  pob2 sockets BUILD [--radius small|medium|large|very-large] [--max-hops N] [--limit N]
                                                     rank passive tree Jewel Sockets by Notable & Small
                                                     Passive density inside radius + hops from current tree
  pob2 encyclopedia [QUERY...] [--topic ID] [--check-trap TEXT] [--status live|redesigned|1.0|poe1-only]
                    [--category C] [--limit N] [--json]
                                                     offline PoE2 1.0 mechanics encyclopedia (no pack needed):
                                                     ranked search, one topic, or a PoE1-trap check of a term or
                                                     statement (exit 3 when a trap is found); text output unless
                                                     --json (the `encyclopedia` RPC result)
  pob2 combo BUILD [--apl FILE] [--window 30] [--main G] [--preset P] [--fulldps 4,8|all|saved]
                                                     CAP-08 §6.10 Auto-Combo graph + APL timeline:
                                                     SustainedRotationDPS, BurstWindowDPS, per-skill uptime
                                                     and direct vs enabled DPS (--apl: DSL text file)
  pob2 optimize BUILD --kind links|respec [--group N] [--points K] [--stat S] [--no-gate]
                      [--no-lineage] [--exclude GEMS] [--protect-qol]
                                                     CAP-09 §14 optimizers: best support links of group N
                                                     (Lineage / Spirit / Mana legal) or a subtree-aware K-point
                                                     respec (connected, multi-hop); default stat FullDPS
  pob2 config list [BUILD] [--section S] [--keyword K]
                                                     ConfigSchema options (with BUILD: relevant to that build)
  pob2 config get BUILD [--preset P] [--config k=v]...
                                                     current config values with input/default status and gate
  pob2 tree-layout [VERSION]                         passive tree geometry (default: the pack's latest tree)
  pob2 pack list | pack which                        discovered Data Packs / the pack that would be used
  pob2 schema [TYPE|METHOD]                          JSON Schema of the wire types
  pob2 serve [--stdio] [--mcp [--print-config]] [--socket PATH] [--http 127.0.0.1:PORT]
             [--allow-origin ORIGIN]... [--corpus DIR] [--report FILE] [--workers N]
                                                     persistent JSON-RPC or native MCP stdio server (stdio default)
  pob2 ui [BUILD...] [--redux] [--corpus DIR] [--report FILE] [--no-open] [--port N] [--workers N]
                                                     Reference & Testing UI on a loopback port (--redux: opt-in desktop UI)
  pob2 --skill [TOPIC]                               zero-pack PoE2 1.0.1 LLM grounding guide (overview|traps|calc|weights|mcp)
  pob2 --selftest | --version | --help

global flags:
  --pack PATH                 Data Pack file or directory (else $POB2_PACK, ./packs, exe dir, data dirs)
  --squire-gear FILE          attach squire-gear/1 JSON to the loaded build before evaluation
  --pretty                    indent JSON output
  --diagnostics LEVEL         none | errors | warnings (default: errors, warnings, estimates) | full
  --workers N                 sweep worker threads (default: available cores; ping.workers)
";

/// `--diagnostics` level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagLevel {
    None,
    Errors,
    Warnings,
    Full,
}

impl DiagLevel {
    pub(super) fn keeps(self, d: &Diagnostic) -> bool {
        match self {
            DiagLevel::None => false,
            DiagLevel::Errors => d.severity == Severity::Error,
            // An estimate needs no action, so it is `info`, but nobody may mistake it for a fact.
            DiagLevel::Warnings => d.severity != Severity::Info || d.code.ends_with("_estimate"),
            DiagLevel::Full => true,
        }
    }
}

/// Parsed command line.
#[derive(Debug, Clone)]
pub struct Args {
    pub pos: Vec<String>,
    pub pack: Option<PathBuf>,
    /// `--squire-gear FILE`: attach `squire-gear/1` JSON to the loaded build before evaluating.
    pub squire_gear: Option<PathBuf>,
    pub pretty: bool,
    pub diagnostics: DiagLevel,
    pub stdio: bool,
    pub mcp: bool,
    pub print_config: bool,
    pub socket: Option<PathBuf>,
    pub http: Option<String>,
    pub allow_origin: Vec<String>,
    pub corpus: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub no_open: bool,
    /// `ui --redux`: launch the opt-in PoB Redux desktop UI (`apps/pob-redux/`).
    pub redux: bool,
    pub port: Option<u16>,
    /// `--config k=v` (repeatable), in order.
    pub config: Vec<(String, String)>,
    pub preset: Option<String>,
    pub weapon_set: Option<u8>,
    pub fields: Option<Vec<String>>,
    /// `--main G`: 1-based socket group index or gem / label substring.
    pub main: Option<String>,
    /// `batch --mains 7,6`: comma-separated socket group indices / names evaluated per variant.
    pub mains: Vec<String>,
    /// `batch --specs FILE` (`-` for stdin): JSON array of variant objects.
    pub specs: Option<String>,
    /// `--fulldps 4,8|all|none`: Full DPS groups of `summary`.
    pub fulldps: Option<String>,
    /// `breakdown --tree`.
    pub tree: bool,
    /// `breakdown --actor player|minion`.
    pub actor: Option<String>,
    /// `export --format xml|code`.
    pub format: Option<String>,
    /// `config list` filters.
    pub section: Option<String>,
    pub keyword: Option<String>,
    /// `whatif --add IDS` (repeatable, comma-separated).
    pub add: Vec<String>,
    /// `whatif --remove IDS` (repeatable, comma-separated).
    pub remove: Vec<String>,
    /// `whatif --anoint NODE`.
    pub anoint: Option<String>,
    /// `whatif --replace-item SLOT=FILE` (repeatable; accepts PoB or PoE2 Ctrl+C clipboard text).
    pub replace_items: Vec<(String, String)>,
    /// `whatif --stat S` (repeatable, comma-separated).
    pub stats: Vec<String>,
    /// `whatif --fast`.
    pub fast: bool,
    /// `whatif --no-fulldps`.
    pub no_fulldps: bool,
    /// `whatif --scorecard`.
    pub scorecard: bool,
    /// `search --in DOMAIN`.
    pub domain: Option<String>,
    /// `search` / sweep `--limit N`.
    pub limit: Option<u32>,
    /// `--workers N`: engine sweep thread pool (`serve`, `ui`, one-shot sweeps).
    pub workers: Option<u32>,
    /// Sweep `--threads N` (per request).
    pub threads: Option<u32>,
    /// `nodepower --max-depth N`.
    pub max_depth: Option<u32>,
    /// `nodepower --per-point`.
    pub per_point: bool,
    /// `nodepower --allocated`.
    pub allocated: bool,
    /// `nodepower --shard I/N`.
    pub shard: Option<[u32; 2]>,
    /// `--ids A,B` (node ids or names).
    pub ids: Vec<String>,
    /// `nodepower --type T` (repeatable, comma-separated).
    pub node_types: Vec<String>,
    /// `upgrade --kind K`.
    pub kind: Option<String>,
    /// `upgrade --group G`.
    pub group: Option<u32>,
    /// `upgrade --slot S`.
    pub slot: Option<String>,
    /// `upgrade --item FILE` (repeatable).
    pub items: Vec<PathBuf>,
    /// `upgrade --rune NAME` (repeatable).
    pub runes: Vec<String>,
    /// `upgrade --index N` (1-based rune socket).
    pub index: Option<u32>,
    /// `upgrade --sample N` (anoint pool sample).
    pub sample: Option<u32>,
    /// `upgrade --var V` (config sweep).
    pub var: Option<String>,
    /// `upgrade --values a,b` (config sweep values).
    pub values: Vec<String>,
    /// `encyclopedia --topic ID`.
    pub topic: Option<String>,
    /// `encyclopedia --check-trap TEXT`.
    pub check_trap: Option<String>,
    /// `encyclopedia --status S`.
    pub status: Option<String>,
    /// `encyclopedia --category C`.
    pub category: Option<String>,
    /// `encyclopedia --json`: the RPC result instead of text.
    pub json: bool,
    /// `realism --scenario single-boss|boss-adds|pack-clear`.
    pub scenario: Option<String>,
    /// `realism --pack-size N`.
    pub pack_size: Option<u32>,
    /// `realism --slam-interval S`.
    pub slam_interval: Option<f64>,
    /// `realism --slam-raw N`.
    pub slam_raw: Option<f64>,
    /// `combo --apl FILE` (APL DSL text).
    pub apl: Option<PathBuf>,
    /// `combo --window S` (fight window, seconds).
    pub window: Option<f64>,
    /// `optimize --points K` (respec).
    pub points: Option<u32>,
    /// `optimize --no-gate` (allow results that raise a Red Flag).
    pub no_gate: bool,
    /// `optimize --no-lineage` (exclude Lineage supports not already socketed).
    pub no_lineage: bool,
    /// `optimize --exclude A,B` (support gem names to exclude from link search).
    pub exclude: Vec<String>,
    /// `optimize --protect-qol` (respec: protect AoE/duration/MS/reservation/clear QoL notables).
    pub protect_qol: bool,
    /// `weights --mode balanced|damage|survival`.
    pub mode: Option<String>,
    /// `weights --unique NAME`: build-specific Unique roll-spread weights + Trade2 URL.
    pub unique: Option<String>,
    /// `gem-table --levels 1-40`.
    pub levels: Option<String>,
    /// `gem-table --quality Q`.
    pub quality: Option<f64>,
    /// `rank-gems --level N`.
    pub level: Option<u32>,
    /// `rank-gems --metric attack_mult|spell_dmg|mana|spirit`.
    pub metric: Option<String>,
    /// `weights --league L`.
    pub league: Option<String>,
    /// `weights --max-price N`.
    pub max_price: Option<f64>,
    /// `weights --currency C`.
    pub currency: Option<String>,
    /// `weights --no-flux`.
    pub no_flux: bool,
    /// `weights --min-es N`.
    pub min_es: Option<u32>,
    /// `weights --min-minion N`.
    pub min_minion: Option<u32>,
    /// `weights --min-weight N`.
    pub min_weight: Option<f64>,
    /// `weights --min-sockets N`.
    pub min_sockets: Option<u32>,
    /// `import-ggg --into BUILD.xml`: existing build whose Config/minion counts are preserved.
    pub into: Option<PathBuf>,
    /// `import-ggg --out FILE`: write exported PoB2 XML directly to FILE.
    pub out: Option<PathBuf>,
    /// `sockets --radius small|medium|large|very-large`.
    pub radius: Option<String>,
    /// `sockets --max-hops N`.
    pub max_hops: Option<u32>,
    /// `rank-listings --file FILE|-`: Trade2 page / stacked clipboard item text file (`-` = stdin).
    pub file: Option<String>,
    /// `rank-listings --no-keep-runes`: do not carry over equipped runes/anoint onto candidates.
    pub no_keep_runes: bool,
    /// `audit-gear --include-jewels`: also audit socketed passive-tree jewels.
    pub include_jewels: bool,
    pub help: bool,
    pub version: bool,
    pub selftest: bool,
    /// `--skill [TOPIC]`: print portable PoE2 1.0.1 LLM grounding markdown (zero pack load).
    pub skill: bool,
    pub skill_topic: Option<String>,
}

/// Parse arguments (without argv\[0\]).
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        pos: Vec::new(),
        pack: None,
        squire_gear: None,
        pretty: false,
        diagnostics: DiagLevel::Warnings,
        stdio: false,
        mcp: false,
        print_config: false,
        socket: None,
        http: None,
        allow_origin: Vec::new(),
        corpus: None,
        report: None,
        no_open: false,
        redux: false,
        port: None,
        config: Vec::new(),
        preset: None,
        weapon_set: None,
        fields: None,
        main: None,
        mains: Vec::new(),
        specs: None,
        fulldps: None,
        tree: false,
        actor: None,
        format: None,
        section: None,
        keyword: None,
        add: Vec::new(),
        remove: Vec::new(),
        anoint: None,
        replace_items: Vec::new(),
        stats: Vec::new(),
        fast: false,
        no_fulldps: false,
        scorecard: false,
        domain: None,
        limit: None,
        workers: None,
        threads: None,
        max_depth: None,
        per_point: false,
        allocated: false,
        shard: None,
        ids: Vec::new(),
        node_types: Vec::new(),
        kind: None,
        group: None,
        slot: None,
        items: Vec::new(),
        runes: Vec::new(),
        index: None,
        sample: None,
        var: None,
        values: Vec::new(),
        topic: None,
        check_trap: None,
        status: None,
        category: None,
        json: false,
        scenario: None,
        pack_size: None,
        slam_interval: None,
        slam_raw: None,
        apl: None,
        window: None,
        points: None,
        no_gate: false,
        no_lineage: false,
        exclude: Vec::new(),
        protect_qol: false,
        mode: None,
        unique: None,
        levels: None,
        quality: None,
        level: None,
        metric: None,
        league: None,
        max_price: None,
        currency: None,
        no_flux: false,
        min_es: None,
        min_minion: None,
        min_weight: None,
        min_sockets: None,
        into: None,
        out: None,
        radius: None,
        max_hops: None,
        file: None,
        no_keep_runes: false,
        include_jewels: false,
        help: false,
        version: false,
        selftest: false,
        skill: false,
        skill_topic: None,
    };
    let mut it = argv.iter().cloned();
    while let Some(arg) = it.next() {
        if arg == "--" {
            a.pos.extend(it.by_ref());
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            a.pos.push(arg);
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline.clone().or_else(|| it.next()).ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--pack" => a.pack = Some(PathBuf::from(value("--pack")?)),
            "--rules" => return Err("--rules was removed: pob2 calculates Path of Exile 2 1.0 only".into()),
            "--squire-gear" => a.squire_gear = Some(PathBuf::from(value("--squire-gear")?)),
            "--pretty" => a.pretty = true,
            "--diagnostics" => {
                a.diagnostics = match value("--diagnostics")?.as_str() {
                    "none" => DiagLevel::None,
                    "errors" => DiagLevel::Errors,
                    "warnings" => DiagLevel::Warnings,
                    "full" => DiagLevel::Full,
                    other => return Err(format!("--diagnostics {other}: expected none, errors, warnings or full")),
                }
            }
            "--stdio" => a.stdio = true,
            "--mcp" => a.mcp = true,
            "--print-config" => a.print_config = true,
            "--socket" => a.socket = Some(PathBuf::from(value("--socket")?)),
            "--http" => a.http = Some(value("--http")?),
            "--allow-origin" => {
                let o = value("--allow-origin")?;
                if o == "*" || o.contains('*') {
                    return Err("--allow-origin takes an exact origin; wildcards are not allowed".into());
                }
                a.allow_origin.push(o.trim_end_matches('/').to_owned());
            }
            "--corpus" => a.corpus = Some(PathBuf::from(value("--corpus")?)),
            "--report" => a.report = Some(PathBuf::from(value("--report")?)),
            "--no-open" => a.no_open = true,
            "--redux" => a.redux = true,
            "--port" => a.port = Some(value("--port")?.parse().map_err(|_| "--port needs a number 0-65535".to_owned())?),
            "--config" => {
                let kv = value("--config")?;
                match kv.split_once('=') {
                    Some((k, v)) if !k.is_empty() => a.config.push((k.to_owned(), v.to_owned())),
                    _ => return Err(format!("--config {kv}: expected k=v")),
                }
            }
            "--preset" => a.preset = Some(value("--preset")?),
            "--weapon-set" => {
                a.weapon_set = match value("--weapon-set")?.as_str() {
                    "1" => Some(1),
                    "2" => Some(2),
                    other => return Err(format!("--weapon-set {other}: expected 1 or 2")),
                }
            }
            "--main" => a.main = Some(value("--main")?),
            "--fulldps" => a.fulldps = Some(value("--fulldps")?),
            "--tree" => a.tree = true,
            "--actor" => a.actor = Some(value("--actor")?),
            "--format" => {
                a.format = match value("--format")?.as_str() {
                    f @ ("xml" | "code" | "build") => Some(f.to_owned()),
                    other => return Err(format!("--format {other}: expected xml, code or build")),
                }
            }
            "--section" => a.section = Some(value("--section")?),
            "--keyword" => a.keyword = Some(value("--keyword")?),
            "--add" => a.add.extend(list(&value("--add")?)),
            "--remove" => a.remove.extend(list(&value("--remove")?)),
            "--anoint" => a.anoint = Some(value("--anoint")?),
            "--replace-item" => {
                let sv = value("--replace-item")?;
                match sv.split_once('=') {
                    Some((slot, src)) if !slot.trim().is_empty() && !src.trim().is_empty() => {
                        a.replace_items.push((slot.trim().to_owned(), src.to_owned()));
                    }
                    _ => return Err(format!("--replace-item {sv}: expected SLOT=FILE")),
                }
            }
            "--stat" => a.stats.extend(list(&value("--stat")?)),
            "--fast" => a.fast = true,
            "--no-fulldps" => a.no_fulldps = true,
            "--scorecard" => a.scorecard = true,
            "--in" => a.domain = Some(value("--in")?),
            "--limit" => a.limit = Some(value("--limit")?.parse().map_err(|_| "--limit needs a non-negative number".to_owned())?),
            "--workers" => a.workers = Some(positive(&value("--workers")?, "--workers")?),
            "--threads" => a.threads = Some(positive(&value("--threads")?, "--threads")?),
            "--max-depth" => a.max_depth = Some(value("--max-depth")?.parse().map_err(|_| "--max-depth needs a non-negative number".to_owned())?),
            "--per-point" => a.per_point = true,
            "--allocated" => a.allocated = true,
            "--shard" => {
                let v = value("--shard")?;
                let parsed = v.split_once('/').and_then(|(i, n)| Some([i.trim().parse::<u32>().ok()?, n.trim().parse::<u32>().ok()?]));
                match parsed {
                    Some([i, n]) if n > 0 && i < n => a.shard = Some([i, n]),
                    _ => return Err(format!("--shard {v}: expected I/N with 0 <= I < N")),
                }
            }
            "--ids" => a.ids.extend(list(&value("--ids")?)),
            "--type" => a.node_types.extend(list(&value("--type")?)),
            "--kind" => {
                let k = value("--kind")?;
                if !UPGRADE_KINDS.contains(&k.as_str()) && !OPTIMIZE_KINDS.contains(&k.as_str()) {
                    return Err(format!("--kind {k}: expected one of {}, {}", UPGRADE_KINDS.join(", "), OPTIMIZE_KINDS.join(", ")));
                }
                a.kind = Some(k);
            }
            "--group" => a.group = Some(positive(&value("--group")?, "--group")?),
            "--slot" => a.slot = Some(value("--slot")?),
            "--apl" => a.apl = Some(PathBuf::from(value("--apl")?)),
            "--window" => {
                let v = value("--window")?;
                a.window = Some(v.trim().parse::<f64>().ok().filter(|w| *w > 0.0).ok_or_else(|| format!("--window needs a positive number of seconds, got {v:?}"))?);
            }
            "--points" => a.points = Some(positive(&value("--points")?, "--points")?),
            "--no-gate" => a.no_gate = true,
            "--no-lineage" => a.no_lineage = true,
            "--exclude" => {
                for s in value("--exclude")?.split(',') {
                    let t = s.trim();
                    if !t.is_empty() {
                        a.exclude.push(t.to_owned());
                    }
                }
            }
            "--protect-qol" => a.protect_qol = true,
            "--mode" => a.mode = Some(value("--mode")?),
            "--unique" => a.unique = Some(value("--unique")?),
            "--levels" => a.levels = Some(value("--levels")?),
            "--quality" => {
                let s = value("--quality")?;
                let n: f64 = s.parse().map_err(|_| format!("--quality {s}: expected number 0-100"))?;
                if !n.is_finite() || !(0.0..=100.0).contains(&n) {
                    return Err(format!("--quality {s}: expected number 0-100"));
                }
                a.quality = Some(n);
            }
            "--level" => a.level = Some(positive(&value("--level")?, "--level")?),
            "--metric" => a.metric = Some(value("--metric")?),
            "--league" => a.league = Some(value("--league")?),
            "--max-price" => a.max_price = Some(parse_f64_flag(&value("--max-price")?, "--max-price", true)?),
            "--currency" => a.currency = Some(value("--currency")?),
            "--no-flux" => a.no_flux = true,
            "--min-es" => a.min_es = Some(value("--min-es")?.parse().map_err(|_| "--min-es needs a non-negative integer".to_owned())?),
            "--min-minion" => a.min_minion = Some(value("--min-minion")?.parse().map_err(|_| "--min-minion needs a non-negative integer".to_owned())?),
            "--min-sockets" => a.min_sockets = Some(value("--min-sockets")?.parse().map_err(|_| "--min-sockets needs a non-negative integer".to_owned())?),
            "--min-weight" => a.min_weight = Some(parse_f64_flag(&value("--min-weight")?, "--min-weight", false)?),
            "--item" => a.items.push(PathBuf::from(value("--item")?)),
            "--rune" => a.runes.push(value("--rune")?),
            "--index" => a.index = Some(positive(&value("--index")?, "--index")?),
            "--sample" => a.sample = Some(positive(&value("--sample")?, "--sample")?),
            "--var" => a.var = Some(value("--var")?),
            "--values" => a.values.extend(list(&value("--values")?)),
            "--topic" => a.topic = Some(value("--topic")?),
            "--check-trap" | "--check" => a.check_trap = Some(value("--check-trap")?),
            "--status" => a.status = Some(value("--status")?),
            "--category" => a.category = Some(value("--category")?),
            "--json" => a.json = true,
            "--scenario" => a.scenario = Some(value("--scenario")?),
            "--pack-size" => a.pack_size = Some(positive(&value("--pack-size")?, "--pack-size")?),
            "--slam-interval" => {
                let s = value("--slam-interval")?;
                let n: f64 = s.parse().map_err(|_| format!("--slam-interval {s}: expected positive number"))?;
                if !n.is_finite() || n <= 0.0 {
                    return Err(format!("--slam-interval {s}: expected positive number"));
                }
                a.slam_interval = Some(n);
            }
            "--slam-raw" => {
                let s = value("--slam-raw")?;
                let n: f64 = s.parse().map_err(|_| format!("--slam-raw {s}: expected positive number"))?;
                if !n.is_finite() || n <= 0.0 {
                    return Err(format!("--slam-raw {s}: expected positive number"));
                }
                a.slam_raw = Some(n);
            }
            "--fields" => a.fields = Some(value("--fields")?.split(',').map(str::trim).filter(|f| !f.is_empty()).map(str::to_owned).collect()),
            "--mains" => a.mains.extend(list(&value("--mains")?)),
            "--specs" => a.specs = Some(value("--specs")?),
            "--into" => a.into = Some(PathBuf::from(value("--into")?)),
            "--out" => a.out = Some(PathBuf::from(value("--out")?)),
            "--radius" => a.radius = Some(value("--radius")?),
            "--max-hops" => a.max_hops = Some(value("--max-hops")?.parse().map_err(|_| "--max-hops needs a non-negative integer".to_owned())?),
            "--file" => a.file = Some(value("--file")?),
            "--no-keep-runes" => a.no_keep_runes = true,
            "--include-jewels" => a.include_jewels = true,
            "--help" | "-h" => a.help = true,
            "--version" | "-V" => a.version = true,
            "--selftest" => a.selftest = true,
            "--skill" => {
                a.skill = true;
                if let Some(t) = inline {
                    a.skill_topic = Some(t);
                }
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(a)
}

/// A flag value that must be an integer >= 1.
fn positive(v: &str, name: &str) -> Result<u32, String> {
    match v.trim().parse::<u32>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("{name} needs an integer >= 1, got {v:?}")),
    }
}

/// The trimmed, non-empty items of a comma-separated flag value.
fn list(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned)
}

/// A finite (and optionally strictly positive) float flag value.
fn parse_f64_flag(s: &str, name: &str, must_be_pos: bool) -> Result<f64, String> {
    let kind = if must_be_pos { "positive" } else { "finite" };
    match s.parse::<f64>() {
        Ok(n) if n.is_finite() && (!must_be_pos || n > 0.0) => Ok(n),
        _ => Err(format!("{name} {s}: expected {kind} number")),
    }
}
