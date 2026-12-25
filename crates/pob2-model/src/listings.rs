//! Pure-Rust PoE2 Trade2 search-results page & stacked clipboard item-block parser (C1/C2).
//!
//! Accepts two zero-API clipboard formats:
//! 1. **Stacked `Ctrl+C` / `Ctrl+Alt+C` / PoB item blocks** (separated by `Item Class:`, repeated
//!    `Rarity:` headers, blank lines, or `===` dividers), with optional `Note: ~b/o ...` or
//!    `Exact Price: ...` lines.
//! 2. **`Ctrl+A, Ctrl+C` PoE2 Trade2 search results pages** copied directly from
//!    `pathofexile.com/trade2/search/...`, extracting each card's item text, seller price &
//!    canonical currency (`"divine"`, `"chaos"`, `"exalted"`, `"mirror"`, ...), and optional
//!    seller IGN while stripping site UI chrome, tier badges (`P1`/`S1`), roll range brackets,
//!    and seller `Bonded:` / `{rune}` lines.
//!
//! Also provides [`apply_player_augments`] to carry over the player's currently equipped runes
//! (capped to the candidate's socket count) and Amulet anoint onto an uncorrupted candidate.

use crate::clipboard;
use crate::doc::{Item, ModLine, ModSection, Rarity, RuneRef};
use crate::itemtext;

/// Options controlling listing-block parsing and normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingParseOptions {
    /// Strip seller `{rune}` / `(rune)` / `Bonded:` lines and `Rune:` headers (default `true`).
    pub strip_seller_runes: bool,
}

impl Default for ListingParseOptions {
    fn default() -> Self {
        Self { strip_seller_runes: true }
    }
}

/// One candidate listing parsed from clipboard text or a Trade2 results page.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedListing {
    /// 1-based position in the pasted input.
    pub index: usize,
    /// Seller price amount (`2.5`, `40.0`, ...), if present.
    pub price: Option<f64>,
    /// Canonical lowercase currency (`"divine"`, `"chaos"`, `"exalted"`, `"mirror"`, ...).
    pub currency: Option<String>,
    /// Seller IGN if present on a Trade2 card.
    pub seller: Option<String>,
    /// Normalised PoB item text (with seller runes/Bonded stripped when `strip_seller_runes` is set).
    pub pob_raw: String,
    /// Parsed structured item.
    pub item: Item,
    /// Optional `Item Class:` header captured from clipboard text.
    pub item_class: Option<String>,
}

/// Canonical lowercase currency name from Trade2 / PoE2 shorthand or full display text.
pub fn normalize_currency(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim()
        .trim_start_matches(['×', 'x', 'X', '*'])
        .trim()
        .trim_end_matches(['.', ',', ';', ')'])
        .trim()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    let canon = match cleaned.as_str() {
        "div" | "divs" | "divine" | "divines" | "divine orb" | "divine orbs" | "d" => "divine",
        "c" | "chaos" | "chaos orb" | "chaos orbs" => "chaos",
        "ex" | "exa" | "exalt" | "exalts" | "exalted" | "exalted orb" | "exalted orbs" => "exalted",
        "mirror" | "mirrors" | "mirror of kalandra" => "mirror",
        "annul" | "annuls" | "orb of annulment" | "annulment" | "annulment orb" => "annul",
        "vaal" | "vaal orb" | "vaal orbs" => "vaal",
        "alch" | "alchemy" | "orb of alchemy" => "alchemy",
        "regal" | "regal orb" | "regal orbs" => "regal",
        "chance" | "orb of chance" => "chance",
        "transmute" | "orb of transmutation" => "transmute",
        "aug" | "orb of augmentation" => "augment",
        "gcp" | "gemcutter" | "gemcutter's prism" => "gcp",
        other => {
            if other.contains("divine") {
                "divine"
            } else if other.contains("chaos") {
                "chaos"
            } else if other.contains("exalt") {
                "exalted"
            } else if other.contains("mirror") {
                "mirror"
            } else if other.contains("annul") {
                "annul"
            } else if other.contains("vaal") {
                "vaal"
            } else if other.contains("regal") {
                "regal"
            } else {
                return None;
            }
        }
    };
    Some(canon.to_owned())
}

