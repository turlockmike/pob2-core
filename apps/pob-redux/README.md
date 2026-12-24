# PoB Redux (Opt-In Desktop UI for `pob2-core`)

An **opt-in** full-featured desktop build planner UI (Tauri 2 + Svelte 5) powered directly by the pure-Rust `pob2-core` engine in this repository — **zero LuaJIT**, zero `POB_REDUX_POB_ROOT` required.

> **Just want to run it on Windows?** Download [`pob2-windows-x86_64.zip`](https://github.com/turlockmike/pob2-core/releases/download/pob-redux-v0.9.7/pob2-windows-x86_64.zip) from [Releases](https://github.com/turlockmike/pob2-core/releases/tag/pob-redux-v0.9.7), unzip, and double-click `pob-redux.exe` (includes `packs/poe2-0_5.pack` — no Rust or Bun needed).

`apps/pob-redux/` is intentionally excluded from `pob2-core`'s root Cargo workspace so core builds, tests, `pob2-trace`, `pob2-wasm`, and CI remain 100% pure Rust with no WebView, Node, or Bun dependencies unless you opt in here.

## Prerequisites

- Rust toolchain (`rustup` / `cargo`)
- [Bun](https://bun.sh/) (for compiling the Svelte 5 frontend)
- Platform Tauri 2 system prerequisites (WebView2 on Windows, WebKitGTK on Linux, Xcode CLT on macOS)
- A PoE2 data pack at `../../packs/poe2-0_5.pack` (or set `POB2_PACK`): run `python3 ../../tools/get-pack.py` or `cargo run --release -p pob2-ggpk -- build-pack` from the repo root (see [the root README](../../README.md#2-get-packspoe2-0_5pack-pick-any-one-option))

## Build & Run

```bash
cd apps/pob-redux
bun install
bun run build
cargo build --release -p pob-redux
```

### Launching

- **Via `pob2` CLI (from repo root):**
  ```bash
  pob2 ui --redux [path/to/build.xml|build.json]
  ```
  (Pass `--no-open` to print discovered binary/pack JSON without launching, or set `POB2_REDUX_BIN` to override the binary path.)
- **Windows:** `.\apps\pob-redux\launch-pob2-redux.ps1` (or double-click `Launch-PoB2-Redux.cmd`)
- **Linux / macOS:** `./apps/pob-redux/launch-pob2-redux.sh [path/to/build]`
- **Hot-reload dev mode:** `cd apps/pob-redux && bun run tauri dev`

## PoE2-Native Features Powered by `pob2-core`

- **Standalone Pack Passive Tree:** Renders directly from `packs/poe2-0_5.pack` with hover pathing, Weapon Set I/II support, keystone-radius jewels, and multi-threaded Node Power / Power Report heatmaps.
- **Skills & Support Gem Optimizer:** Dimension-aware support gem DPS picker (`FullDPS`, `CombinedDPS`, `TotalDPS`, `AverageDamage`, `TotalDot`, `IgniteDPS`, `BleedDPS`, `TotalPoisonDPS`, `TotalEHP`), live hover comparison tooltips with 5-Dimension Scorecard, and an inline **Optimize Supports** beam solver right inside each socket group.
- **Items, Runes, Anoints & Uniques:** Parallel unique stat-increase ranking, slot-filtered runes & crafting bases, Distilled Emotion anoints, and live equip/remove tooltip diffs.
- **PoE2 Realism, Auto-Combo/APL & Encyclopedia:** 4-profile Survival Matrix, `TimeToOOM` & `0.5.5` Remnants, HitGeometry/Poise cycles, Auto-Combo/APL timelines, and offline PoE2 `0.5.5` mechanics lookup.

## Verification

```bash
cd apps/pob-redux
bun test tests/ui-contracts.test.ts
bun run check
bun run build
cargo clippy --workspace --all-targets -- -D warnings
cargo test --release -p pob-engine -- --nocapture --test-threads=1
```

## License & Attribution

Adapted from [PoB Redux](https://github.com/pobredux/pob-redux) (Copyright (c) 2026 Judd), licensed under the MIT License — see [LICENSE](LICENSE).
