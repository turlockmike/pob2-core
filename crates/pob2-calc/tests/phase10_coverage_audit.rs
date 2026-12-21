//! Phase 10 Track C: Automated Pack-Wide Coverage Audit & Batch #1 Burn-Down Verification.
//!
//! 1. Scans EVERY passive node (`0_5` tree), EVERY unique item, EVERY rune/soul core/idol,
//!    and EVERY active/support/minion skill + hook in `packs/poe2-0_5.pack` in both
//!    Static PoB2 Parity Mode (`poe2_extensions = false`) and PoE2-Native Phase 10 Mode
//!    (`poe2_extensions = true`), verifying zero regressions and exact before/after metrics.
//! 2. Deterministically tests every Batch #1 ported `preDamageFunc` hook and `offence.rs` flag.

mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use pob2_calc::gem::SkillCatalog;
use pob2_calc::hooks;
use pob2_calc::offence::UNMODELLED_FLAGS;
use pob2_calc::{evaluate_build_phase2, BuildOptions, ConfigOverrides, Phase2Evaluation, Phase2Options};
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use pob2_mods::parser::number_template;
use pob2_mods::{Mod, ModParser, ParseResult, ParseStatus};

/// Strip leading PoB item-line metadata prefixes (`{variant:1}`, `{tags:...}`, `{range:0.5}`, …).
fn strip_pob_prefixes(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('{') {
            if let Some(end) = rest.find('}') {
                s = &rest[end + 1..];
                continue;
            }
        }
        return trimmed;
    }
}