/// Parse `<amount> [×|x] <currency>` from a line or fragment.
pub fn parse_price_fragment(s: &str) -> Option<(f64, String)> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let t = t
        .strip_prefix("Note:")
        .or_else(|| t.strip_prefix("Exact Price:"))
        .or_else(|| t.strip_prefix("Asking Price:"))
        .or_else(|| t.strip_prefix("Current Offer:"))
        .or_else(|| t.strip_prefix("Instant Buyout:"))
        .or_else(|| t.strip_prefix("Buyout:"))
        .or_else(|| t.strip_prefix("Price:"))
        .unwrap_or(t)
        .trim();
    let t = t
        .strip_prefix("~b/o")
        .or_else(|| t.strip_prefix("~price"))
        .unwrap_or(t)
        .trim();
    if t.is_empty() {
        return None;
    }
    // Extract leading numeric token (allowing fractions like `1/2` or decimals `2.5`).
    let mut num_end = 0;
    let bytes = t.as_bytes();
    while num_end < bytes.len() && (bytes[num_end].is_ascii_digit() || matches!(bytes[num_end], b'.' | b'/')) {
        num_end += 1;
    }
    if num_end == 0 {
        return None;
    }
    let num_str = &t[..num_end];
    let amount = if let Some((a, b)) = num_str.split_once('/') {
        let a: f64 = a.parse().ok()?;
        let b: f64 = b.parse().ok()?;
        if b == 0.0 {
            return None;
        }
        a / b
    } else {
        num_str.parse::<f64>().ok()?
    };
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let rest = t[num_end..].trim();
    // Avoid misparsing compact mod numbers like `+45%` or `120 to maximum Life`.
    if rest.starts_with('%') || rest.starts_with("to ") {
        return None;
    }
    let currency = normalize_currency(rest)?;
    Some((amount, currency))
}

/// Strip seller rune lines (`ModSection::Rune`), `Bonded:` lines, and `Rune:` socket refs from
/// PoB item text, rebuilding clean canonical PoB text.
pub fn strip_seller_runes(pob_raw: &str) -> String {
    let mut item = itemtext::parse(0, pob_raw);
    let had_runes = !item.runes.is_empty()
        || item.mods.iter().any(|m| m.section == ModSection::Rune || m.bonded);
    if !had_runes {
        return pob_raw.to_owned();
    }
    item.runes.clear();
    item.mods.retain(|m| m.section != ModSection::Rune && !m.bonded);
    item.raw = None;
    itemtext::build(&item)
}

/// Apply the player's currently equipped runes (up to the candidate's socket count) and Amulet
/// anoint (when uncorrupted and candidate lacks its own anoint) onto a candidate item's PoB raw
/// text. Returns `(updated_pob_raw, applied_runes, applied_anoint)`.
pub fn apply_player_augments(
    pob_raw: &str,
    equipped: &Item,
    slot: &str,
) -> (String, Vec<String>, Option<String>) {
    let mut cand = itemtext::parse(0, pob_raw);
    let mut applied_runes = Vec::new();
    let mut applied_anoint = None;

    // 1. Carry over equipped runes into open candidate rune sockets.
    let eq_runes: Vec<String> = equipped
        .runes
        .iter()
        .map(|r| r.name.trim())
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("None"))
        .map(str::to_owned)
        .collect();
    if !eq_runes.is_empty() {
        let cap = if cand.rune_sockets > 0 {
            cand.rune_sockets as usize
        } else if !cand.flags.corrupted && equipped.rune_sockets > 0 {
            // Trade2 copy-paste occasionally omits `Sockets:` on uncorrupted items; mirror
            // normal socket capacity from the equipped piece when absent.
            cand.rune_sockets = equipped.rune_sockets;
            equipped.rune_sockets as usize
        } else {
            0
        };
        for name in eq_runes.into_iter().take(cap) {
            cand.runes.push(RuneRef { name: name.clone(), res: Default::default() });
            applied_runes.push(name);
        }
    }

    // 2. Carry over equipped Amulet anoint when replacing Amulet with an uncorrupted, unanointed item.
    if slot.eq_ignore_ascii_case("Amulet") && !cand.flags.corrupted {
        let cand_has_anoint = cand.mods.iter().any(|m| {
            m.section == ModSection::Enchant && m.text.trim_start().starts_with("Allocates ")
        });
        if !cand_has_anoint {
            if let Some(anoint_line) = equipped.mods.iter().find(|m| {
                m.section == ModSection::Enchant && m.text.trim_start().starts_with("Allocates ")
            }) {
                cand.mods.insert(0, ModLine::new(ModSection::Enchant, anoint_line.text.clone()));
                applied_anoint = Some(anoint_line.text.clone());
            }
        }
    }

    if applied_runes.is_empty() && applied_anoint.is_none() {
        (pob_raw.to_owned(), applied_runes, applied_anoint)
    } else {
        cand.raw = None;
        (itemtext::build(&cand), applied_runes, applied_anoint)
    }
}

