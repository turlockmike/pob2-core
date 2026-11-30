# pob2-core

Path of Building 2's calculation engine rewritten from the ground up in pure Rust—built natively for **Path of Exile 2 (`0.5.5`+)** with a single-file binary Data Pack, shared `wasm32`-safe RPC runtime, typed Rust & TypeScript SDKs, standalone CLI/HTTP/WS server, direct Steam `.ggpk` pack compiler, offline PoE2 mechanics encyclopedia, Reference & Testing UI, and zero-LuaJIT desktop integration (`pob-redux`).

> **Branch status (`main`):** Pure-Rust engine (Phases 0–12 complete, `494,561 / 494,561` parity metrics GREEN across Linux & Windows, `wasm32` byte-identical, `0` clippy/`pob2-trace` violations, **22.9×** faster full-tree `power-report` & **13.8×** faster `FullDPS` sweeps at 0-ULP bit-exactness). The legacy Lua PoB2 submodule under `vendor/PathOfBuilding-PoE2/` is strictly an offline differential verification oracle and is never linked or executed at runtime.

## Quick Start

```bash
# 1. Build the CLI, trace linter, and parity harness
cargo build --release -p pob2-cli -p pob2-trace -p pob2-parity

# 2. Run the pack-free CI suite (works with zero game data / packs/)
bash tools/ci/test-no-pack.sh

# 3. Run the end-to-end self-test (requires packs/poe2-0_5.pack)
./target/release/pob2 --selftest

# 4. Launch the local Reference & Testing UI
./target/release/pob2 ui

# 5. Query the offline PoE2 0.5.5 mechanics encyclopedia (zero-pack)
./target/release/pob2 encyclopedia search flammability
```

For Windows PowerShell, `wasm32-unknown-unknown` builds, and full verification commands, see [CONTRIBUTING.md](CONTRIBUTING.md).

## Start Here (Documentation)

- **[Architecture & File Map](docs/ARCHITECTURE.md)** — Crate dependency graph, Static Parity vs. PoE2-Native Realism/Combo modes, C1–C3 invariants, and the full modular directory map.
- **[Contributing & Feature Recipes](CONTRIBUTING.md)** — Exact build/test gates plus copy-paste recipes for adding a new PoE2 skill/support, config toggle, RPC/SDK method, UI panel, encyclopedia topic, or refreshing `.pack` for a new patch from Steam `.ggpk`.
- **[High-Level Design](docs/DESIGN.md)** — Vision, capabilities (`CAP-01`–`CAP-13`), performance budgets, and architectural constraints (`C1`–`C3`).
- **[Feature Specifications](docs/specs/README.md)** — Per-capability contracts (`CAP-01` through `CAP-13`) and `@spec` traceability rules.
- **[PoE2 0.5.5 Mechanics Encyclopedia](docs/POE2-MECHANICS-ENCYCLOPEDIA.md)** & **[Divergences Ledger](docs/divergences.json)** — Verified PoE2 `0.5.5` rules and every intentional `oracle_bug` / `beyond_pob` divergence.
- **[Phase 12 Performance Profile](docs/PHASE12-PROFILE.md)** & **[Overlay Format](docs/OVERLAY-FORMAT.md)** — Empirical hot-path profiling and custom JSON pack overlay schema.

## Core Invariants

1. **C1 — Pure Cross-Platform Rust:** Zero Lua/LuaJIT/Python/C at runtime; identical core crates across Linux, Windows, macOS, and `wasm32-unknown-unknown`.
2. **C2 — Bit-Exact Determinism:** Same `.pack` hash + `BuildDoc` + query produces identical IEEE-754 `f64` bits across OS, thread count, and native vs. WASM (`libm`, insertion-ordered `ModDB`, sorted deterministic iteration).
3. **C3 — Transparent, Verifiable Semantics:** Zero silent drops (structured `Diagnostic`s), built-in modifier provenance breakdowns, and `pob2-trace` (`Code -> Test -> Spec -> Design`) enforced at `0` violations.

## Workspace Layout (14 Crates)

- **Core Zero-IO (`native` + `wasm32`):** `pob2-data`, `pob2-encyclopedia`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-sdk`, `pob2-runtime`
- **Adapters & Clients:** `pob2-cli` (`pob2`), `pob2-wasm`, `sdk/ts/` (`@pob2/sdk`), `ui/` (11-module zero-dep Reference UI)
- **Opt-In Desktop App:** `apps/pob-redux/` — **Opt-in** full desktop UI (Tauri 2 + Svelte 5, adapted from [PoB Redux](https://github.com/pobredux/pob-redux), MIT) backed directly by pure-Rust `pob2-core`. Excluded from the root Cargo workspace so core stays pure Rust with zero WebView/Bun dependencies.
- **Offline Pipelines & Verification:** `pob2-pack`, `pob2-ggpk` (direct Steam `.ggpk`/`.datc64`/`.psg`/`.csd` compiler), `pob2-parity`, `pob2-trace`
- **Data & Fixtures:** `fixtures/` (curated archetypes & pinned snapshots), `packs/` (gitignored local `.pack`), `tools/` (CI & offline oracle harness)

## Opt-In Desktop UI (PoB Redux)

`pob2 ui` launches the lightweight built-in Reference & Testing UI by default. To opt into the full PoB Redux desktop app (pure-Rust `pob2-core` backend, zero LuaJIT):

```bash
cd apps/pob-redux
bun install
bun run build
cargo build --release -p pob-redux
```

Then launch it from `pob2` or the platform launcher scripts:

```bash
pob2 ui --redux [path/to/build.xml|build.json]
```

See [apps/pob-redux/README.md](apps/pob-redux/README.md) for dev mode, verification commands, and attribution.
