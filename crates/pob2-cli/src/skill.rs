//! Built-in portable `pob2 --skill [topic]` LLM grounding guide (zero pack load, instant stdout).
//!
//! Gives any external LLM (Claude Code, Codex, Cursor, Gemini CLI, ChatGPT, etc.) an
//! authoritative, zero-drift PoE2 1.0.1 contract and workflow manual straight from the `pob2`
//! binary itself — no separate prompt files or pack loading required.

use pob2_encyclopedia::Encyclopedia;

/// Canonical topic names supported by `pob2 --skill [topic]`.
pub const TOPICS: [&str; 5] = ["overview", "traps", "calc", "weights", "mcp"];

/// Concise, authoritative calculation & tool verification contract shared by
/// `pob2 --skill calc` and MCP resource `pob2://poe2-calc-contract`.
pub fn calc_contract_markdown() -> &'static str {
    "\
# pob2-core Calculation & Verification Contract (PoE2 1.0.1)

## Non-Negotiable Rules
1. **Never invent or eyeball numbers.** Every DPS, EHP, max-hit, Spirit, resistance, attribute, and upgrade delta MUST be computed through `pob2`.
2. **Minion builds — ALWAYS use `AllDPS` or `FullDPS`.** `CombinedDPS` is player-only and returns `0.0` on pure-minion builds (Spectres, Skeletons, Zombies, Squires).
3. **Always inspect `summary.checks` before trusting headline numbers:**
   - `zero_damage`: main skill or FullDPS group produced 0 damage (wrong `--main`, missing weapon/config, or unmet attribute/gem requirement).
   - `padding_flags`: unrealistic or inflated config flags active.
   - `unread_lines`: item/mod lines the parser could not interpret — inspect before claiming a build delta.
4. **Always use `pob2 weights` for Trade2 stat weights and links** — never hand-craft Trade2 stat filters or eyeball stat weights.
5. **Verify every mechanic/craft claim before recommending** via `pob2_check_traps` / `pob2 encyclopedia --check-trap \"<proposal>\"` (exit code `3` on trap).

## Core Calculation Commands
```bash
# 1. Full build summary (offence + minion + pools + defences + Spirit + checks)
pob2 summary BUILD.xml --pretty
pob2 summary BUILD.xml --main 1 --preset pinnacle --fulldps all --pretty

# 2. Exact hypothetical edits (passives, anoint, gear swap, config) with 5-dim scorecard
pob2 whatif BUILD.xml --anoint \"Notable Name\" --stat AllDPS,FullDPS,TotalEHP --scorecard --pretty
pob2 whatif BUILD.xml --replace-item \"Helmet=new_helm.txt\" --stat AllDPS,TotalEHP,SpiritUnreserved

# 3. Formula breakdown (player or minion actor; --tree for full modifier breakdown)
pob2 breakdown BUILD.xml AllDPS --actor minion --tree --pretty

# 4. PoE2 Realism Layer (4-profile survival: Red-Flash Slam, Pack Swarm, Sustained Boss, Chaos/DoT)
pob2 realism BUILD.xml --scenario single-boss --pretty

# 5. Auto-Combo / APL rotation evaluator
pob2 combo BUILD.xml --window 30 --pretty
```

## Notes
- `BUILD` accepts PoB2 XML, PoB2 share codes, GGG character JSON, `.build` planner JSON, or `-` for stdin.
- Attach Knight Squire gear via `--squire-gear squire.json` (`squire-gear/1` format).
- `summary.player.LootRarity` (IIR%) and `summary.minion.EffectiveMovementSpeedMod` are emitted natively.
"
}