/// Parse either stacked `Ctrl+C` / PoB item blocks OR a `Ctrl+A, Ctrl+C` PoE2 Trade2 search
/// results page into structured [`ParsedListing`] entries.
pub fn parse_listings(input: &str, opts: ListingParseOptions) -> Vec<ParsedListing> {
    let text = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let has_rarity_headers = text
        .lines()
        .any(|l| l.trim().starts_with("Rarity:") || l.trim().starts_with("Item Class:"));
    let raw_entries = if has_rarity_headers {
        parse_stacked_blocks(text)
    } else {
        parse_trade2_page(text)
    };
    let mut out = Vec::with_capacity(raw_entries.len());
    for (idx, entry) in raw_entries.into_iter().enumerate() {
        let pob_raw = if opts.strip_seller_runes {
            strip_seller_runes(&entry.pob_raw)
        } else {
            entry.pob_raw
        };
        let item = itemtext::parse((idx + 1) as u32, &pob_raw);
        if item.base_name.trim().is_empty() {
            continue;
        }
        out.push(ParsedListing {
            index: out.len() + 1,
            price: entry.price,
            currency: entry.currency,
            seller: entry.seller,
            pob_raw,
            item,
            item_class: entry.item_class,
        });
    }
    out
}

struct RawListing {
    price: Option<f64>,
    currency: Option<String>,
    seller: Option<String>,
    pob_raw: String,
    item_class: Option<String>,
}

/// Split stacked `Ctrl+C` / `Ctrl+Alt+C` / PoB item blocks.
fn parse_stacked_blocks(text: &str) -> Vec<RawListing> {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut cur_has_rarity = false;
    let mut cur_has_body = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Custom block dividers (`===`, `---` not 8-dash clipboard separator `--------`).
        if line != clipboard::SEPARATOR
            && line.len() >= 3
            && (line.chars().all(|c| c == '=') || line.chars().all(|c| c == '-'))
        {
            if cur_has_rarity {
                blocks.push(std::mem::take(&mut cur));
                cur_has_rarity = false;
                cur_has_body = false;
            }
            continue;
        }
        if line.starts_with("Item Class:") {
            if cur_has_rarity || cur_has_body {
                blocks.push(std::mem::take(&mut cur));
                cur_has_rarity = false;
                cur_has_body = false;
            }
            cur.push(line);
            continue;
        }
        if line.starts_with("Rarity:") {
            if cur_has_rarity {
                blocks.push(std::mem::take(&mut cur));
                cur_has_body = false;
            }
            cur_has_rarity = true;
            cur.push(line);
            continue;
        }
        if line == clipboard::SEPARATOR || line.starts_with("Implicits:") {
            cur_has_body = true;
        }
        cur.push(line);
    }
    if cur_has_rarity {
        blocks.push(cur);
    }

    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        let mut price: Option<f64> = None;
        let mut currency: Option<String> = None;
        let mut seller: Option<String> = None;
        let mut item_class: Option<String> = None;
        let mut item_lines: Vec<&str> = Vec::new();
        let mut expect_price_next = false;

        for &line in &block {
            if let Some(cls) = line.strip_prefix("Item Class:") {
                item_class = Some(cls.trim().to_owned());
                item_lines.push(line);
                continue;
            }
            if let Some(ign) = line.strip_prefix("IGN:") {
                seller = Some(ign.trim().to_owned());
                continue;
            }
            if is_trade_action_line(line) {
                continue;
            }
            if is_price_label_only(line) {
                expect_price_next = true;
                continue;
            }
            if expect_price_next {
                expect_price_next = false;
                if let Some((p, c)) = parse_price_fragment(line) {
                    price = Some(p);
                    currency = Some(c);
                    continue;
                }
            }
            if line.starts_with("Note:")
                || line.starts_with("Exact Price:")
                || line.starts_with("Asking Price:")
                || line.starts_with("Current Offer:")
                || line.starts_with("Instant Buyout:")
                || line.starts_with("Buyout:")
                || line.starts_with("Price:")
            {
                if let Some((p, c)) = parse_price_fragment(line) {
                    price = Some(p);
                    currency = Some(c);
                }
                if !line.starts_with("Note:") {
                    continue;
                }
            } else if price.is_none() && (line.contains('×') || is_standalone_price_line(line)) {
                if let Some((p, c)) = parse_price_fragment(line) {
                    price = Some(p);
                    currency = Some(c);
                    continue;
                }
            }
            item_lines.push(line);
        }

        let joined = item_lines.join("\n");
        let pob_raw = if clipboard::is_clipboard(&joined) {
            clipboard::to_pob(&joined)
        } else {
            itemtext::normalise(&joined)
        };
        if !pob_raw.is_empty() {
            out.push(RawListing { price, currency, seller, pob_raw, item_class });
        }
    }
    out
}

