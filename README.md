# pob2-core

[![CI](https://github.com/turlockmike/pob2-core/actions/workflows/ci.yml/badge.svg)](https://github.com/turlockmike/pob2-core/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/turlockmike/pob2-core)](https://github.com/turlockmike/pob2-core/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)

A fast, standalone Path of Exile 2 (`0.5.5`+) build planner and calculation engine — **no Lua, no LuaJIT, no Python runtime, and no Path of Building installation required**.

---

## Download & Run Immediately (Windows — Zero Setup)

Just want to open the app and start planning builds without installing Rust or building anything?

1. Download **[pob2-windows-x86_64.zip](https://github.com/turlockmike/pob2-core/releases/download/pob-redux-v0.9.7/pob2-windows-x86_64.zip)** from [Releases (`pob-redux-v0.9.7`)](https://github.com/turlockmike/pob2-core/releases/tag/pob-redux-v0.9.7).
2. Unzip it anywhere.
3. Double-click **`pob-redux.exe`** for the full desktop UI — or run `pob2.exe ui` in a terminal for the lightweight browser UI.

Everything is already inside the zip (`pob-redux.exe`, `pob2.exe`, and the PoE2 1.0 data in `packs/poe2-1_0.pack`).

---

## Getting the Data Pack (`packs/poe2-0_5.pack`)

> **What is a Data Pack?**
> PoE2 game data (passive tree, gems, skills, item bases, uniques, monsters, and parser rules) is stored in a single **~9.5 MB** file at `packs/poe2-0_5.pack`. It is not checked into git, so download it once if you aren't using the portable Windows zip:

- **Windows (PowerShell):**
  ```powershell
  mkdir -Force packs; Invoke-WebRequest -Uri https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/poe2-0_5.pack -OutFile packs/poe2-0_5.pack
  ```

- **macOS / Linux:**
  ```bash
  mkdir -p packs && curl -fL https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/poe2-0_5.pack -o packs/poe2-0_5.pack
  ```

- **With SHA-256 verification (requires Python 3.8+, stdlib only):**
  ```bash
  python3 tools/get-pack.py
  ```

- **Or build straight from your own Steam / Standalone PoE2 install (~2s, requires Rust):**
  ```bash
  cargo run --release -p pob2-ggpk -- build-pack
  ```

Or download `poe2-0_5.pack` in your browser from [Releases (`pack-0.5.5h`)](https://github.com/turlockmike/pob2-core/releases/tag/pack-0.5.5h) and save it to `packs/poe2-0_5.pack`.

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

# Search offline PoE2 0.5.5 mechanics (works even without a pack)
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

# Search offline PoE2 0.5.5 mechanics (works even without a pack)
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

- **Full-tree passive sweeps:** `15.5 ms` (`offence/defence`) / `99.0 ms` (`FullDPS`) across 3,270 nodes on 16 threads; `3.3 ms` single-build evaluation; `4.5 µs` warm empty `whatif` ([Performance Report](docs/PERFORMANCE.md)).
- **Oracle parity & coverage:** `pob2-parity --phase 6` is **GREEN** (`494,485` pass, `76` registered `oracle_bug.passive_spell_block_2609` divergences in [divergences.json](docs/divergences.json), `0` failures, `20/20` determinism checks passing), plus `100%` (`22,664 / 22,664`) combat modifier coverage across the `0.5.5h` pack and `16/16` native skill hooks ([Accuracy Report](docs/ACCURACY.md)).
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
| [fixtures/](fixtures/) | Sample character builds and frozen PoB2 oracle parity snapshots |
| [packs/](packs/) | Data pack directory (`poe2-0_5.pack` gitignored; includes patch-note JSON overlays) |
| [tools/](tools/) | Stdlib Python helpers (`get-pack.py`, `pob2-fetch.py`), CI runner, and offline oracle capture scripts |

---

## Developing & Building from Source

Everything for contributors and source builds lives in **[CONTRIBUTING.md](CONTRIBUTING.md)**:

- Cloning and building the Rust CLI, pack builders, WASM target, and tests (`Rust >= 1.85`, no submodules needed)
- Building `apps/pob-redux` ([apps/pob-redux/README.md](apps/pob-redux/README.md))
- Architecture, performance benchmarks, accuracy/parity reports, PoE2 mechanic recipes, and Core Invariants (`C1–C3`)
