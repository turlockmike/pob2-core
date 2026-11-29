//! pob2-encyclopedia — offline PoE2 mechanics lookup CLI (folds into `pob2 encyclopedia`).

use std::process::ExitCode;

use pob2_encyclopedia::{catalog_schema, Encyclopedia, EncyclopediaEntry, Status};

const USAGE: &str = "pob2-encyclopedia — offline PoE2 mechanics encyclopedia

USAGE
  pob2-encyclopedia <query...>          ranked search (exact > prefix > keyword > text)
  pob2-encyclopedia --topic ID          show one entry (id, title or alias)
  pob2-encyclopedia --check TERM        PoE1-trap check (exit 3 if TERM is PoE1-only/redesigned)
  pob2-encyclopedia --traps             list every PoE1-only and redesigned entry
  pob2-encyclopedia --schema            print the catalog JSON Schema

OPTIONS
  --status S      filter search by Live|Redesigned|Coming1_0|PoE1Only|Unconfirmed
  --category C    filter search by category (case-insensitive)
  --limit N       max search results (default 20, 0 = all)
  --json          machine-readable JSON output (no query + --json = whole catalog)
  -h, --help      show this help

Exit status: 0 ok, 1 not found, 2 usage error, 3 trap detected (--check).";

/// Parsed command line.
#[derive(Debug, Default)]
struct Args {
    query: Vec<String>,
    topic: Option<String>,
    check: Option<String>,
    status: Option<Status>,
    category: Option<String>,
    limit: usize,
    traps: bool,
    schema: bool,
    json: bool,
}

/// Parse argv (without the program name).
// @spec CAP-11#5
fn parse(argv: &[String]) -> Result<Option<Args>, String> {
    let mut a = Args { limit: 20, ..Args::default() };
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--topic" => a.topic = Some(val("--topic")?),
            "--check" => a.check = Some(val("--check")?),
            "--status" => a.status = Some(val("--status")?.parse()?),
            "--category" => a.category = Some(val("--category")?),
            "--limit" => a.limit = val("--limit")?.parse().map_err(|_| "--limit needs a number".to_string())?,
            "--traps" => a.traps = true,
            "--schema" => a.schema = true,
            "--json" => a.json = true,
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            s => a.query.push(s.to_string()),
        }
    }
    Ok(Some(a))
}

/// Human-readable rendering of one entry.
// @spec CAP-11#5
fn render(e: &EncyclopediaEntry) -> String {
    let mut s = format!("{} [{}] — {} · {} · patch {}\n  {}\n", e.title, e.id, e.category, e.status, e.patch, e.summary);
    if let Some(f) = &e.poe2_formula {
        s.push_str(&format!("  PoE2 formula: {f}\n"));
    }
    if let Some(d) = &e.poe1_difference {
        s.push_str(&format!("  PoE1 difference: {d}\n"));
    }
    if !e.engine_stats.is_empty() {
        s.push_str(&format!("  engine stats: {}\n", e.engine_stats.join(", ")));
    }
    if !e.aliases.is_empty() {
        s.push_str(&format!("  aliases: {}\n", e.aliases.join(", ")));
    }
    s.push_str(&format!("  sources: {}\n", e.sources.join("; ")));
    s
}

/// Serialize to pretty JSON (infallible for our types).
// @spec CAP-11#5
fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).expect("serializable")
}

/// Execute the command; returns (stdout text, exit code).
// @spec CAP-11#5
fn run(a: &Args) -> (String, u8) {
    let enc = Encyclopedia::builtin();
    if a.schema {
        return (json(&catalog_schema()), 0);
    }
    if let Some(t) = &a.topic {
        return match enc.lookup(t).or_else(|| enc.resolve(t)) {
            Some(e) if a.json => (json(e), 0),
            Some(e) => (render(e), 0),
            None => (format!("no entry for `{t}`"), 1),
        };
    }
    if let Some(t) = &a.check {
        return match enc.check_poe1_trap(t) {
            Some(w) if a.json => (json(&w), 3),
            Some(w) => (w.message, 3),
            None if a.json => ("null".into(), 0),
            None => (format!("OK: `{t}` is not a known PoE1 trap in PoE2 {}", enc.patch()), 0),
        };
    }
    if a.traps {
        let traps = enc.traps();
        if a.json {
            return (json(&traps), 0);
        }
        let lines: Vec<String> = traps.iter().map(|e| format!("{:<11} {:<28} {}", e.status.as_str(), e.id, e.title)).collect();
        return (lines.join("\n"), 0);
    }
    let q = a.query.join(" ");
    if q.is_empty() && a.json && a.status.is_none() && a.category.is_none() {
        return (json(enc.catalog()), 0);
    }
    let hits = enc.search(&q, a.category.as_deref(), a.status, a.limit);
    if a.json {
        return (json(&hits), if hits.is_empty() { 1 } else { 0 });
    }
    if hits.is_empty() {
        return (format!("no matches for `{q}`"), 1);
    }
    if hits.len() == 1 || hits[0].match_kind == pob2_encyclopedia::MatchKind::Exact {
        let top = enc.lookup(hits[0].id).expect("hit id resolves");
        let rest: Vec<&str> = hits[1..].iter().map(|h| h.id).collect();
        let more = if rest.is_empty() { String::new() } else { format!("  see also: {}\n", rest.join(", ")) };
        return (format!("{}{more}", render(top)), 0);
    }
    let lines: Vec<String> =
        hits.iter().map(|h| format!("{:<8} {:<11} {:<28} {}", format!("{:?}", h.match_kind), h.status.as_str(), h.id, h.title)).collect();
    (lines.join("\n"), 0)
}

// @spec CAP-11#5
fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match parse(&argv) {
        Ok(None) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Some(a)) if a.query.is_empty() && a.topic.is_none() && a.check.is_none() && !a.traps && !a.schema && !a.json && a.status.is_none() && a.category.is_none() => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Ok(Some(a)) => {
            let (out, code) = run(&a);
            println!("{out}");
            ExitCode::from(code)
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#5
    fn args(s: &str) -> Args {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap().unwrap()
    }

    // @spec CAP-11#5
    #[test]
    fn cli_parses_and_runs_every_mode() {
        assert!(parse(&["--help".into()]).unwrap().is_none());
        assert!(parse(&["--bogus".into()]).is_err());
        assert!(parse(&["--status".into(), "nope".into()]).is_err());

        let (out, code) = run(&args("--topic deflection"));
        assert_eq!(code, 0);
        assert!(out.contains("Deflect [deflect]") && out.contains("0.12"));

        let (out, code) = run(&args("--check acrobatics"));
        assert_eq!(code, 3);
        assert!(out.starts_with("PoE1-ONLY"));
        assert_eq!(run(&args("--check deflect")).1, 0);

        let (out, _) = run(&args("--traps --json"));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v.as_array().unwrap().len() >= 13);

        let (out, code) = run(&args("--status poe1 --limit 0"));
        assert_eq!(code, 0);
        assert!(out.lines().count() >= 13);

        let (out, _) = run(&args("block"));
        assert!(out.starts_with("Unified Block [block]") && out.contains("see also"));

        let (out, _) = run(&args("--json"));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["patch"], "0.5.5");

        assert_eq!(run(&args("qqqqzz")).1, 1);
        assert!(run(&args("--schema")).0.contains("EncyclopediaEntry"));
    }
}