fn is_price_label_only(line: &str) -> bool {
    matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "exact price:"
            | "exact price"
            | "asking price:"
            | "asking price"
            | "current offer:"
            | "current offer"
            | "instant buyout:"
            | "instant buyout"
            | "fixed price:"
            | "negotiable price:"
            | "price:"
    )
}

fn is_standalone_price_line(line: &str) -> bool {
    let l = line.trim();
    // Matches `5 div`, `120 chaos`, `2.5 Divine Orb`, `40 × Exalted Orb` without matching mod lines.
    if l.starts_with('+') || l.starts_with('-') || l.len() > 36 {
        return false;
    }
    parse_price_fragment(l).is_some()
}

fn is_trade_action_line(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "whisper"
            | "direct whisper"
            | "travel to hideout"
            | "copy item"
            | "copy"
            | "pm"
            | "ignore player"
            | "filter by item stats"
            | "online"
            | "afk"
            | "dnd"
            | "verified"
            | "in-person trade"
            | "merchant"
            | "save"
            | "hide"
            | "show"
            | "load more"
    ) || lower.starts_with("listed ")
        || lower.starts_with("weighted sum:")
        || lower.starts_with("sum:")
        || lower.starts_with("showing ")
        || lower.ends_with(" results matched")
        || lower.ends_with(" result matched")
}

/// True for Trade2 tier / affix metadata badges (`P1`, `S2`, `implicit`, `explicit`, `pseudo`, `[40-60]`).
fn is_trade2_badge(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    // Tier badges: P1..P9, S1..S9, P10..
    let bytes = t.as_bytes();
    if bytes.len() >= 2
        && bytes.len() <= 3
        && matches!(bytes[0], b'P' | b'S' | b'p' | b's')
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    // Bracketed roll ranges on separate line: `[60-80]`, `[12–18]`
    if t.starts_with('[') && t.ends_with(']') {
        return true;
    }
    matches!(
        t.to_ascii_lowercase().as_str(),
        "explicit"
            | "implicit"
            | "enchant"
            | "rune"
            | "fractured"
            | "desecrated"
            | "crafted"
            | "pseudo"
            | "prefix"
            | "suffix"
            | "prefix modifier"
            | "suffix modifier"
            | "unidentified"
            | "split"
    )
}

/// True for Trade2 search page header/filter chrome before actual listings start.
fn is_trade2_chrome(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "search listed items"
            | "about"
            | "settings"
            | "bulk item exchange"
            | "clear"
            | "search"
            | "type filters"
            | "equipment filters"
            | "requirement filters"
            | "endgame filters"
            | "miscellaneous"
            | "trade filters"
            | "stat filters"
            | "show filters"
            | "hide filters"
            | "sort by"
            | "live search"
            | "activate live search"
    ) || lower.starts_with("showing ")
        || lower.contains("results matched")
        || lower.contains("path of exile 2 trade")
}

