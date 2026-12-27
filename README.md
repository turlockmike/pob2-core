# pob2-core

[![CI](https://github.com/turlockmike/pob2-core/actions/workflows/ci.yml/badge.svg)](https://github.com/turlockmike/pob2-core/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/turlockmike/pob2-core)](https://github.com/turlockmike/pob2-core/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)

A fast, standalone Path of Exile 2 (`1.0`+) build planner and calculation engine — **no Lua, no LuaJIT, no Python runtime, and no Path of Building installation required**.

---

## Download & Run Immediately (Windows — Zero Setup)

Just want to open the app and start planning builds without installing Rust or building anything?

1. Download **[pob2-windows-x86_64.zip](https://github.com/turlockmike/pob2-core/releases/download/pob-redux-v0.9.7/pob2-windows-x86_64.zip)** from [Releases (`pob-redux-v0.9.7`)](https://github.com/turlockmike/pob2-core/releases/tag/pob-redux-v0.9.7).
2. Unzip it anywhere.
3. Double-click **`pob-redux.exe`** for the full desktop UI — or run `pob2.exe ui` in a terminal for the lightweight browser UI.

Everything is already inside the zip (`pob-redux.exe`, `pob2.exe`, and a data pack).

> **`v0.9.7` is older than this source tree.** Its data pack predates client 1.0.1 and still lists crafting affixes from patch 0.5. Build from source for current data until a newer release is out.

---

## Getting the Data Pack (`packs/poe2-1_0.pack`)

> **What is a Data Pack?**
> PoE2 game data (passive tree, gems, skills, item bases, affixes, uniques, monsters and parser rules) in a single file, `packs/poe2-1_0.pack`. It is not checked into git.

- **Build it from your own Steam / Standalone PoE2 install (requires Rust; reads the game files, changes nothing):**
  ```bash
  cargo run --release -p pob2-ggpk -- build-pack
  ```

- **Or download it, with SHA-256 verification (requires Python 3.8+, stdlib only):**
  ```bash
  python3 tools/get-pack.py
  ```
  Exit code 3 means that no pack is published for this revision yet. Build it instead.

Only PoE2 1.0 is supported. Packs, builds and requests that name 0.x are refused with an error.

---

## Quick Usage

### Windows (PowerShell)

```powershell
# Launch the desktop UI (PoB Redux) or built-in browser UI
.\target\release\pob2.exe ui --redux
.\target\release\pob2.exe ui

# Calculate stats for the included sample character
.\target\release\pob2.exe summary fixtures\moonlaif.char.json --pretty

# Verify everything works end-to-end
.\target\release\pob2.exe --selftest

# Search offline PoE2 1.0 mechanics (works even without a pack)
.\target\release\pob2.exe encyclopedia search flammability
```

### macOS / Linux

```bash
# Launch the desktop UI (PoB Redux) or built-in browser UI
./target/release/pob2 ui --redux
./target/release/pob2 ui

# Calculate stats for the included sample character
./target/release/pob2 summary fixtures/moonlaif.char.json --pretty

# Verify everything works end-to-end
./target/release/pob2 --selftest

# Search offline PoE2 1.0 mechanics (works even without a pack)
./target/release/pob2 encyclopedia search flammability
```

To evaluate a shared build link (`pobb.in`, `poe.ninja/poe2/pob`, `maxroll.gg/poe2/pob`, `poe2db.tw/pob`, etc.) using the opt-in URL fetcher (Python 3.8+, stdlib only):

```bash
python3 tools/pob2-fetch.py https://pobb.in/<id> | ./target/release/pob2 summary - --pretty
```

---

## Zero-Hallucination LLM Grounding (MCP + `--skill`)

Connect any LLM or coding assistant (Claude Code, Codex, Cursor, Gemini CLI, Claude Desktop, ChatGPT) directly to `pob2-core` so it calculates exact PoE2 `1.0.1` numbers and never falls back on PoE1 training data:

- **Native MCP stdio server (warm in-memory Data Pack, 11 core tools + 3 resources + 2 prompts):**
  ```bash
  # Print ready-to-paste mcpServers JSON config
  pob2 serve --mcp --print-config
  ```
  Advertises `pob2_check_traps`, `pob2_encyclopedia`, `pob2_search` (with automatic `poe1_traps` injection), `pob2_summary`, `pob2_whatif`, `pob2_weights`, `pob2_rank_listings`, `pob2_audit_gear`, `pob2_optimize`, `pob2_upgrade`, and `pob2_module`, plus native MCP resources (`pob2://poe2-ground-truth`, `pob2://poe2-traps`, `pob2://poe2-calc-contract`) and prompts (`poe2_verify_claim`, `poe2_build_review`).
- **Built-in portable skill manual (zero pack load, instant stdout markdown):**
  ```bash
  pob2 --skill            # PoE2 1.0.1 Ground-Truth Contract & top PoE1->PoE2 traps
  pob2 --skill traps      # Full auto-generated PoE2 1.0.1 vs PoE1 cheat sheet
  pob2 --skill calc       # Calculation rules (AllDPS/FullDPS, summary.checks, whatif, realism)
  pob2 --skill weights    # Trade2 weights, rank-listings, audit-gear, optimize, sockets
  pob2 --skill mcp        # MCP setup, tools, resources, prompts, and verification loop
  ```
- **Other CLI / automation primitives:**
  - Full CLI reference: `pob2 --help`
  - Persistent JSON-RPC server (stdio / loopback HTTP / WebSocket): `pob2 serve --stdio`
  - Machine-readable wire schemas: `pob2 schema`
  - Pack discovery check: `pob2 pack which`
  - Trap-check a proposal (zero-pack, exit `3` on trap): `pob2 encyclopedia --check-trap "spell suppression"`

---

## Performance & Accuracy

- **Full-tree passive sweeps:** milliseconds for 3,270 nodes on 16 threads, measured before the move to 1.0 ([Performance Report](docs/PERFORMANCE.md)).
- **Oracle parity:** `494,859` values equal those of Path of Building 2 `0.28.1`, `85` differ for a reason registered in [divergences.json](docs/divergences.json), `0` differ without one. What that proves, what it does not, and which game text is not read yet: [Accuracy Report](docs/ACCURACY.md).
- **Architecture:** Pure offline Rust (`C1`), 0-ULP IEEE-754 determinism across OS/threads/WASM (`C2`), and structured provenance/diagnostics (`C3`) ([Architecture](docs/ARCHITECTURE.md)).

---

## Repository Layout

| Path | Purpose |
|---|---|
| [crates/](crates/) | 13 pure-Rust workspace crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-sdk`, `pob2-runtime`, `pob2-cli`, `pob2-wasm`, `pob2-pack`, `pob2-ggpk`, `pob2-parity`, `pob2-encyclopedia`) |
| [apps/pob-redux/](apps/pob-redux/README.md) | Opt-in Tauri 2 + Svelte 5 desktop UI powered by `pob2-core` (`pob2 ui --redux`) |
| [sdk/ts/](sdk/ts/) | Typed TypeScript/JavaScript client SDK (HTTP, WebSocket, and WASM transports) |
| [ui/](ui/) | Lightweight zero-dependency browser reference UI served by `pob2 ui` |
| [docs/](docs/ARCHITECTURE.md) | Architecture map, fresh benchmarks ([PERFORMANCE.md](docs/PERFORMANCE.md)), parity/coverage report ([ACCURACY.md](docs/ACCURACY.md)), and [divergences.json](docs/divergences.json) |
| [fixtures/](fixtures/) | Sample character builds, PoB2 oracle snapshots and the engine baseline |
| [packs/](packs/) | Data pack directory (`poe2-1_0.pack`, gitignored) |
| [tools/](tools/) | Stdlib Python helpers (`get-pack.py`, `pob2-fetch.py`), CI runner, and offline oracle capture scripts |

---

## Developing & Building from Source

Everything for contributors and source builds lives in **[CONTRIBUTING.md](CONTRIBUTING.md)**:

- Cloning and building the Rust CLI, pack builders, WASM target, and tests (`Rust >= 1.85`, no submodules needed)
- Building `apps/pob-redux` ([apps/pob-redux/README.md](apps/pob-redux/README.md))
- Architecture, performance benchmarks, accuracy/parity reports, PoE2 mechanic recipes, and Core Invariants (`C1–C3`)
