# PoB Redux (Opt-In Desktop UI for `pob2-core`)

An **opt-in** full-featured desktop build planner UI (Tauri 2 + Svelte 5) powered directly by the pure-Rust `pob2-core` engine in this repository — **zero LuaJIT**, zero `POB_REDUX_POB_ROOT` required.

`apps/pob-redux/` is intentionally excluded from `pob2-core`'s root Cargo workspace so core builds, tests, `pob2-trace`, `pob2-wasm`, and CI remain 100% pure Rust with no WebView, Node, or Bun dependencies unless you opt in here.

## Prerequisites

- Rust toolchain (`rustup` / `cargo`)
- [Bun](https://bun.sh/) (for compiling the Svelte 5 frontend)
- Platform Tauri 2 system prerequisites (WebView2 on Windows, WebKitGTK on Linux, Xcode CLT on macOS)
- A built PoE2 data pack at `../../packs/poe2-0_5.pack` (or set `POB2_PACK`)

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

## Verification

```bash
cd apps/pob-redux
bun run check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --release -p pob-engine -- --nocapture --test-threads=1
```

## License & Attribution

Adapted from [PoB Redux](https://github.com/pobredux/pob-redux) (Copyright (c) 2026 Judd), licensed under the MIT License — see [LICENSE](LICENSE).