/// Parse a `Ctrl+A, Ctrl+C` PoE2 Trade2 web search results page into listings.
fn parse_trade2_page(text: &str) -> Vec<RawListing> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // Skip leading page chrome up to the last "Showing ... results" / "results matched" line if any.
    let start = lines
        .iter()
        .rposition(|l| {
            let low = l.to_ascii_lowercase();
            low.starts_with("showing ") && low.contains("result")
        })
        .map(|i| i + 1)
        .unwrap_or(0);

    let mut cards: Vec<Vec<&str>> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut in_footer = false;
    let mut saw_price_in_card = false;

    for &line in &lines[start..] {
        if is_trade2_chrome(line) {
            if saw_price_in_card && !cur.is_empty() {
                cards.push(std::mem::take(&mut cur));
                in_footer = false;
                saw_price_in_card = false;
            }
            continue;
        }
        let is_footer_line = is_price_label_only(line)
            || is_trade_action_line(line)
            || line.starts_with("IGN:")
            || line.starts_with("Note:")
            || line.starts_with("Exact Price:")
            || line.starts_with("Asking Price:")
            || line.starts_with("Current Offer:")
            || line.starts_with("Instant Buyout:")
            || line.contains('×')
            || (in_footer && parse_price_fragment(line).is_some());

        if is_footer_line {
            in_footer = true;
            if is_price_label_only(line) || parse_price_fragment(line).is_some() {
                saw_price_in_card = true;
            }
            cur.push(line);
        } else {
            if in_footer && saw_price_in_card && !cur.is_empty() {
                cards.push(std::mem::take(&mut cur));
                in_footer = false;
                saw_price_in_card = false;
            }
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        cards.push(cur);
    }

    let mut out = Vec::new();
    for card in cards {
        if let Some(listing) = parse_trade2_card(&card) {
            out.push(listing);
        }
    }
    out
}