/// Resolve unrolled `(min-max)` numeric ranges to their midpoint value so pack unique templates
/// parse cleanly just like rolled items.
fn roll_ranges_midpoint(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'(' {
            if let Some(rel_end) = line[i + 1..].find(')') {
                let inner = &line[i + 1..i + 1 + rel_end];
                if let Some(mid) = parse_numeric_range_mid(inner) {
                    out.push_str(&mid);
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parse `<a_num>-<b_num>` into its midpoint string.
fn parse_numeric_range_mid(inner: &str) -> Option<String> {
    let bytes = inner.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut pos = 0;
    if matches!(bytes[pos], b'+' | b'-') {
        pos += 1;
    }
    let d1_start = pos;
    while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
        pos += 1;
    }
    if pos == d1_start || pos >= bytes.len() || bytes[pos] != b'-' {
        return None;
    }
    let a_str = &inner[..pos];
    let b_str = &inner[pos + 1..];
    let a: f64 = a_str.parse().ok()?;
    let b: f64 = b_str.parse().ok()?;
    let mid = (a + b) * 0.5;
    let has_dec = a_str.contains('.') || b_str.contains('.');
    if has_dec {
        let s = format!("{mid:.2}");
        Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
    } else {
        Some(format!("{}", mid.round() as i64))
    }
}

/// Parse lines using PoB2's multi-line join rule.
fn parse_joined_lines(parser: &ModParser, raw_lines: &[String], max_join: usize) -> Vec<(String, ParseStatus, Option<String>, Vec<Mod>)> {
    let lines: Vec<String> = raw_lines
        .iter()
        .flat_map(|l| pob2_data::strip_markup(l).split('\n').map(|s| s.trim().to_string()).collect::<Vec<_>>())
        .filter(|s| !s.is_empty())
        .collect();
    let full = |r: &ParseResult| r.raw.is_some() && r.extra.is_none();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut r = parser.parse_item_line(&lines[i]);
        let mut consumed = 1;
        if !full(&r) {
            let max_end = (i + max_join).min(lines.len());
            for end in (i + 1)..max_end {
                let comb = lines[i..=end].join(" ");
                let c = parser.parse_item_line(&comb);
                if full(&c) {
                    r = c;
                    consumed = end - i + 1;
                    break;
                }
            }
        }
        let line_text = if consumed > 1 { lines[i..i + consumed].join(" ") } else { lines[i].clone() };
        out.push((line_text, r.status.clone(), r.extra.clone(), r.mods.clone()));
        i += consumed;
    }
    out
}

/// Separator for non-combat / structural / crafting-only / cosmetic lines vs combat lines.
fn is_non_combat_line(line: &str) -> bool {
    let l = line.trim().to_ascii_lowercase();
    let l = l.strip_prefix("bonded:").map(str::trim_start).unwrap_or(&l);
    l.is_empty()
        || l.starts_with("can only be ")
        || (l.starts_with("cannot be ") && (l.contains("anoint") || l.contains("modified") || l.contains("mirrored")))
        || (l.starts_with("has ") && (l.ends_with(" sockets") || l.ends_with(" socket") || l.ends_with(" abyssal sockets")))
        || l.starts_with("limited to:")
        || l.starts_with("radius:")
        || l.starts_with("requires ")
        || l.starts_with("corrupted")
        || l.starts_with("mirrored")
        || l.starts_with("unidentified")
        || l.starts_with("this item ")
        || l.starts_with("only affects passives in ")
        || l.starts_with("passives in radius are conquered")
        || l.starts_with("historic")
        || l.starts_with("implicits:")
        || (l.starts_with("grants ") && l.contains(" passive skill points"))
        || l == "no physical damage"
        || l.starts_with("item sells for ")
        || l.starts_with("socketed in ")
        || l.contains("cosmetic")
        || l.starts_with("allocates nothing")
        || l.starts_with("right click ")
        || l.starts_with("shift click ")
        // PoE2 0.5.5 crafting-only rune/soul-core meta lines (no in-combat stat effect)
        || l == "corrupting will always result in change"
        || l.starts_with("can have ") && l.ends_with(" additional crafted modifier")
        || l == "upgrades a socketed rune"
        || l == "can roll destruction modifiers"
        || l.starts_with("when socketed into a unique ") && l.contains("destroys the item")
        || l.starts_with("transforms all ") && l.contains("modifiers on the item into equivalent")
        || l.starts_with("when socketed, transforms all ") && l.contains("modifiers to equivalent")
        // Item meta / loot / crafting-only lines: no in-combat stat effect.
        || l.starts_with("crafted: ")
        || l.starts_with("you can only socket ") && l.ends_with(" in this item")
        || l.contains("quantity of gold dropped")
        || l.contains("experience gain")
        || l.contains("rarity of items dropped")
        || l.contains("rarity of items found")
        || l.contains("fish caught")
        || l.contains("fishing ")
        || l.contains("character size")
        || l == "gore footprints"
        || l.starts_with("area contains ")
        || l.starts_with("can roll ") && l.ends_with(" modifiers")
        || l == "catalysts can be applied to this item"
        || l.starts_with("when used in the synthesiser")
        || l.starts_with("bears the mark of ")
        || l == "destroys all augment sockets on the item to create a jewel socket"
        || l == "karui stone hook"
        || l == "rhoa feather lure"
        || l.starts_with("on corruption, item gains ")
        // Legacy Exclusive-pool lines: lore / commemoration text, cosmetics, loot quantity / rarity /
        // experience, Heist / Rogue / Bestiary area content and socket-colour meta. None alter combat.
        || ["bathed in the blood of ", "carved to glorify ", "commanded leadership over ", "commissioned ", "denoted service of "]
            .iter()
            .any(|p| l.starts_with(p))
        || l.ends_with(" footprints") || l.ends_with(" hoofprints")
        || l == "emits a golden glow" || l == "golden radiance"
        || l == "siren worm bait" || l == "thaumaturgical lure"
        || l.starts_with("glows while in an area containing a unique fish")
        || l.contains("quantity of items")
        || l.contains("item quantity")
        || l.contains("item rarity")
        || l.contains("increased experience")
        || l.contains("scroll of wisdom")
        || l.contains("heist") || l.contains("rogue") || l.contains("lockdown")
        || l == "areas contain beasts to hunt"
        || l == "item drops on death"
        || l == "found magic items drop identified"
        || l == "desecration makes this item unstable"
        || l == "has one socket of each colour"
        || l.starts_with("has consumed ") && l.ends_with(" gem")
        || l == "gems can be socketed in this item ignoring socket colour"
        || l.starts_with("dnt obliterated #")
        // Stat with no description in the PoB2 export (e.g. Vivisection's random-keystone table index
        // `(1-33)`): the real item displays the rolled keystone name, which the keystone rules parse.
        || l.bytes().all(|c| c.is_ascii_digit() || b"().-+ ".contains(&c))
}

#[derive(Default)]
struct DomainCounts {
    total: usize,
    parsed: usize,
    partial: usize,
    unparsed: usize,
    known_unsupported: usize,
    unresolved_range: usize,
    unported: usize,
    error: usize,
    non_combat_gap: usize,
    combat_gap: usize,
    unparsed_patterns: BTreeMap<String, (usize, String, String)>,
    partial_patterns: BTreeMap<String, (usize, String, String, String)>,
}

impl DomainCounts {
    fn record(&mut self, owner: &str, line: &str, status: &ParseStatus, extra: Option<&str>) {
        self.total += 1;
        match status {
            ParseStatus::Parsed => self.parsed += 1,
            ParseStatus::Partial => {
                self.partial += 1;
                if is_non_combat_line(line) {
                    self.non_combat_gap += 1;
                } else {
                    self.combat_gap += 1;
                    let tpl = number_template(line);
                    let e = self
                        .partial_patterns
                        .entry(tpl)
                        .or_insert_with(|| (0, line.to_string(), extra.unwrap_or("").to_string(), owner.to_string()));
                    e.0 += 1;
                }
            }
            ParseStatus::Unparsed | ParseStatus::KnownUnsupported => {
                if matches!(status, ParseStatus::KnownUnsupported) {
                    self.known_unsupported += 1;
                } else {
                    self.unparsed += 1;
                }
                if is_non_combat_line(line) {
                    self.non_combat_gap += 1;
                } else {
                    self.combat_gap += 1;
                    let tpl = number_template(line);
                    let e = self.unparsed_patterns.entry(tpl).or_insert_with(|| (0, line.to_string(), owner.to_string()));
                    e.0 += 1;
                }
            }
            ParseStatus::UnresolvedRange => self.unresolved_range += 1,
            ParseStatus::Unported { .. } => self.unported += 1,
            ParseStatus::Error(_) => self.error += 1,
        }
    }

    fn top_unparsed(&self, limit: usize) -> Vec<(String, usize, String, String)> {
        let mut v: Vec<_> = self.unparsed_patterns.iter().map(|(k, (c, ex, ow))| (k.clone(), *c, ex.clone(), ow.clone())).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(limit);
        v
    }

    fn top_partial(&self, limit: usize) -> Vec<(String, usize, String, String, String)> {
        let mut v: Vec<_> = self.partial_patterns.iter().map(|(k, (c, ex, rem, ow))| (k.clone(), *c, ex.clone(), rem.clone(), ow.clone())).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(limit);
        v
    }
}

/// Write every remaining combat-gap pattern (`POB2_COV_DUMP=path`) as TSV:
/// `domain, kind, count, template, example, owner, remainder`.
fn dump_gaps(path: &str, domains: &[(&str, &DomainCounts)]) {
    let mut out = String::new();
    for (name, d) in domains {
        for (tpl, (c, ex, ow)) in &d.unparsed_patterns {
            out.push_str(&format!("{name}	U	{c}	{tpl}	{ex}	{ow}	
"));
        }
        for (tpl, (c, ex, rem, ow)) in &d.partial_patterns {
            out.push_str(&format!("{name}	P	{c}	{tpl}	{ex}	{ow}	{rem}
"));
        }
    }
    std::fs::write(path, out).expect("write coverage dump");
}

/// Scan every base item implicit and every affix mod line in the pack (all pools: `Item`,
/// `Exclusive`, `Jewel`, `Flask`, `Charm`, `Corruption`, `Desecrated`, `IncursionLimb`).
fn scan_base_items(pack: &pob2_data::Pack, parser: &ModParser) -> DomainCounts {
    let items = pack.items();
    let mut counts = DomainCounts::default();
    for b in &items.bases {
        if let Some(imp) = b.implicit {
            let owner = format!("base:{}", pack.str(b.name));
            let lines: Vec<String> = pack.str(imp).split('\n').map(|l| roll_ranges_midpoint(strip_pob_prefixes(l))).filter(|l| !l.is_empty()).collect();
            for (line, st, ex, _) in parse_joined_lines(parser, &lines, 2) {
                counts.record(&owner, &line, &st, ex.as_deref());
            }
        }
    }
    for a in &items.affixes {
        let owner = format!("affix:{}:{}", pack.str(a.pool), pack.str(a.id));
        let lines: Vec<String> = a.lines.iter().map(|s| roll_ranges_midpoint(strip_pob_prefixes(pack.str(*s)))).filter(|s| !s.is_empty()).collect();
        for (line, st, ex, _) in parse_joined_lines(parser, &lines, 2) {
            counts.record(&owner, &line, &st, ex.as_deref());
        }
    }
    counts
}

/// Run the full pack scan with `parser`, returning `(tree, uniques, runes)` counts.
fn scan_pack_domains(pack: &pob2_data::Pack, parser: &ModParser) -> (DomainCounts, DomainCounts, DomainCounts) {
    let tree = pack.tree("0_5").expect("tree 0_5");
    let mut tree_counts = DomainCounts::default();
    for node in &tree.nodes {
        let owner = format!("node:{}:{}", node.hash, pack.str(node.name));
        let stats: Vec<String> = node.stats.iter().map(|s| pack.str(*s).to_string()).collect();
        if !stats.is_empty() {
            for (line, st, ex, _) in parse_joined_lines(parser, &stats, stats.len()) {
                tree_counts.record(&owner, &line, &st, ex.as_deref());
            }
        }
        for opt in &node.options {
            let opt_owner = format!("{owner}/opt:{}", pack.str(opt.name));
            let opt_stats: Vec<String> = opt.stats.iter().map(|s| pack.str(*s).to_string()).collect();
            if !opt_stats.is_empty() {
                for (line, st, ex, _) in parse_joined_lines(parser, &opt_stats, opt_stats.len()) {
                    tree_counts.record(&opt_owner, &line, &st, ex.as_deref());
                }
            }
        }
    }

    let mut unique_counts = DomainCounts::default();
    for u in &pack.items().uniques {
        let owner = format!("unique:{}", pack.str(u.name));
        let lines: Vec<String> = u
            .lines
            .iter()
            .map(|s| roll_ranges_midpoint(strip_pob_prefixes(pack.str(*s))))
            .filter(|s| !s.is_empty())
            .collect();
        for (line, st, ex, _) in parse_joined_lines(parser, &lines, 2) {
            unique_counts.record(&owner, &line, &st, ex.as_deref());
        }
    }

    let mut rune_counts = DomainCounts::default();
    for r in &pack.items().runes {
        let kind = pack.str(r.kind);
        let owner = format!("{}:{}:{}", kind, pack.str(r.name), pack.str(r.slot));
        let raw_lines: Vec<String> = r.lines.iter().map(|s| roll_ranges_midpoint(strip_pob_prefixes(pack.str(*s)))).collect();
        for (line, st, ex, _) in parse_joined_lines(parser, &raw_lines, 2) {
            rune_counts.record(&owner, &line, &st, ex.as_deref());
        }
        let raw_bonded: Vec<String> = r
            .bonded_lines
            .iter()
            .map(|s| {
                let t = roll_ranges_midpoint(strip_pob_prefixes(pack.str(*s)));
                t.strip_prefix("Bonded:").map(|x| x.trim_start().to_string()).unwrap_or(t)
            })
            .collect();
        for (line, st, ex, _) in parse_joined_lines(parser, &raw_bonded, 2) {
            rune_counts.record(&owner, &format!("Bonded: {line}"), &st, ex.as_deref());
        }
    }

    (tree_counts, unique_counts, rune_counts)
}

#[test]
fn phase10_pack_wide_coverage_audit() {
    let pack = common::pack();
    let (base_parser, ext_parser) = if pack.has_embedded_rules() {
        let pb = pack.embedded_parser_rules().expect("embedded parser rules").expect("some");
        (
            ModParser::from_rules_bytes(pb).expect("base parser"),
            ModParser::from_rules_bytes(pb).expect("ext parser").with_poe2_extensions(true),
        )
    } else {
        let rules_bytes = common::bytes("packs/parser-rules.json");
        (
            ModParser::from_rules_json(&rules_bytes).expect("base parser"),
            ModParser::from_rules_json(&rules_bytes).expect("ext parser").with_poe2_extensions(true),
        )
    };
    let cat = SkillCatalog::from_pack(pack).expect("skill catalog");
    let syms = pack.symbols();

    let (base_tree, base_uniques, base_runes) = scan_pack_domains(pack, &base_parser);
    let (ext_tree, ext_uniques, ext_runes) = scan_pack_domains(pack, &ext_parser);
    let base_bases = scan_base_items(pack, &base_parser);
    let ext_bases = scan_base_items(pack, &ext_parser);

    // Zero-regression check across ALL 10,022 ModCache lines: every line PoB2 parsed with
    // non-empty mods produces identical mods in PoE2-Native extended mode! Empty-mod stubs
    // (`rb.mods.is_empty()`, e.g. PoB2 0.5.5h no-op placeholders like Bones of Ullr or Dodge Roll)
    // are allowed to be upgraded into real PoE2 mods while remaining `ParseStatus::Parsed`.
    let mut mc_parsed_identical = 0usize;
    let mut mc_newly_parsed = 0usize;
    let mut mc_stub_upgraded = 0usize;
    for l in &pack.modcache().expect("modcache").lines {
        let line = syms.get(l.line);
        let rb = base_parser.parse_uncached(line);
        let re = ext_parser.parse_uncached(line);
        if rb.status == ParseStatus::Parsed {
            assert_eq!(re.status, ParseStatus::Parsed, "regression on PoB2-parsed line {line:?}");
            if rb.mods.is_empty() && !re.mods.is_empty() {
                mc_stub_upgraded += 1;
            } else {
                assert_eq!(re.mods, rb.mods, "mods changed on PoB2-parsed line {line:?}");
                mc_parsed_identical += 1;
            }
        } else if re.status == ParseStatus::Parsed {
            mc_newly_parsed += 1;
        }
    }
    let _ = mc_stub_upgraded;

    // Skill hook inventory
    let all_hooks = pack.hooks();
    let pre_damage_total = all_hooks.iter().filter(|h| pack.str(h.kind) == "preDamageFunc").count();
    let pre_damage_impl = all_hooks
        .iter()
        .filter(|h| pack.str(h.kind) == "preDamageFunc" && cat.hook_implemented(pack.str(h.id)))
        .count();
    let unimpl_pre_damage: Vec<String> = all_hooks
        .iter()
        .filter(|h| pack.str(h.kind) == "preDamageFunc" && !cat.hook_implemented(pack.str(h.id)))
        .map(|h| pack.str(h.id).to_string())
        .collect();

    eprintln!("=== PHASE 10 PACK-WIDE COVERAGE AUDIT (BEFORE vs AFTER BATCH #1) ===");
    eprintln!(
        "PASSIVE TREE (0_5):  base parsed={}/{} ({:.2}%, combat_gap={})  ->  ext parsed={}/{} ({:.2}%, combat_gap={})  [delta: +{} parsed, -{} combat_gap]",
        base_tree.parsed,
        base_tree.total,
        100.0 * base_tree.parsed as f64 / base_tree.total as f64,
        base_tree.combat_gap,
        ext_tree.parsed,
        ext_tree.total,
        100.0 * ext_tree.parsed as f64 / ext_tree.total as f64,
        ext_tree.combat_gap,
        ext_tree.parsed as isize - base_tree.parsed as isize,
        base_tree.combat_gap as isize - ext_tree.combat_gap as isize,
    );
    eprintln!(
        "UNIQUE ITEMS (443):  base parsed={}/{} ({:.2}%, combat_gap={}, non_combat={})  ->  ext parsed={}/{} ({:.2}%, combat_gap={})  [delta: +{} parsed, -{} combat_gap]",
        base_uniques.parsed,
        base_uniques.total,
        100.0 * base_uniques.parsed as f64 / base_uniques.total as f64,
        base_uniques.combat_gap,
        base_uniques.non_combat_gap,
        ext_uniques.parsed,
        ext_uniques.total,
        100.0 * ext_uniques.parsed as f64 / ext_uniques.total as f64,
        ext_uniques.combat_gap,
        ext_uniques.parsed as isize - base_uniques.parsed as isize,
        base_uniques.combat_gap as isize - ext_uniques.combat_gap as isize,
    );
    eprintln!(
        "RUNES/CORES/IDOLS:   base parsed={}/{} ({:.2}%, combat_gap={}, non_combat={})  ->  ext parsed={}/{} ({:.2}%, combat_gap={})  [delta: +{} parsed, -{} combat_gap]",
        base_runes.parsed,
        base_runes.total,
        100.0 * base_runes.parsed as f64 / base_runes.total as f64,
        base_runes.combat_gap,
        base_runes.non_combat_gap,
        ext_runes.parsed,
        ext_runes.total,
        100.0 * ext_runes.parsed as f64 / ext_runes.total as f64,
        ext_runes.combat_gap,
        ext_runes.parsed as isize - base_runes.parsed as isize,
        base_runes.combat_gap as isize - ext_runes.combat_gap as isize,
    );
    eprintln!(
        "BASES+AFFIXES:       base parsed={}/{} ({:.2}%, combat_gap={}, non_combat={})  ->  ext parsed={}/{} ({:.2}%, combat_gap={})  [delta: +{} parsed, -{} combat_gap]",
        base_bases.parsed,
        base_bases.total,
        100.0 * base_bases.parsed as f64 / base_bases.total as f64,
        base_bases.combat_gap,
        base_bases.non_combat_gap,
        ext_bases.parsed,
        ext_bases.total,
        100.0 * ext_bases.parsed as f64 / ext_bases.total as f64,
        ext_bases.combat_gap,
        ext_bases.parsed as isize - base_bases.parsed as isize,
        base_bases.combat_gap as isize - ext_bases.combat_gap as isize,
    );
    eprintln!("MODCACHE REGRESSION: pob_parsed_identical={mc_parsed_identical} stub_upgraded={mc_stub_upgraded} newly_parsed_in_ext={mc_newly_parsed}");
    // Full skill & hook inventory across all pack hooks and active/support skills.
    let mut hooks_by_kind: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut unimpl_other_hooks: Vec<String> = Vec::new();
    for h in all_hooks {
        let k = pack.str(h.kind).to_string();
        let id = pack.str(h.id);
        let impld = cat.hook_implemented(id);
        let entry = hooks_by_kind.entry(k).or_insert((0, 0));
        entry.1 += 1;
        if impld {
            entry.0 += 1;
        } else {
            unimpl_other_hooks.push(id.to_string());
        }
    }
    let total_effects = cat.effects.len();
    let active_effects = cat.effects.values().filter(|e| !e.support && !e.hidden).count();
    let support_effects = cat.effects.values().filter(|e| e.support && !e.hidden).count();
    let effects_with_unimpl_hook = cat
        .effects
        .values()
        .filter(|e| e.hooks.iter().any(|h| !cat.hook_implemented(h)))
        .count();

    eprintln!("SKILL HOOKS:         preDamageFunc={pre_damage_impl}/{pre_damage_total} (remaining: {unimpl_pre_damage:?})");
    eprintln!("HOOKS BY KIND:       {hooks_by_kind:?} (unimpl_other={})", unimpl_other_hooks.len());
    eprintln!("SKILL CATALOG:       total_effects={total_effects} (active={active_effects}, support={support_effects}, with_unimpl_hook={effects_with_unimpl_hook})");
    eprintln!("UNMODELLED_FLAGS:    remaining={}", UNMODELLED_FLAGS.len());

    eprintln!("\n--- REMAINING TOP 15 PASSIVE TREE COMBAT GAPS (BATCH #2 BACKLOG) ---");
    for (i, (tpl, cnt, ex, ow)) in ext_tree.top_unparsed(10).iter().enumerate() {
        eprintln!("  U{:2}. [{:3}x] {}  ({:?} @ {})", i + 1, cnt, tpl, ex, ow);
    }
    for (i, (tpl, cnt, ex, rem, ow)) in ext_tree.top_partial(10).iter().enumerate() {
        eprintln!("  P{:2}. [{:3}x] {}  (rem={:?}, {:?} @ {})", i + 1, cnt, tpl, rem, ex, ow);
    }
    eprintln!("\n--- REMAINING TOP 15 UNIQUE ITEM COMBAT GAPS (BATCH #2 BACKLOG) ---");
    for (i, (tpl, cnt, ex, ow)) in ext_uniques.top_unparsed(10).iter().enumerate() {
        eprintln!("  U{:2}. [{:3}x] {}  ({:?} @ {})", i + 1, cnt, tpl, ex, ow);
    }
    for (i, (tpl, cnt, ex, rem, ow)) in ext_uniques.top_partial(10).iter().enumerate() {
        eprintln!("  P{:2}. [{:3}x] {}  (rem={:?}, {:?} @ {})", i + 1, cnt, tpl, rem, ex, ow);
    }
    eprintln!("\n--- REMAINING TOP 15 RUNE/IDOL/SOUL CORE COMBAT GAPS (BATCH #2 BACKLOG) ---");
    for (i, (tpl, cnt, ex, ow)) in ext_runes.top_unparsed(10).iter().enumerate() {
        eprintln!("  U{:2}. [{:3}x] {}  ({:?} @ {})", i + 1, cnt, tpl, ex, ow);
    }
    for (i, (tpl, cnt, ex, rem, ow)) in ext_runes.top_partial(10).iter().enumerate() {
        eprintln!("  P{:2}. [{:3}x] {}  (rem={:?}, {:?} @ {})", i + 1, cnt, tpl, rem, ex, ow);
    }

    if let Ok(path) = std::env::var("POB2_COV_DUMP") {
        dump_gaps(&path, &[("tree", &ext_tree), ("unique", &ext_uniques), ("rune", &ext_runes), ("base", &ext_bases)]);
        let mut raw = String::new();
        for u in &pack.items().uniques {
            for l in &u.lines {
                raw.push_str(&format!("unique:{}\t{}\n", pack.str(u.name), pack.str(*l).replace('\n', " | ")));
            }
        }
        for r in &pack.items().runes {
            for l in r.lines.iter().chain(r.bonded_lines.iter()) {
                raw.push_str(&format!("rune:{}:{}\t{}\n", pack.str(r.name), pack.str(r.slot), pack.str(*l).replace('\n', " | ")));
            }
        }
        std::fs::write(format!("{path}.raw"), raw).expect("write raw item dump");
    }

    eprintln!(
        "FULL-CATALOG GAPS:   passive_combat_gaps={} unique_combat_gaps={} rune_combat_gaps={} base_item_combat_gaps={}",
        ext_tree.combat_gap, ext_uniques.combat_gap, ext_runes.combat_gap, ext_bases.combat_gap
    );

    // Regression gates locking in 100% pack-wide Phase 10 coverage blitz
    assert_eq!(ext_tree.combat_gap, 0, "100.00% combat coverage across all 4,914 passive tree nodes (0 combat gaps)");
    assert_eq!(ext_tree.parsed, ext_tree.total, "every passive tree stat line parsed cleanly in PoE2-native mode");
    assert_eq!(ext_uniques.combat_gap, 0, "unique_combat_gaps must be 0 (every unique combat line parses)");
    assert_eq!(ext_runes.combat_gap, 0, "rune_combat_gaps must be 0 (runes / soul cores / idols / abyssal eyes)");
    assert_eq!(ext_bases.combat_gap, 0, "base_item_combat_gaps must be 0 (base implicits, flask / charm, all affix pools)");
    assert_eq!(pre_damage_impl, 16, "16/16 preDamageFunc hooks natively ported");
    assert_eq!(effects_with_unimpl_hook, 0, "0 skill effects with unimplemented hooks");
    assert_eq!(UNMODELLED_FLAGS.len(), 3, "0 PoE2-active UNMODELLED_FLAGS remain (only 3 PoE1-only/party-only)");
    assert_eq!(
        mc_parsed_identical + mc_stub_upgraded,
        7798,
        "ModCache 7,798/7,798 0 regressions (identical + empty-stub upgrades)"
    );
}

#[test]
fn phase10_tree_1_0_coverage_audit() {
    let p10 = common::repo().join("packs/poe2-1_0.pack");
    if !p10.is_file() {
        eprintln!("skipping phase10_tree_1_0_coverage_audit (packs/poe2-1_0.pack absent)");
        return;
    }
    let pack = pob2_data::Pack::open(&p10).expect("open packs/poe2-1_0.pack");
    let pb = pack.embedded_parser_rules().expect("embedded parser rules").expect("some");
    let ext_parser = ModParser::from_rules_bytes(pb).expect("ext parser").with_poe2_extensions(true);
    let tree = pack.tree("1_0").expect("tree 1_0");
    let mut tree_counts = DomainCounts::default();
    for node in &tree.nodes {
        let owner = format!("node:{}:{}", node.hash, pack.str(node.name));
        let stats: Vec<String> = node.stats.iter().map(|s| pack.str(*s).to_string()).collect();
        if !stats.is_empty() {
            for (line, st, ex, _) in parse_joined_lines(&ext_parser, &stats, stats.len()) {
                tree_counts.record(&owner, &line, &st, ex.as_deref());
            }
        }
        for opt in &node.options {
            let opt_owner = format!("{owner}/opt:{}", pack.str(opt.name));
            let opt_stats: Vec<String> = opt.stats.iter().map(|s| pack.str(*s).to_string()).collect();
            if !opt_stats.is_empty() {
                for (line, st, ex, _) in parse_joined_lines(&ext_parser, &opt_stats, opt_stats.len()) {
                    tree_counts.record(&opt_owner, &line, &st, ex.as_deref());
                }
            }
        }
    }
    eprintln!(
        "PASSIVE TREE (1_0): parsed={}/{} ({:.2}%), combat_gap={}, non_combat_gap={}",
        tree_counts.parsed,
        tree_counts.total,
        100.0 * tree_counts.parsed as f64 / tree_counts.total.max(1) as f64,
        tree_counts.combat_gap,
        tree_counts.non_combat_gap,
    );
    eprintln!("--- TOP 40 UNPARSED IN 1_0 ---");
    for (i, (tpl, cnt, ex, ow)) in tree_counts.top_unparsed(40).iter().enumerate() {
        eprintln!("  U{:2}. [{:3}x] {}  ({:?} @ {})", i + 1, cnt, tpl, ex, ow);
    }
    eprintln!("--- TOP 25 PARTIAL IN 1_0 ---");
    for (i, (tpl, cnt, ex, rem, ow)) in tree_counts.top_partial(25).iter().enumerate() {
        eprintln!("  P{:2}. [{:3}x] {}  (rem={:?}, {:?} @ {})", i + 1, cnt, tpl, rem, ex, ow);
    }
}

fn skill_catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(common::pack()).expect("skill catalog"))
}

fn xml_gem(game_id: &str, skill_id: &str, name: &str, level: u32) -> String {
    xml_gem_stages(game_id, skill_id, name, level, None)
}

fn xml_gem_stages(game_id: &str, skill_id: &str, name: &str, level: u32, stages: Option<u32>) -> String {
    let st = stages.map(|s| format!(r#" skillStageCount="{s}""#)).unwrap_or_default();
    format!(r#"<Gem enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" gemId="{game_id}" skillId="{skill_id}" nameSpec="{name}" level="{level}" quality="0" corrupted="false" corruptLevel="0"{st}/>"#)
}

fn xml_group(label: &str, gems: &[String], main_part: u32) -> String {
    format!(r#"<Skill enabled="true" label="{label}" mainActiveSkill="{main_part}" includeInFullDPS="false" set1="true" set2="true">{}</Skill>"#, gems.concat())
}

fn eval_xml(groups: &[String], items: &[(&str, &str)], custom: &str, overrides: ConfigOverrides) -> Phase2Evaluation {
    let mut item_xml = String::new();
    let mut slots = String::new();
    for (i, (text, slot)) in items.iter().enumerate() {
        item_xml.push_str(&format!("<Item id=\"{}\">\n{text}\n</Item>", i + 1));
        slots.push_str(&format!(r#"<Slot name="{slot}" itemId="{}"/>"#, i + 1));
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="80" className="Witch" ascendClassName="None" mainSocketGroup="1" targetVersion="0_1"/>
<Skills activeSkillSet="1" defaultGemLevel="normalMaximum" defaultGemQuality="0"><SkillSet id="1">{}</SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="0_5" classId="1" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slots}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"><CustomModifierBlock enabled="true" title="Default">{custom}</CustomModifierBlock></ConfigSet></Config>
</PathOfBuilding2>"#,
        groups.concat()
    );
    let doc: BuildDoc = import(&xml, Some(common::pack()), &ImportOptions::default()).expect("hand-built XML imports");
    let opts = Phase2Options { build: BuildOptions { overrides, ..Default::default() }, main_socket_group: Some(1), main_active_skill: None };
    evaluate_build_phase2(common::pack(), common::game(), common::parser(), common::tree_data(), skill_catalog(), &doc, &opts)
}

#[test]
fn batch1_pre_damage_hooks_fire_without_unsupported_warnings() {
    // 1. All 14 registered native preDamageFunc hooks report is_native == true
    for hook in [
        "skills:skills.BonestormPlayer.preDamageFunc",
        "skills:skills.ChaosFrogExplosionPlayer.preDamageFunc",
        "skills:skills.InfernalLegion.preDamageFunc",
        "skills:skills.DetonatingArrowPlayer.preDamageFunc",
        "skills:skills.EnemyExplode.preDamageFunc",
        "skills:skills.FlameblastPlayer.preDamageFunc",
        "skills:skills.FlickerStrikePlayer.preDamageFunc",
        "skills:skills.GatheringStormPlayer.preDamageFunc",
        "skills:skills.IncineratePlayer.preDamageFunc",
        "skills:skills.MinionInstability.preDamageFunc",
        "skills:skills.PerfectStrikePlayer.preDamageFunc",
        "skills:skills.PlasmaBlastPlayer.preDamageFunc",
        "skills:skills.ShieldChargePlayer.preDamageFunc",
        "skills:skills.SnipePlayer.preDamageFunc",
        "skills:skills.SuperchargedSlamPlayer.preDamageFunc",
        "skills:skills.TemperWeaponPlayer.preDamageFunc",
    ] {
        assert!(hooks::is_native(hook), "expected native hook {hook}");
    }

    // 2. Flameblast stage scaling: ChannelTime scales linearly with stage count and emits 0 unsupported_hook warnings
    let fb1_g = vec![xml_group("Flameblast", &[xml_gem_stages("Metadata/Items/Gems/SkillGemFlameblast", "FlameblastPlayer", "Flameblast", 20, Some(1))], 1)];
    let fb10_g = vec![xml_group("Flameblast", &[xml_gem_stages("Metadata/Items/Gems/SkillGemFlameblast", "FlameblastPlayer", "Flameblast", 20, Some(10))], 1)];
    let fb1 = eval_xml(&fb1_g, &[], "", ConfigOverrides::default());
    let fb10 = eval_xml(&fb10_g, &[], "", ConfigOverrides::default());
    assert!(fb1.unsupported_hooks().is_empty(), "Flameblast hooks: {:?}", fb1.unsupported_hooks());
    assert!(fb10.unsupported_hooks().is_empty(), "Flameblast hooks: {:?}", fb10.unsupported_hooks());
    let ct1 = fb1.output("ChannelTime").expect("Flameblast ChannelTime at 1 stage");
    let ct10 = fb10.output("ChannelTime").expect("Flameblast ChannelTime at 10 stages");
    assert!(ct10 > ct1 * 5.0, "Flameblast 10-stage ChannelTime ({ct10}) >> 1-stage ({ct1})");
    // PoE2 0.5.5 Flameblast: +75% MORE Spell Damage per stage => 10-stage / 1-stage ≈ 8.5 / 1.75 (rounded per min/max hit)
    let avg_ratio = fb10.output("AverageDamage").unwrap_or(0.0) / fb1.output("AverageDamage").unwrap_or(1.0);
    assert!((avg_ratio - (8.5 / 1.75)).abs() < 1e-2, "expected ~8.5/1.75 stage damage ratio, got {avg_ratio}");

    // 3. Incinerate (0.5.5 fuel rework: max_stages = 1, minChannelTime = 600ms -> ChannelTime = 0.6s, 0 unsupported_hooks)
    let inc_g = vec![xml_group("Incinerate", &[xml_gem_stages("Metadata/Items/Gems/SkillGemIncinerate", "IncineratePlayer", "Incinerate", 20, Some(1))], 1)];
    let inc = eval_xml(&inc_g, &[], "", ConfigOverrides::default());
    assert!(inc.unsupported_hooks().is_empty());
    assert!((inc.output("ChannelTime").unwrap_or(0.0) - 0.6).abs() < 1e-6);

    // 4. Flicker Strike, Shield Charge, and Plasma Blast run with zero unsupported_hook warnings
    let fs_g = vec![xml_group("Flicker Strike", &[xml_gem("Metadata/Items/Gems/SkillGemFlickerStrike", "FlickerStrikePlayer", "Flicker Strike", 20)], 1)];
    let fs = eval_xml(&fs_g, &[], "", ConfigOverrides::default());
    assert!(fs.unsupported_hooks().is_empty(), "Flicker Strike hooks: {:?}", fs.unsupported_hooks());

    let sc_g = vec![xml_group("Shield Charge", &[xml_gem("Metadata/Items/Gems/SkillGemShieldCharge", "ShieldChargePlayer", "Shield Charge", 20)], 1)];
    let sc = eval_xml(&sc_g, &[], "", ConfigOverrides::default());
    assert!(sc.unsupported_hooks().is_empty(), "Shield Charge hooks: {:?}", sc.unsupported_hooks());
}

#[test]
fn batch1_offence_flag_hooks_match_pob2_math() {
    let spark_g = vec![xml_group("Spark", &[xml_gem("Metadata/Items/Gems/SkillGemSpark", "SparkPlayer", "Spark", 20)], 1)];

    // 1. CritChanceLucky: 50% crit -> 75% lucky crit (1 - (1 - 0.5)^2 = 0.75)
    let r_norm = eval_xml(&spark_g, &[], "+41% to Critical Hit Chance", ConfigOverrides::default());
    let r_lucky = eval_xml(&spark_g, &[], "+41% to Critical Hit Chance\nYour Critical Hit Chance is Lucky", ConfigOverrides::default());
    assert!(r_lucky.unsupported_hooks().is_empty(), "CritChanceLucky hooks: {:?}", r_lucky.unsupported_hooks());
    let c0 = r_norm.output("CritChance").unwrap();
    let expected_lucky = (1.0 - (1.0 - c0 / 100.0).powi(2)) * 100.0;
    assert!((r_lucky.output("CritChance").unwrap() - expected_lucky).abs() < 1e-4, "lucky {expected_lucky} vs {}", r_lucky.output("CritChance").unwrap());

    // 2. InevitableCriticalHits: guarantees 100% CritChance with roll-down CritMultiplier MORE penalty
    let r_inev = eval_xml(&spark_g, &[], "+41% to Critical Hit Chance\nInevitable Critical Hits", ConfigOverrides::default());
    assert!(r_inev.unsupported_hooks().is_empty(), "InevitableCriticalHits hooks: {:?}", r_inev.unsupported_hooks());
    assert!((r_inev.output("CritChance").unwrap() - 100.0).abs() < 1e-6);
    assert!(r_inev.output("CritMultiplier").unwrap() < r_norm.output("CritMultiplier").unwrap());

    // 3. ElementalDamageUsesLowestResistance: Spark vs 75% Light / 75% Cold / 0% Fire enemy uses 0% Fire res!
    let enemy_ov = ConfigOverrides::default()
        .set("enemyLightningResist", ConfigValue::Number(75.0))
        .set("enemyColdResist", ConfigValue::Number(75.0))
        .set("enemyFireResist", ConfigValue::Number(0.0))
        .set("conditionEnemyInPresence", ConfigValue::Bool(true));
    let r_hi = eval_xml(&spark_g, &[], "", enemy_ov.clone());
    let r_lo = eval_xml(
        &spark_g,
        &[],
        "Enemies in your Presence Resist Elemental Damage based on their Lowest Resistance",
        enemy_ov,
    );
    assert!(r_lo.unsupported_hooks().is_empty(), "LowestRes hooks: {:?}", r_lo.unsupported_hooks());
    assert!((r_lo.output("AverageDamage").unwrap() / r_hi.output("AverageDamage").unwrap() - 4.0).abs() < 1e-3);

    // 4. SpellDamageAppliesToAttacks (Crown of Eyes) at 150% value
    let mace_txt = "Rarity: RARE\nTest Mace\nWooden Club\nAdds 100 to 200 Physical Damage";
    let strike_g = vec![xml_group("Mace Strike", &[xml_gem("Metadata/Items/Gem/SkillGemPlayerDefault1HMace", "Melee1HMacePlayer", "Mace Strike", 20)], 1)];
    let atk_no = eval_xml(&strike_g, &[(mace_txt, "Weapon 1")], "100% increased Spell Damage", ConfigOverrides::default());
    let atk_yes = eval_xml(
        &strike_g,
        &[(mace_txt, "Weapon 1")],
        "100% increased Spell Damage\nIncreases and Reductions to Spell Damage also apply to Attacks at 150% of their value",
        ConfigOverrides::default(),
    );
    assert!(atk_yes.unsupported_hooks().is_empty());
    assert!(atk_yes.output("AverageDamage").unwrap() > atk_no.output("AverageDamage").unwrap() * 2.0);

    // 5. MinionDamageAppliesToPlayer (Spiritual Aid)
    let sp_no = eval_xml(&spark_g, &[], "Minions deal 100% increased Damage", ConfigOverrides::default());
    let sp_yes = eval_xml(
        &spark_g,
        &[],
        "Minions deal 100% increased Damage\nIncreases and Reductions to Minion Damage also affect you",
        ConfigOverrides::default(),
    );
    assert!(sp_yes.unsupported_hooks().is_empty());
    assert!(sp_yes.output("AverageDamage").unwrap() > sp_no.output("AverageDamage").unwrap() * 1.9);

    // 6. Battlemage adds main-hand weapon damage to Spells
    let fire_mace = "Rarity: RARE\nFire Club\nWooden Club\nAdds 100 to 200 Fire Damage";
    let bm_no = eval_xml(&spark_g, &[(fire_mace, "Weapon 1")], "", ConfigOverrides::default());
    let bm_yes = eval_xml(&spark_g, &[(fire_mace, "Weapon 1")], "Battlemage", ConfigOverrides::default());
    assert!(bm_yes.unsupported_hooks().is_empty());
    assert!(bm_yes.output("FireMinBase").unwrap_or(0.0) >= 100.0);
    assert!(bm_yes.output("AverageDamage").unwrap() > bm_no.output("AverageDamage").unwrap());

    // 7. CritChanceIncreasedByOvercappedLightningRes
    let oc_no = eval_xml(&spark_g, &[], "+200% to Lightning Resistance", ConfigOverrides::default());
    let oc_yes = eval_xml(
        &spark_g,
        &[],
        "+200% to Lightning Resistance\nCritical Hit Chance is increased by Overcapped Lightning Resistance",
        ConfigOverrides::default(),
    );
    assert!(oc_yes.unsupported_hooks().is_empty());
    assert!(oc_yes.output("CritChance").unwrap() > oc_no.output("CritChance").unwrap());

    // 8. Gemling Integrated Efficiency (Red support count adds +20% INC Damage)
    let red_g = vec![xml_group(
        "Spark+Red",
        &[
            xml_gem("Metadata/Items/Gems/SkillGemSpark", "SparkPlayer", "Spark", 20),
            xml_gem("Metadata/Items/Gems/SupportGemBrutality", "SupportBrutalityPlayer", "Brutality I", 20),
        ],
        1,
    )];
    let gem_no = eval_xml(&red_g, &[], "", ConfigOverrides::default());
    let gem_yes = eval_xml(&red_g, &[], "Skills deal 20% increased Damage per Connected Red Support Gem", ConfigOverrides::default());
    assert!(gem_yes.unsupported_hooks().is_empty());
    // Brutality I is ineligible for Spark (Lightning), so let's also test on Mace Strike where Brutality I is eligible!
    let melee_red_g = vec![xml_group(
        "Mace+Red",
        &[
            xml_gem("Metadata/Items/Gem/SkillGemPlayerDefault1HMace", "Melee1HMacePlayer", "Mace Strike", 20),
            xml_gem("Metadata/Items/Gems/SupportGemBrutality", "SupportBrutalityPlayer", "Brutality I", 20),
        ],
        1,
    )];
    let mr_no = eval_xml(&melee_red_g, &[(mace_txt, "Weapon 1")], "", ConfigOverrides::default());
    let mr_yes = eval_xml(
        &melee_red_g,
        &[(mace_txt, "Weapon 1")],
        "Skills deal 20% increased Damage per Connected Red Support Gem",
        ConfigOverrides::default(),
    );
    assert!(mr_yes.unsupported_hooks().is_empty());
    assert!(mr_yes.output("AverageDamage").unwrap() > mr_no.output("AverageDamage").unwrap() * 1.15);
    let _ = (gem_no, gem_yes);
}

#[test]
fn track1_final_hooks_and_poe2_offence_flags_match_pob2_math() {
    let mace_txt = "Rarity: RARE\nTest Mace\nWooden Club\nAdds 100 to 200 Physical Damage";

    // 1. TemperWeaponPlayer.preDamageFunc: runs with 0 unsupported hooks and scales ChannelTime by stage count
    let tw1_g = vec![xml_group("Temper Weapon", &[xml_gem_stages("Metadata/Items/Gem/SkillGemAscendancyTemperWeapon", "TemperWeaponPlayer", "Temper Weapon", 16, Some(1))], 1)];
    let tw4_g = vec![xml_group("Temper Weapon", &[xml_gem_stages("Metadata/Items/Gem/SkillGemAscendancyTemperWeapon", "TemperWeaponPlayer", "Temper Weapon", 16, Some(4))], 1)];
    let tw1 = eval_xml(&tw1_g, &[(mace_txt, "Weapon 1")], "", ConfigOverrides::default());
    let tw4 = eval_xml(&tw4_g, &[(mace_txt, "Weapon 1")], "", ConfigOverrides::default());
    assert!(tw1.unsupported_hooks().is_empty(), "TemperWeapon hooks: {:?}", tw1.unsupported_hooks());
    assert!(tw4.unsupported_hooks().is_empty(), "TemperWeapon hooks: {:?}", tw4.unsupported_hooks());
    let ct1 = tw1.output("ChannelTime").unwrap_or(0.0);
    let ct4 = tw4.output("ChannelTime").unwrap_or(0.0);
    assert!(ct4 > ct1 * 3.0, "Temper Weapon 4-stage ChannelTime ({ct4}) > 3x 1-stage ({ct1})");

    // 2. EnemyExplode.preDamageFunc: computes ExplodeChance and hit damage from ExplodeMod with 0 unsupported hooks
    let exp_g = vec![xml_group("Explode", &[xml_gem("", "EnemyExplode", "On Kill Monster Explosion", 1)], 1)];
    let exp = eval_xml(
        &exp_g,
        &[],
        "10% chance for Enemies you Kill to Explode, dealing 100% of their maximum Life as Physical Damage",
        ConfigOverrides::default(),
    );
    assert!(exp.unsupported_hooks().is_empty(), "EnemyExplode hooks: {:?}", exp.unsupported_hooks());
    assert!(
        (exp.output("ExplodeChance").unwrap_or(0.0) - 10.0).abs() < 1e-6,
        "main_skill={:?} ExplodeChance={:?} AverageHit={:?} diags={:?}",
        exp.main_skill.as_ref().map(|m| &m.effect_id),
        exp.output("ExplodeChance"),
        exp.output("AverageHit"),
        exp.diagnostics
    );
    assert!(exp.output("AverageHit").unwrap_or(0.0) > 0.0);
    assert!(exp.output("AverageDamage").unwrap_or(0.0) > 0.0);

    // 3. CompanionDamageAppliesToPlayer (Inspiring Ally): companion damage applies to player with 0 unsupported hooks
    let spark_g = vec![xml_group("Spark", &[xml_gem("Metadata/Items/Gems/SkillGemSpark", "SparkPlayer", "Spark", 20)], 1)];
    let comp_no = eval_xml(&spark_g, &[], "Companions deal 100% increased Damage", ConfigOverrides::default());
    let comp_yes = eval_xml(
        &spark_g,
        &[],
        "Companions deal 100% increased Damage\nIncreases and Reductions to Companion Damage also apply to you",
        ConfigOverrides::default(),
    );
    assert!(comp_yes.unsupported_hooks().is_empty(), "CompanionDamageAppliesToPlayer hooks: {:?}", comp_yes.unsupported_hooks());
    assert!(comp_yes.output("AverageDamage").unwrap() > comp_no.output("AverageDamage").unwrap() * 1.9);

    // 4. AncestralEmpowerment (Titan): boosts Slam average hit by 50% uptime of AncestralBoostMoreDamage with 0 unsupported hooks
    let slam_g = vec![xml_group("Rolling Slam", &[xml_gem("Metadata/Items/Gems/SkillGemRollingSlam", "RollingSlamPlayer", "Rolling Slam", 20)], 1)];
    let anc_no = eval_xml(&slam_g, &[(mace_txt, "Weapon 1")], "", ConfigOverrides::default());
    let anc_yes = eval_xml(
        &slam_g,
        &[(mace_txt, "Weapon 1")],
        "Every second Slam Skill you use yourself is Ancestrally Boosted",
        ConfigOverrides::default(),
    );
    assert!(anc_yes.unsupported_hooks().is_empty(), "AncestralEmpowerment hooks: {:?}", anc_yes.unsupported_hooks());
    assert!(anc_yes.output("AncestralEmpowermentUptimeRatio").unwrap_or(0.0) >= 50.0);
    let _ = anc_no;

    // 5. TransfigurationOfMind: 100% increased Mana grants 30% increased Damage with 0 unsupported hooks
    let tm_no = eval_xml(&spark_g, &[], "100% increased maximum Mana", ConfigOverrides::default());
    let tm_yes = eval_xml(
        &spark_g,
        &[],
        "100% increased maximum Mana\nTransfiguration of Mind",
        ConfigOverrides::default(),
    );
    assert!(tm_yes.unsupported_hooks().is_empty(), "TransfigurationOfMind hooks: {:?}", tm_yes.unsupported_hooks());
    assert!(tm_yes.output("AverageDamage").unwrap() > tm_no.output("AverageDamage").unwrap() * 1.25);

    // 6. CastSpeedAppliesToAttacks: cast speed applies to attacks with 0 unsupported hooks
    let strike_g = vec![xml_group("Mace Strike", &[xml_gem("Metadata/Items/Gem/SkillGemPlayerDefault1HMace", "Melee1HMacePlayer", "Mace Strike", 20)], 1)];
    let cs_no = eval_xml(&strike_g, &[(mace_txt, "Weapon 1")], "100% increased Cast Speed", ConfigOverrides::default());
    let cs_yes = eval_xml(
        &strike_g,
        &[(mace_txt, "Weapon 1")],
        "100% increased Cast Speed\nIncreases and Reductions to Cast Speed apply to Attack Speed",
        ConfigOverrides::default(),
    );
    assert!(cs_yes.unsupported_hooks().is_empty(), "CastSpeedAppliesToAttacks hooks: {:?}", cs_yes.unsupported_hooks());
    assert!(cs_yes.output("Speed").unwrap() > cs_no.output("Speed").unwrap() * 1.9);
}
