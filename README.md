# pob2-core

A fast, standalone Path of Exile 2 (`0.5.5`+) build planner and calculation engine written in pure Rust — **no Lua, no LuaJIT, no Python runtime, and no Path of Building installation required**.

---

## Download & Run the UI Immediately (Windows — Zero Setup)

Just want to open the app and start planning builds without installing Rust or building anything?

1. Download **[pob2-windows-x86_64.zip](https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/pob2-windows-x86_64.zip)** from [Releases (`pack-0.5.5h`)](https://github.com/turlockmike/pob2-core/releases/tag/pack-0.5.5h).
2. Unzip it anywhere.
3. Double-click **`pob-redux.exe`** for the full desktop UI — or run `pob2.exe ui` in a terminal for the lightweight browser UI.

Everything is already inside the zip (`pob-redux.exe`, `pob2.exe`, and `packs/poe2-0_5.pack`).

---

## Build & Run from Source (Windows / macOS / Linux / AI Assistants)

> **What is a Data Pack (`packs/poe2-0_5.pack`)?**
> Engine code lives in git; PoE2 game data (the passive tree, gems, skills, item bases, uniques, monsters, and mod parser rules) lives in a single **~9.5 MB** compiled file at `packs/poe2-0_5.pack`. It is gitignored so the repo stays clean, and you can either download the prebuilt pack in one command or build it in ~2 seconds straight from your own PoE2 game files.

You only need **Rust** (`>= 1.85`, from [rustup.rs](https://rustup.rs)). No `git clone --recursive` or submodules are needed.

### 1. Clone and Build

```bash
git clone https://github.com/turlockmike/pob2-core.git
cd pob2-core
cargo build --release -p pob2-cli
```

*(Everything builds from source with Cargo using only crates from crates.io.)*

### 2. Get `packs/poe2-0_5.pack` (pick any one option)

- **Option A — Download the prebuilt pack (fastest, no PoE2 install needed):**

  **Windows (PowerShell):**
  ```powershell
  mkdir -Force packs; Invoke-WebRequest -Uri https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/poe2-0_5.pack -OutFile packs/poe2-0_5.pack
  ```

  **macOS / Linux:**
  ```bash
  mkdir -p packs && curl -fL https://github.com/turlockmike/pob2-core/releases/download/pack-0.5.5h/poe2-0_5.pack -o packs/poe2-0_5.pack
  ```

  **Or with SHA-256 verification (requires Python 3.8+, standard library only):**
  ```bash
  python3 tools/get-pack.py
  ```

  Or download `poe2-0_5.pack` directly in your browser from [Releases (`pack-0.5.5h`)](https://github.com/turlockmike/pob2-core/releases/tag/pack-0.5.5h) and save it to `packs/poe2-0_5.pack`.

- **Option B — Build directly from your own Steam / Standalone PoE2 install (pure Rust, ~2 seconds):**

  ```bash
  cargo run --release -p pob2-ggpk -- build-pack
  ```

  `build-pack` auto-detects Steam library folders and standard PoE2 install paths, or you can point it explicitly:

  ```bash
  cargo run --release -p pob2-ggpk -- build-pack --poe2 "D:\SteamLibrary\steamapps\common\Path of Exile 2"
  ```

- **Option C — Build from an open-source `PathOfBuilding-PoE2` Lua checkout (requires `luajit`):**

  ```bash
  cargo run --release -p pob2-pack -- build --fork path/to/PathOfBuilding-PoE2
  ```

### 3. Run It!

**Windows (PowerShell):**
```powershell
# Launch the built-in browser UI
.\target\release\pob2.exe ui

# Calculate stats for the included sample character
.\target\release\pob2.exe summary fixtures\moonlaif.char.json --pretty

# Verify everything works end-to-end
.\target\release\pob2.exe --selftest

# Query the offline PoE2 mechanics encyclopedia (works even without a pack!)
.\target\release\pob2.exe encyclopedia search flammability
```

**macOS / Linux:**
```bash
# Launch the built-in browser UI
./target/release/pob2 ui

# Calculate stats for the included sample character
./target/release/pob2 summary fixtures/moonlaif.char.json --pretty

# Verify everything works end-to-end
./target/release/pob2 --selftest

# Query the offline PoE2 mechanics encyclopedia (works even without a pack!)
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
- **Run pack-free tests (works without `packs/`):** `bash tools/ci/test-no-pack.sh`

---

## Opt-In Desktop App (PoB Redux)

`pob2 ui` launches the lightweight built-in Reference & Testing UI in your browser by default. If you want the full native desktop app (Tauri 2 + Svelte 5, adapted from [PoB Redux](https://github.com/pobredux/pob-redux), MIT) powered directly by pure-Rust `pob2-core` with zero LuaJIT:

```bash
cd apps/pob-redux
bun install
bun run build
cargo build --release -p pob-redux
```

Then launch it from the repo root (requires `packs/poe2-0_5.pack`):

```bash
./target/release/pob2 ui --redux
```

See [apps/pob-redux/README.md](apps/pob-redux/README.md) for platform prerequisites (WebView2 / WebKitGTK / Xcode CLT), dev mode, and verification commands.

---

## Documentation

- **[Architecture & File Map](docs/ARCHITECTURE.md)** — Crate dependency graph, Static Parity vs. PoE2-Native Realism/Combo modes, C1–C3 invariants, and the full modular directory map.
- **[Contributing & Feature Recipes](CONTRIBUTING.md)** — Build/test gates plus copy-paste recipes for adding a new PoE2 skill/support, config toggle, RPC/SDK method, UI panel, encyclopedia topic, or refreshing `.pack` for a new patch from Steam `.ggpk`.
- **[High-Level Design](docs/DESIGN.md)** — Vision, capabilities (`CAP-01`–`CAP-13`), performance budgets, and architectural constraints (`C1`–`C3`).
- **[Feature Specifications](docs/specs/README.md)** — Per-capability contracts (`CAP-01` through `CAP-13`) and `@spec` traceability rules.
- **[PoE2 0.5.5 Mechanics Encyclopedia](docs/POE2-MECHANICS-ENCYCLOPEDIA.md)** & **[Divergences Ledger](docs/divergences.json)** — Verified PoE2 `0.5.5` rules and every intentional `oracle_bug` / `beyond_pob` divergence.
- **[Phase 12 Performance Profile](docs/PHASE12-PROFILE.md)** & **[Overlay Format](docs/OVERLAY-FORMAT.md)** — Empirical hot-path profiling and custom JSON pack overlay schema.

## Core Invariants

1. **C1 — Pure Cross-Platform Rust:** Zero Lua/LuaJIT/Python/C at runtime; identical core crates across Linux, Windows, macOS, and `wasm32-unknown-unknown`. (`494,561 / 494,561` parity metrics GREEN, **22.9×** faster full-tree `power-report` & **13.8×** faster `FullDPS` sweeps at 0-ULP bit-exactness.)
2. **C2 — Bit-Exact Determinism:** Same `.pack` hash + `BuildDoc` + query produces identical IEEE-754 `f64` bits across OS, thread count, and native vs. WASM (`libm`, insertion-ordered `ModDB`, sorted deterministic iteration).
3. **C3 — Transparent, Verifiable Semantics:** Zero silent drops (structured `Diagnostic`s), built-in modifier provenance breakdowns, and `pob2-trace` (`Code -> Test -> Spec -> Design`) enforced at `0` violations.

## Workspace Layout (14 Crates)

- **Core Zero-IO (`native` + `wasm32`):** `pob2-data`, `pob2-encyclopedia`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-sdk`, `pob2-runtime`
- **Adapters & Clients:** `pob2-cli` (`pob2`), `pob2-wasm`, `sdk/ts/` (`@pob2/sdk`), `ui/` (11-module zero-dep Reference UI)
- **Opt-In Desktop App:** `apps/pob-redux/` — **Opt-in** full desktop UI (Tauri 2 + Svelte 5) excluded from the root Cargo workspace so core stays pure Rust with zero WebView/Bun dependencies.
- **Data Pack & Offline Verification Tools:** `pob2-pack`, `pob2-ggpk` (direct Steam `.ggpk`/`.datc64`/`.psg`/`.csd` compiler), `pob2-parity`, `pob2-trace`
- **Data & Fixtures:** `fixtures/` (curated archetypes & pinned snapshots), `packs/` (gitignored local `.pack`), `tools/` (`get-pack.py`, `pob2-fetch.py`, CI, and offline oracle harness under `tools/oracle/`)