/// Convert one segmented Trade2 search result card into a [`RawListing`].
fn parse_trade2_card(lines: &[&str]) -> Option<RawListing> {
    let mut price: Option<f64> = None;
    let mut currency: Option<String> = None;
    let mut seller: Option<String> = None;
    let mut expect_price_next = false;

    let mut body: Vec<&str> = Vec::new();
    for &line in lines {
        if let Some(ign) = line.strip_prefix("IGN:") {
            seller = Some(ign.trim().to_owned());
            continue;
        }
        if is_price_label_only(line) {
            expect_price_next = true;
            continue;
        }
        if expect_price_next {
            expect_price_next = false;
            if let Some((p, c)) = parse_price_fragment(line) {
                price = Some(p);
                currency = Some(c);
                continue;
            }
        }
        if line.starts_with("Exact Price:")
            || line.starts_with("Asking Price:")
            || line.starts_with("Current Offer:")
            || line.starts_with("Instant Buyout:")
            || line.starts_with("Note:")
            || line.contains('×')
        {
            if let Some((p, c)) = parse_price_fragment(line) {
                price = Some(p);
                currency = Some(c);
                continue;
            }
        }
        if is_trade_action_line(line) {
            continue;
        }
        body.push(line);
    }

    if body.len() < 2 {
        return None;
    }

    // Locate the first property / header line (`Item Level:`, `Quality:`, `Requires`, `Armour:`, ...).
    let is_prop_line = |l: &str| {
        l.starts_with("Item Level:")
            || l.starts_with("Quality:")
            || l.starts_with("Sockets:")
            || l.starts_with("Requires")
            || l.starts_with("Level:")
            || l.starts_with("Str:")
            || l.starts_with("Dex:")
            || l.starts_with("Int:")
            || l.starts_with("Armour:")
            || l.starts_with("Evasion")
            || l.starts_with("Energy Shield:")
            || l.starts_with("Spirit:")
            || l.starts_with("Block chance:")
            || l.starts_with("Physical Damage:")
            || l.starts_with("Elemental Damage:")
            || l.starts_with("Chaos Damage:")
            || l.starts_with("Critical Hit Chance:")
            || l.starts_with("Attacks per Second:")
            || l.starts_with("Weapon Range:")
            || l.starts_with("Reload Time:")
            || l.starts_with("Charm Slots:")
            || l.starts_with("Radius:")
            || l.starts_with("Limited to:")
    };

    // Strip any leading non-item lines above the 1-2 title/base lines preceding the first property.
    let first_prop = body.iter().position(|l| is_prop_line(l));
    let name_start = match first_prop {
        Some(p) if p >= 2 => p - 2,
        Some(_) => 0,
        None => 0,
    };
    let name_end = first_prop.unwrap_or_else(|| body.len().min(2));
    let name_lines: Vec<&str> = body[name_start..name_end]
        .iter()
        .copied()
        .filter(|l| !is_trade2_badge(l))
        .collect();
    if name_lines.is_empty() {
        return None;
    }

    let mut headers: Vec<String> = Vec::new();
    let mut quality: Option<u32> = None;
    let mut level_req: Option<u32> = None;
    let mut implicits: Vec<String> = Vec::new();
    let mut enchants: Vec<String> = Vec::new();
    let mut runes: Vec<String> = Vec::new();
    let mut explicits: Vec<String> = Vec::new();
    let mut flags: Vec<&str> = Vec::new();

    let mut pending_tag: Option<&'static str> = None;
    for &line in &body[name_end..] {
        if matches!(line, "Corrupted" | "Twice Corrupted" | "Sanctified" | "Mirrored") {
            flags.push(line);
            continue;
        }
        let lower = line.to_ascii_lowercase();
        match lower.as_str() {
            "implicit" => {
                pending_tag = Some("implicit");
                continue;
            }
            "enchant" => {
                pending_tag = Some("enchant");
                continue;
            }
            "rune" => {
                pending_tag = Some("rune");
                continue;
            }
            "fractured" => {
                pending_tag = Some("fractured");
                continue;
            }
            "desecrated" => {
                pending_tag = Some("desecrated");
                continue;
            }
            "crafted" => {
                pending_tag = Some("crafted");
                continue;
            }
            _ => {}
        }
        if is_trade2_badge(line) {
            continue;
        }
        if is_prop_line(line) {
            if let Some(v) = line.strip_prefix("Quality:") {
                quality = itemtext::leading_u32(v.trim());
            } else if let Some(v) = line.strip_prefix("Item Level:") {
                if let Some(n) = itemtext::leading_u32(v.trim()) {
                    headers.push(format!("Item Level: {n}"));
                }
            } else if let Some(v) = line.strip_prefix("Sockets:") {
                headers.push(format!("Sockets: {}", v.trim()));
            } else if let Some(v) = line.strip_prefix("Charm Slots:") {
                headers.push(format!("Charm Slots: {}", v.trim()));
            } else if let Some(v) = line.strip_prefix("Radius:") {
                headers.push(format!("Radius: {}", v.trim()));
            } else if let Some(v) = line.strip_prefix("Limited to:") {
                headers.push(format!("Limited to: {}", v.trim()));
            } else if let Some(v) = line.strip_prefix("Requires") {
                let v = v.trim_start_matches(':').trim();
                if let Some(lvl) = v
                    .split(',')
                    .find_map(|p| p.trim().strip_prefix("Level "))
                    .and_then(itemtext::leading_u32)
                {
                    level_req = Some(lvl);
                }
            }
            continue;
        }
        // Mod line: strip trailing `[min-max]` or `(min-max)` roll annotations & detect `(tag)`.
        let cleaned = strip_trade2_mod_annotations(line);
        if cleaned.is_empty() {
            continue;
        }
        let (tag, mod_text) = extract_trailing_tag(&cleaned);
        let eff_tag = tag.or(pending_tag.take());
        match eff_tag {
            Some("rune") => runes.push(format!("{{rune}}{mod_text}")),
            Some("enchant") => enchants.push(format!("{{enchant}}{mod_text}")),
            Some("implicit") => implicits.push(mod_text.to_owned()),
            Some("fractured") => explicits.push(format!("{{fractured}}{mod_text}")),
            Some("desecrated") => explicits.push(format!("{{desecrated}}{mod_text}")),
            Some("crafted") => explicits.push(format!("{{crafted}}{mod_text}")),
            _ => explicits.push(mod_text.to_owned()),
        }
    }

    if implicits.is_empty() && enchants.is_empty() && runes.is_empty() && explicits.is_empty() && headers.is_empty() {
        return None;
    }

    let rarity = if name_lines.len() >= 2 { Rarity::Rare } else { Rarity::Magic };
    let mut out = vec![format!("Rarity: {}", rarity.as_str())];
    for nl in &name_lines {
        out.push((*nl).to_owned());
    }
    if let Some(q) = quality {
        out.push(format!("Quality: {q}"));
    }
    out.extend(headers);
    if let Some(l) = level_req {
        out.push(format!("LevelReq: {l}"));
    }
    let imp_count = runes.len() + enchants.len() + implicits.len();
    out.push(format!("Implicits: {imp_count}"));
    out.extend(runes);
    out.extend(enchants);
    out.extend(implicits);
    out.extend(explicits);
    for f in ["Mirrored", "Sanctified", "Twice Corrupted", "Corrupted"] {
        if flags.contains(&f) && !(f == "Corrupted" && flags.contains(&"Twice Corrupted")) {
            out.push(f.to_owned());
        }
    }

    Some(RawListing {
        price,
        currency,
        seller,
        pob_raw: out.join("\n"),
        item_class: None,
    })
}

