# pob2-core

A fast, standalone Path of Exile 2 (`0.5.5`+) build planner and calculation engine — **no Lua, no LuaJIT, no Python runtime, and no Path of Building installation required**.

---

## Download & Run Immediately (Windows — Zero Setup)

Just want to open the app and start planning builds without installing Rust or building anything?

1. Download **[pob2-windows-x86_64.zip](https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/pob2-windows-x86_64.zip)** from [Releases (`pack-0.5.5h`)](https://github.com/turlockmike/pob2-core/releases/tag/pack-0.5.5h).
2. Unzip it anywhere.
3. Double-click **`pob-redux.exe`** for the full desktop UI — or run `pob2.exe ui` in a terminal for the lightweight browser UI.

Everything is already inside the zip (`pob-redux.exe`, `pob2.exe`, and `packs/poe2-0_5.pack`).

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

## For AI Assistants & Automation

- **Full CLI reference:** `pob2 --help`
- **Persistent JSON-RPC server (stdio / loopback HTTP / WebSocket):** `pob2 serve --stdio`
- **Machine-readable wire schemas:** `pob2 schema`
- **Pack discovery check:** `pob2 pack which` (looks for `--pack PATH`, `$POB2_PACK`, `./packs/poe2-0_5.pack`, `<exe dir>/packs/`, user data dir, system data dir)
- **Check a build note for PoE1-vs-PoE2 traps (zero-pack):** `pob2 encyclopedia --check-trap "spell suppression"`

---

## Performance & Accuracy

- **Full-tree passive sweeps:** `15.5 ms` (`offence/defence`) / `99.0 ms` (`FullDPS`) across 3,270 nodes on 16 threads; `3.3 ms` single-build evaluation; `4.5 µs` warm empty `whatif` ([Performance Report](docs/PERFORMANCE.md)).
- **Oracle parity & coverage:** `494,485 / 494,561` Phase 0–6 metrics passing against PoB2 Lua oracle snapshots (`76` expected pre-`#2609` passive spell-block diffs documented in `divergences.json`, `0` unexpected failures, `20/20` determinism checks passing), plus `100%` (`22,664 / 22,664`) combat modifier coverage across the `0.5.5h` pack and `16/16` native skill hooks ([Accuracy Report](docs/ACCURACY.md)).
- **Architecture:** Pure offline Rust (`C1`), 0-ULP IEEE-754 determinism across OS/threads/WASM (`C2`), and structured provenance/diagnostics (`C3`) ([Architecture](docs/ARCHITECTURE.md)).

---

## Developing & Building from Source

Everything for contributors and source builds lives in **[CONTRIBUTING.md](CONTRIBUTING.md)**:

- Cloning and building the Rust CLI, pack builders, WASM target, and tests (`Rust >= 1.85`, no submodules needed)
- Building `apps/pob-redux` ([apps/pob-redux/README.md](apps/pob-redux/README.md))
- Architecture, performance benchmarks, accuracy/parity reports, PoE2 mechanic recipes, and Core Invariants (`C1–C3`)