/// Render the markdown guide for `pob2 --skill [topic]`.
///
/// Returns `Err` with the supported topic list on an unknown topic.
pub fn render_topic(topic: &str) -> Result<String, String> {
    let norm = topic.trim().to_ascii_lowercase();
    match norm.as_str() {
        "" | "overview" => Ok(render_overview()),
        "traps" | "poe1-diffs" | "poe1" => Ok(Encyclopedia::builtin().render_ground_truth_markdown()),
        "calc" | "calculate" => Ok(calc_contract_markdown().to_owned()),
        "weights" | "trade" | "optimize" => Ok(render_weights()),
        "mcp" | "serve" => Ok(render_mcp()),
        other => Err(format!(
            "unknown --skill topic {other:?} (supported: overview, traps [alias: poe1-diffs], calc, weights, mcp)"
        )),
    }
}

fn render_overview() -> String {
    let enc = Encyclopedia::builtin();
    let poe1_count = enc.entries().iter().filter(|e| e.status == pob2_encyclopedia::Status::PoE1Only).count();
    let redesigned_count = enc.entries().iter().filter(|e| e.status == pob2_encyclopedia::Status::Redesigned).count();
    let claim_count: usize = enc.entries().iter().map(|e| e.traps.len()).sum();

    format!(
        "\
# pob2-core LLM Grounding Skill — Path of Exile 2 ({patch})

> Offline, deterministic PoE2 {patch} calculation engine & anti-hallucination oracle (verified {verified}; {entries} catalog entries, {poe1_count} PoE1-only removals, {redesigned_count} redesigned mechanics, {claim_count} trap rules).

## Ground-Truth Contract (Read Before Answering Any PoE2 Question)
1. **NEVER fall back on PoE1 knowledge.** PoE2 {patch} removed Spell Suppression, Cluster Jewels, Passive Masteries, Bandits, Pantheon, Utility Flasks, Crafting Bench, Recombinator, 6-link Gear Sockets, Alt/Scour/Fusing/Chromatic/Regret/Bauble/Chisel Orbs, Enlighten/Empower/Enhance/Spell Echo/Multistrike/CWDT/Lifetap, Molten Shell/Steelskin/Immortal Call/Flame Dash/Frostblink, and Maps/Scarabs/Sextants/Eldritch Altars.
2. **Top Redesigned Mechanics (Do NOT apply PoE1 formulas):**
   - **Spirit (not Mana)** reserves persistent buffs, auras, heralds, and permanent minions.
   - **Chaos vs ES:** Chaos removes Energy Shield at **2x** rate (does NOT bypass ES; only Poison bypasses ES).
   - **Critical Damage Bonus:** Base is **+100%** (`200%` total, NOT PoE1's `150%`).
   - **Unified Block:** One stat for attacks & spells, **50%** base cap (up to `75%` via e.g. Turtle Charm).
   - **All-Hit Evasion:** Applies to attacks AND spells (no Acrobatics); Red-Flash boss slams are unevadable & unblockable.
   - **Armour:** Factor **10** (`Armour / (Armour + 10 * damage)`), not PoE1's factor 5.
   - **Conversion:** Final damage type ONLY (zero PoE1 double-dipping).
   - **Charges:** Endurance/Frenzy/Power Charges grant **0** baseline passive stats (spend via skills or Charge Regulation).
   - **Essences & Desecration (1.0.1):** ALL Essences stamp `{{ Crafted }}` (1/1 cap); Greater Essences are Magic->Rare ONLY; Perfect Essences cannot remove Fractured mods; Lord Omens work ONLY on Preserved/Ancient Jawbones & Collarbones (never Ribs/Craniums/Gnawed); Fracturing Orb requires `>= 4` non-desecrated explicits.
   - **Granted Skills:** Passive- and item-granted skills (`Summon Squire`, Standards, `Malice`, `Enduring Legacy`, etc.) are FREE of the 9-gem cap, CANNOT take Gemcutter's Prisms (`Q0`), CANNOT Vaal to L21, and CANNOT roll on `Prism of Belief`.
3. **Verify before recommending:**
   - Trap-check claims: `pob2 encyclopedia --check-trap \"<draft advice>\"` (exit `3` if a trap is found) or MCP `pob2_check_traps`.
   - Search live pack objects: `pob2 search \"<term>\" --in all` (auto-injects `poe1_traps` when querying PoE1-only terms).
   - Calculate exact deltas: `pob2 summary`, `pob2 whatif`, `pob2 weights`, `pob2 audit-gear`, `pob2 optimize` (use `AllDPS`/`FullDPS` on minion builds, NEVER `CombinedDPS`).

## Quick Setup & Sub-Topics
- Connect via native MCP stdio server: `pob2 serve --mcp --print-config`
- Read deeper skill topics (zero pack load, instant):
  - `pob2 --skill traps` (alias `poe1-diffs`) — Full auto-generated PoE2 {patch} vs PoE1 cheat sheet
  - `pob2 --skill calc` — Build evaluation, `summary.checks`, `whatif`, `breakdown`, `realism`, `combo`
  - `pob2 --skill weights` — Trade2 weighted sums, `rank-listings`, `audit-gear`, `upgrade`, `optimize`, `sockets`
  - `pob2 --skill mcp` — MCP setup, 11 core tools, 3 resources (`pob2://...`), 2 prompts, verification loop
",
        patch = enc.patch(),
        verified = enc.verified(),
        entries = enc.entries().len(),
    )
}

fn render_weights() -> String {
    "\
# pob2-core Gear Weights, Trade2 Ranking & Optimization Guide (PoE2 1.0.1)

## Rules
- **NEVER hand-craft Trade2 stat filters or eyeball stat weights.** Always compute character-specific marginal weights via `pob2 weights`.
- **Minion builds:** Always pass `--stat AllDPS` or `--stat FullDPS` (never `CombinedDPS`).
- `pob2 weights` supports every PoE2 1.0.1 equippable slot (armour, jewellery, weapons, shields/foci/bucklers/quivers, `jewel`/`sapphire`/`ruby`/`emerald`, and `squire-*`), plus `--slot all|gear|jewels|squire|<csv>` in a single snapshot.

## Commands
```bash
# 1. Character-specific marginal weights + sum_to_beat + linearity_check + Trade2 URL
pob2 weights BUILD.xml --slot amulet --currency relative --pretty
pob2 weights BUILD.xml --slot gear --mode balanced --currency divine --max-price 10 --pretty
pob2 weights BUILD.xml --unique \"Ventor's Gamble\" --pretty

# 2. Rank copied Trade2 listings / clipboard items with exact deltas & Pareto price_steps
pob2 rank-listings BUILD.xml --file listings.txt --slot ring --stat AllDPS --pretty

# 3. Single-snapshot weakest-slot gear audit & leave-one-mod-out dead-mod detection
pob2 audit-gear BUILD.xml --stat FullDPS --include-jewels --pretty

# 4. Support-gem link optimizer (Lineage/Spirit/Mana legal) & K-point subtree passive respec
pob2 optimize BUILD.xml --kind links --group 1 --stat FullDPS --no-lineage --pretty
pob2 optimize BUILD.xml --kind respec --points 4 --stat FullDPS --protect-qol --pretty

# 5. Targeted sweeps: anoints, supports, items, runes, config, passive Node Power, Jewel Sockets
pob2 upgrade BUILD.xml --kind anoint --stat AllDPS --limit 10 --pretty
pob2 upgrade BUILD.xml --kind support --group 1 --stat AllDPS --limit 10 --pretty
pob2 nodepower BUILD.xml --stat AllDPS --per-point --limit 15 --pretty
pob2 sockets BUILD.xml --radius large --max-hops 5 --limit 10 --pretty
```
"
    .to_owned()
}

fn render_mcp() -> String {
    "\
# pob2-core Native MCP Server Setup & Zero-Hallucination Workflow

## 1. Print Ready-to-Paste MCP Config (Claude Code, Codex, Cursor, Gemini CLI, Claude Desktop)
```bash
pob2 serve --mcp --print-config
```
Runs a warm in-memory Data Pack over JSON-RPC 2.0 stdio with zero `.pack` reload latency across calls.

## 2. Advertised Core Tools (11)
| Tool | Purpose |
|---|---|
| `pob2_check_traps` | Fast zero-IO PoE2 1.0.1 anti-hallucination check on draft advice or claims |
| `pob2_encyclopedia` | Offline PoE2 1.0.1 mechanics search, topic lookup, and trap verification |
| `pob2_search` | Pack search (`nodes`, `gems`, `uniques`, `bases`, `runes`, `spectres`, `all`) with automatic `poe1_traps` injection |
| `pob2_summary` | Evaluate a build (offence, minion, pools, defences, Spirit, `summary.checks`) |
| `pob2_whatif` | Exact before/after/delta/pct for passive/item/anoint/config edits + 5-dim scorecard |
| `pob2_weights` | Character-specific marginal Trade2 stat weights, `sum_to_beat`, `--unique` spreads, URLs |
| `pob2_rank_listings` | Rank clipboard Trade2 listings with exact deltas & Pareto `price_steps` |
| `pob2_audit_gear` | Single-snapshot weakest-slot & dead-mod audit |
| `pob2_optimize` | Support link solver (`links`) & K-point passive respec (`respec`) |
| `pob2_upgrade` | Sweep anoint / support / item / rune / config upgrades |
| `pob2_module` | Progressive discovery (`action=\"list\"`) for `gem_table`, `rank_gems`, `nodepower`, `sockets`, `breakdown`, `realism`, `combo`, `inspect`, `groups`, `config_get`, `export` |

## 3. Native MCP Resources (`resources/list` + `resources/read`)
- `pob2://poe2-ground-truth` (`text/markdown`) — Auto-generated PoE2 1.0.1 vs PoE1 cheat sheet
- `pob2://poe2-traps` (`application/json`) — Structured index of every PoE1Only/Redesigned entry & TrapClaim
- `pob2://poe2-calc-contract` (`text/markdown`) — Calculation & tool verification contract

## 4. Native MCP Prompts (`prompts/list` + `prompts/get`)
- `poe2_verify_claim` (`claim`, required) — Step-by-step claim verification against PoE2 1.0.1 truth
- `poe2_build_review` (`build_path`, optional) — End-to-end zero-hallucination build audit workflow

## 5. Self-Verification Loop for Any LLM
1. Read `pob2://poe2-ground-truth` at session start if unsure of PoE2 vs PoE1 rules.
2. Compute every number via `pob2_summary` / `pob2_whatif` / `pob2_weights` / `pob2_optimize`.
3. Before sending advice to the user, run `pob2_check_traps` on your drafted recommendations; fix any flagged PoE1 or outdated 0.x/1.0.0 traps.
"
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_every_skill_topic_and_rejects_unknown() {
        for topic in ["", "overview", "traps", "poe1-diffs", "calc", "weights", "mcp"] {
            let md = render_topic(topic).unwrap_or_else(|e| panic!("topic {topic:?}: {e}"));
            assert!(md.starts_with("# "), "topic {topic:?} must start with markdown H1");
            assert!(md.len() > 400, "topic {topic:?} too short: {}", md.len());
        }
        assert!(render_topic("overview").unwrap().contains("PoE2"));
        assert!(render_topic("traps").unwrap().contains("PoE1-Only Removals"));
        assert!(render_topic("calc").unwrap().contains("AllDPS"));
        assert!(render_topic("weights").unwrap().contains("pob2 weights"));
        assert!(render_topic("mcp").unwrap().contains("pob2_check_traps"));
        assert!(render_topic("mcp").unwrap().contains("pob2://poe2-ground-truth"));
        assert!(render_topic("nonexistent").is_err());
    }
}