/// Remove Trade2 inline bracketed roll ranges `[60-85]` and tier suffixes (`P1`, `S1`) from a mod line.
fn strip_trade2_mod_annotations(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '[' {
            let mut inner = String::new();
            for nc in chars.by_ref() {
                if nc == ']' {
                    break;
                }
                inner.push(nc);
            }
            // Drop numeric range annotations like `[60-85]` or `[12–18]`.
            if !inner.chars().any(|x| x.is_ascii_alphabetic()) {
                continue;
            }
            // Keep markup display text `[Tag|Display]` -> `Display`.
            if let Some((_, disp)) = inner.split_once('|') {
                out.push_str(disp);
            } else {
                out.push_str(&inner);
            }
        } else {
            out.push(c);
        }
    }
    let trimmed = out.trim();
    // Strip trailing ` — Unscalable Value` if present.
    trimmed.split(" \u{2014} ").next().unwrap_or(trimmed).trim().to_owned()
}

fn extract_trailing_tag(line: &str) -> (Option<&'static str>, &str) {
    let t = line.trim();
    for (suffix, tag) in [
        ("(rune)", "rune"),
        ("(enchant)", "enchant"),
        ("(implicit)", "implicit"),
        ("(fractured)", "fractured"),
        ("(desecrated)", "desecrated"),
        ("(crafted)", "crafted"),
    ] {
        if let Some(rest) = t.strip_suffix(suffix) {
            return (Some(tag), rest.trim_end());
        }
    }
    (None, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_common_poe2_currencies() {
        assert_eq!(parse_price_fragment("Exact Price: 4 × Divine Orb"), Some((4.0, "divine".into())));
        assert_eq!(parse_price_fragment("Note: ~b/o 45 chaos"), Some((45.0, "chaos".into())));
        assert_eq!(parse_price_fragment("2.5 div"), Some((2.5, "divine".into())));
        assert_eq!(parse_price_fragment("120 Exalted Orbs"), Some((120.0, "exalted".into())));
        assert_eq!(parse_price_fragment("1/2 divine"), Some((0.5, "divine".into())));
        assert_eq!(parse_price_fragment("+45% to Fire Resistance"), None);
    }

    #[test]
    fn parses_stacked_clipboard_blocks_and_strips_seller_runes() {
        let input = r#"Item Class: Helmets
Rarity: Rare
Doom Crown
Kamasan Tiara
--------
Quality: +20% (augmented)
Energy Shield: 350 (augmented)
Sockets: S S
--------
Item Level: 82
--------
+18% to Fire Resistance (rune)
Bonded: 10% increased Effect of Auras (rune)
--------
+80 to maximum Energy Shield
100% increased Energy Shield
+2 to Level of all Minion Skills
--------
Note: ~b/o 5 divine

Item Class: Helmets
Rarity: Rare
Brimstone Veil
Kamasan Tiara
--------
Sockets: S
--------
Item Level: 80
--------
+60 to maximum Energy Shield
+30% to Cold Resistance
--------
Note: ~price 40 chaos
"#;
        let list = parse_listings(input, ListingParseOptions::default());
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].price, Some(5.0));
        assert_eq!(list[0].currency.as_deref(), Some("divine"));
        assert_eq!(list[0].item.title.as_deref(), Some("Doom Crown"));
        assert_eq!(list[0].item.base_name, "Kamasan Tiara");
        assert!(
            !list[0].pob_raw.contains("Bonded:") && !list[0].pob_raw.contains("{rune}"),
            "seller runes and Bonded lines must be stripped: {}",
            list[0].pob_raw
        );
        assert_eq!(list[1].price, Some(40.0));
        assert_eq!(list[1].currency.as_deref(), Some("chaos"));
        assert_eq!(list[1].item.rune_sockets, 1);
    }

    #[test]
    fn parses_trade2_ctrl_a_results_page() {
        let page = r#"Path of Exile 2 Trade
Search Listed Items
Showing 2 results

Viper Brow
Kamasan Tiara
Quality: +20%
Energy Shield: 342
Sockets: S S
Requires Level 75, 134 Int
Item Level: 82
+18% to Cold Resistance (rune)
Bonded: +15 to Spirit (rune)
+84 to maximum Energy Shield [70-90]
P1
112% increased Energy Shield
+2 to Level of all Minion Skills
+38% to Fire Resistance
Exact Price:
4 × Divine Orb
IGN: TradeSellerOne
Listed 2 hours ago
Direct Whisper

Dread Hood
Kamasan Tiara
Item Level: 80
+65 to maximum Energy Shield
+35% to Lightning Resistance
Asking Price:
50 × Chaos Orb
Online
Whisper
"#;
        let list = parse_listings(page, ListingParseOptions::default());
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].item.title.as_deref(), Some("Viper Brow"));
        assert_eq!(list[0].item.base_name, "Kamasan Tiara");
        assert_eq!(list[0].price, Some(4.0));
        assert_eq!(list[0].currency.as_deref(), Some("divine"));
        assert_eq!(list[0].seller.as_deref(), Some("TradeSellerOne"));
        assert!(!list[0].pob_raw.contains("Bonded:"));
        assert!(list[0].pob_raw.contains("+84 to maximum Energy Shield"));
        assert!(list[0].pob_raw.contains("+2 to Level of all Minion Skills"));

        assert_eq!(list[1].item.title.as_deref(), Some("Dread Hood"));
        assert_eq!(list[1].price, Some(50.0));
        assert_eq!(list[1].currency.as_deref(), Some("chaos"));
    }

    #[test]
    fn applies_player_runes_capped_to_sockets_and_amulet_anoint() {
        let eq_helm = itemtext::parse(
            1,
            "Rarity: RARE\nMy Helm\nKamasan Tiara\nSockets: S S\nRune: Greater Iron Rune\nRune: Iron Rune\nImplicits: 0\n+50 to maximum Energy Shield",
        );
        let cand_1s = "Rarity: RARE\nOne Socket\nKamasan Tiara\nSockets: S\nImplicits: 0\n+90 to maximum Energy Shield";
        let (updated, runes, anoint) = apply_player_augments(cand_1s, &eq_helm, "Helmet");
        assert_eq!(runes, vec!["Greater Iron Rune".to_string()]);
        assert_eq!(anoint, None);
        assert!(updated.contains("Rune: Greater Iron Rune"));
        assert!(!updated.contains("Rune: Iron Rune"));

        let eq_amulet = itemtext::parse(
            2,
            "Rarity: RARE\nMy Amulet\nGold Amulet\nImplicits: 1\n{enchant}Allocates Inspiring Leader\n+30 to Spirit",
        );
        let cand_amulet = "Rarity: RARE\nNew Amulet\nGold Amulet\nImplicits: 0\n+50 to Spirit";
        let (updated_am, _, anoint_am) = apply_player_augments(cand_amulet, &eq_amulet, "Amulet");
        assert_eq!(anoint_am.as_deref(), Some("Allocates Inspiring Leader"));
        assert!(updated_am.contains("{enchant}Allocates Inspiring Leader"));

        // Corrupted amulet must NOT receive player's anoint.
        let cand_corrupted = "Rarity: RARE\nCorrupted Amulet\nGold Amulet\nImplicits: 0\n+50 to Spirit\nCorrupted";
        let (_, _, anoint_corr) = apply_player_augments(cand_corrupted, &eq_amulet, "Amulet");
        assert_eq!(anoint_corr, None);
    }
}
