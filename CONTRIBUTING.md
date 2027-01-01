# Contributing to pob2-core

Thank you for contributing to `pob2-core`. Every change must preserve our three core invariants (**C1** pure offline Rust, **C2** bit-exact determinism across OS/WASM/threads, **C3** full provenance & zero silent drops — see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).

## 1. Prerequisites, Source Build & Data Packs

- **Rust:** Stable toolchain `>= 1.85` from [rustup.rs](https://rustup.rs) (`rustup target add wasm32-unknown-unknown` for WASM builds). No `git clone --recursive` or submodules are needed; everything builds using Cargo and crates.io.
- **Node.js:** `>= 20` (for `sdk/ts` and `ui` tests using `node --test`).
- **Python:** `>= 3.8` (standard library only; `tools/ci/check.py` runs every check).
- **Bun + Platform WebView:** Required only if building the opt-in PoB Redux desktop app in `apps/pob-redux` (see [apps/pob-redux/README.md](apps/pob-redux/README.md)).

### Quick Clone & Build

```bash
git clone https://github.com/turlockmike/pob2-core.git
cd pob2-core
cargo build --release -p pob2-cli
```

### Obtaining `packs/poe2-1_0.pack`

The pack-free CI subset runs without a data pack. Parity and the calculation tests need one (`$POB2_PACK` overrides the search path). It is self-contained: the parser and config rules are embedded.

- **Option A, build it from a Steam / Standalone PoE2 install (pure Rust, read-only):**
  ```bash
  cargo run --release -p pob2-ggpk -- build-pack
  # Or pass the game directory:
  cargo run --release -p pob2-ggpk -- build-pack --poe2 "D:\SteamLibrary\steamapps\common\Path of Exile 2"
  ```
  The build stops with an error when a client table or a committed asset is missing. It never fills a gap from another pack.
- **Option B, download it (SHA-256 verified):**
  ```bash
  python3 tools/get-pack.py   # exit code 3: not published for this revision
  ```

A pack built from `PathOfBuilding-PoE2` (`pob2-pack build --fork ...`) is only the source for the committed semantic assets. See "Updating to a new game or PoB2 version".

### Building the Opt-In Desktop App (PoB Redux — UI Only)

> **Core vs. UI Boundary:** `crates/pob2-*` and `pob2-cli` (`pob2.exe`) own all domain logic (build parsing, GGG character import/sync-merge, calculations, optimizers, trade weights, and CLI workflows). `apps/pob-redux/` is strictly an adapted desktop UI shell — never add core engine/merge logic exclusively inside `apps/pob-redux/` or treat `pob-redux.exe` as a CLI tool.

`pob2 ui` launches the lightweight Reference & Testing UI in your browser by default. To build the full native Tauri 2 + Svelte 5 desktop app adapted from [PoB Redux](https://github.com/pobredux/pob-redux) (MIT) on pure-Rust `pob2-core`:

```bash
cd apps/pob-redux
bun install
bun run build
cargo build --release -p pob-redux
```

Then launch it from the repo root (requires `packs/poe2-1_0.pack`):

```bash
./target/release/pob2 ui --redux
```

See [apps/pob-redux/README.md](apps/pob-redux/README.md) for platform prerequisites (WebView2 / WebKitGTK / Xcode CLT), dev mode, and verification commands.

### Documentation & Core Invariants

- **[Architecture & File Map](docs/ARCHITECTURE.md)** — Crate dependency graph, Static Parity vs. PoE2-Native Realism/Combo modes, C1–C3 invariants, and where to find each concern, with its tests.
- **[Performance Report](docs/PERFORMANCE.md)** — Release benchmarks (measured before the move to 1.0) for single evaluations, `BaseSnapshot`, full 3,270-node tree sweeps, and 50-item upgrade sweeps.
- **[Accuracy, Parity & Coverage](docs/ACCURACY.md)** — What each check proves, parity with PoB2, coverage of the game text, and the registered divergences.
- **[Divergences Ledger](docs/divergences.json)** — Machine-checked registry of every intentional `oracle_bug` fix and `beyond_pob` PoE2 mechanic.

1. **C1 — Pure Cross-Platform Rust:** Zero Lua/LuaJIT/Python/C at runtime; identical core crates across Linux, Windows, macOS, and `wasm32-unknown-unknown`.
2. **C2 — Bit-Exact Determinism:** Same `.pack` hash + `BuildDoc` + query produces identical IEEE-754 `f64` bits across OS, thread count, and native vs. WASM (`libm`, insertion-ordered `ModDB`, sorted deterministic iteration).
3. **C3 — Transparent, Verifiable Semantics:** Zero silent drops (structured `Diagnostic`s), built-in modifier provenance breakdowns, and explicit divergence tracking in [docs/divergences.json](docs/divergences.json).

## 2. Building & Testing

### Cargo Aliases (`.cargo/config.toml`)

| Alias | Command |
|---|---|
| `cargo lint` | `cargo clippy --workspace --all-targets -- -D warnings` |
| `cargo check-wasm` | `cargo check` across all 7 `wasm32-unknown-unknown` core crates |
| `cargo build-wasm` | `cargo build --release --target wasm32-unknown-unknown -p pob2-wasm` |
| `cargo parity` | Run the full Phase 0–6 differential oracle parity gate (`packs/poe2-1_0.pack`) |
| `cargo coverage` | Run the pack-wide modifier, hook, and flag coverage audit |
| `cargo profile-calc` | Run the `--release` stage and sweep micro-profiler |

### Every Check CI Runs

```bash
python tools/ci/check.py                 # everything; python3 where there is no python
python tools/ci/check.py clippy no-pack  # only these
python tools/ci/check.py --list          # the checks and the exact commands
```

The same command works on Windows, Linux and macOS, and `ci.yml` calls it too, so the two cannot drift apart. It runs every check even when one fails and ends with a summary. The `pack` check (CLI selftest, all Rust tests, wasm against native, Phase 0-6 parity) needs `packs/poe2-1_0.pack`; without one it reports `NOT RUN`. One machine covers one OS: CI adds the others.

While you work, scope to the crate you changed:

```bash
cargo test --release -p pob2-calc
```

Not part of CI:

```bash
# Latency budgets, on a quiet machine. Without POB2_PERF=1 the same tests only print timings.
POB2_PERF=1 cargo test --release -p pob2-calc -p pob2-tree -p pob2-model -p pob2-runtime -p pob2-encyclopedia -p pob2-cli -- --test-threads=1

# Desktop app. Run it after changing a public item of a crate: it builds against them. Needs Bun and the pack.
(cd apps/pob-redux && bun test tests/ui-contracts.test.ts && bun run check && bun run build && cargo clippy --workspace --all-targets -- -D warnings && cargo test --release -p pob-engine -- --nocapture --test-threads=1)
```

> **Line Endings:** `.gitattributes` pins fixture/snapshot text files to `LF` so SHA-256 determinism fingerprints match across Windows and Unix. Do not override `eol=lf` on `fixtures/**`.

### WebAssembly (`wasm32-unknown-unknown`)

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown -p pob2-wasm
```

All core math crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-encyclopedia`, `pob2-sdk`) must remain `wasm32`-clean: no `std::fs`, no `std::net`, and use `libm::*` instead of platform `f64::{powf, exp, ln, ceil, floor}` where cross-platform transcendental determinism applies.

## 3. Adding or Verifying a PoE2 Skill, Support, Unique, or Mechanic

Follow this 3-step zero-trust recipe for every new or updated mechanic:

### Step 1: Verify the Live PoE2 Game Data First (Never Blindly Trust PoB2)

Legacy PoB2 still carries stale PoE1 branches, missing `statMap` entries, and pre-rework formulas. Before writing code:

1. Check the live client `.datc64` stat IDs/values and `.csd` stat descriptions (via `pob2-ggpk` or the extracted pack) and cross-check `crates/pob2-encyclopedia/data/` (or run `pob2 encyclopedia search <topic>`).
2. Confirm whether the stat is:
   - Already mapped by the pack's `statMap` (check whether `pob2-calc` consumes the resulting stat key),
   - Dropped into `skill.unmapped_stat` (needs an entry in `crates/pob2-calc/src/mechanics/supports.rs`),
   - A skill `preDamageFunc` / special hook (belongs in `crates/pob2-calc/src/hooks/`), or
   - An unparsed item/unique/tree text line (belongs in `crates/pob2-mods/src/poe2_ext.rs` or `poe2_ext_items.rs`).
3. Note exact runtime assumptions (e.g., max stages, sustained stacks, full charge distance) when a mechanic depends on dynamic combat state.

### Step 2: Implement Modularly with Co-Located Tests

1. Place the implementation in a focused module — avoid growing monolith files:
   - **Skill hooks (`preDamageFunc`):** `crates/pob2-calc/src/hooks/{channeling,explode,combat,...}.rs`, registered in `NATIVE_HOOKS` inside `crates/pob2-calc/src/hooks/mod.rs`.
   - **Zero-trust PoE2 mechanics & unmapped gem stats:** `crates/pob2-calc/src/mechanics/{chains_and_area,supports,...}.rs`.
   - **Item / unique / rune mod-parser rules:** `crates/pob2-mods/src/poe2_ext_items.rs` (tree/keystone/general rules in `poe2_ext.rs`).
2. Quote the exact PoE2 gem/item description and any modelling assumption in a doc comment right above the function or table entry.
3. Add co-located unit tests in the module (fast, pack-free whenever possible) **plus** an end-to-end integration test in `crates/pob2-calc/tests/` exercising the real pack. If you add a unit test under `crates/*/src` that opens `packs/poe2-1_0.pack`, also add its path to `PACK_UNIT_TESTS` in `tools/ci/test-no-pack.sh` (`python tools/ci/check_pack_tests.py` names the ones that are missing). Never assert on wall-clock time in a test that runs by default: count work instead, or put the budget behind `POB2_PERF=1`.

### Step 3: Run Every Check

Before opening a PR or pushing, `python tools/ci/check.py` must pass with **0 warnings and 0 failures**, and `pack` must have run.

## 4. `docs/divergences.json` Policy

[docs/divergences.json](docs/divergences.json) is the binding ledger of every intentional difference between `pob2-core` and the legacy Lua PoB2 oracle:

- **Never silently loosen a parity tolerance or ignore a diff.**
- Whenever a change alters any metric that PoB2 also computes — either fixing a PoB2 bug (`"kind": "oracle_bug"`, e.g. PoE1 breaking Ward vs. PoE2 Runic Ward) or implementing a real PoE2 mechanic PoB2 leaves blank/unmapped (`"kind": "beyond_pob"`, e.g. Shield Charge distance `MORE`, unmapped support gems, Incinerate Fuel max-stage cap) — add an entry to `docs/divergences.json` with:
  - Stable dotted `id` (`oracle_bug.<name>` or `beyond_pob.<name>`),
  - Exact `scope` (`corpus`, `metrics`, `applies_when`),
  - Clear `justification` citing the client data or gem text,
  - Concrete `evidence` (upstream Lua location, Rust file/symbol, Rust test name),
  - `allowed` policy, `parity_impact`, `introduced_in`, and `review_by`.
- Where PoB2 is ahead of the engine, register a `"kind": "known_gap"` entry that says so. Do not call it `beyond_pob`.
- Unregistered diffs fail the parity gate by design.
- **The baseline is not evidence.** `fixtures/baselines/engine-1_0.json` was written by this engine: it detects change and does not prove correctness. Explain a moved number before you rewrite it (`POB2_WRITE_BASELINE=1 cargo test --release -p pob2-parity --test baseline`).

## 5. Feature Recipes ("How Do I Add X?")

### Recipe A: Add a New Config Toggle or Condition

1. Whitelist the config key in `crates/pob2-calc/src/config.rs` (so it never triggers a spurious `config.unsupported_option` diagnostic).
2. Wire its condition/multiplier mapping in `crates/pob2-calc/src/mechanics/conditions.rs` (or `perform/buffs.rs` / `perform/enemy.rs` for core PoB2 options).
3. Add a test in `crates/pob2-calc/tests/phase11_mechanics.rs` asserting both the toggle's numeric effect and that default-off leaves existing builds bit-identical.

### Recipe B: Add a New RPC / SDK Method End-to-End

Because `pob2-cli`, `pob2-wasm`, and `pob-redux` all share `pob2-runtime`, adding one method ships everywhere at once:

1. **Wire contract (`crates/pob2-sdk/`):** Add request/response structs (deriving `Serialize`/`Deserialize` + `JsonSchema` where applicable) and register the method name/capability.
2. **Engine handler (`crates/pob2-runtime/src/`):** Implement the handler in the matching submodule (`calc.rs`, `sessions.rs`, `search.rs`, `phase6.rs`, or `engine.rs`) and add its arm to the central RPC dispatcher in `crates/pob2-runtime/src/engine.rs`. Keep it `wasm32`-clean (no `std::fs`, use `crate::clock` instead of `std::time::Instant`).
3. **TypeScript SDK (`sdk/ts/src/index.js`):** Add the thin typed client method forwarding to `this.call('<method>', params)` and add a test in `sdk/ts/test/`.
4. **CLI subcommand (optional, `crates/pob2-cli/src/cli/`):** Wire CLI flags in `args.rs` and dispatch in `inspect.rs`, `sweeps.rs`, or `io_cmd.rs`.
5. **Verify:** Run `cargo test --release -p pob2-sdk -p pob2-runtime -p pob2-wasm`, `cargo build --release --target wasm32-unknown-unknown -p pob2-wasm`, and `node --test sdk/ts/test/*.test.js`.

### Recipe C: Add a New Panel to the Reference UI (`ui/`)

1. Put pure zero-DOM logic/formatting helpers in the appropriate pure module (`ui/src/format.js`, `tree.js`, `calcs.js`, `sweeps.js`, or `phase10.js`) and re-export them from `ui/src/app.js`.
2. Put DOM rendering in `ui/src/render_*.js` (or add a new `ui/src/render_<feature>.js`), register any cross-panel hooks via the late-bound `UI` object in `ui/src/render_core.js` to keep imports strictly acyclic, and add any new filename to `PUBLIC_MODULES` or `INTERNAL_MODULES` in `ui/build.mjs`.
3. Rebuild and verify: `node ui/build.mjs` (enforces the 4-file `ui/dist/` + strict CSP + `./sdk.js`-only import invariant) and `node --test ui/test/*.test.js`.

### Recipe D: Add a PoE2 Encyclopedia Entry or PoE1-Trap Rule

1. Edit `crates/pob2-encyclopedia/data/poe2_mechanics_1_0_0.json` with verified `summary`, `poe2_formula`, `poe1_difference`, `engine_stats` (must match real stat names in `crates/pob2-calc/src/`), `sources`, and `traps`.
2. Run `cargo test --release -p pob2-encyclopedia` — it automatically verifies JSON schema, trap regex matches/false-positive safety, and that every `engine_stats` name exists in `pob2-calc`.

### Recipe E: Updating to a new game or PoB2 version

A patch that keeps the table layout only needs step 1. A new PoB2 version needs all steps.

1. **Rebuild the pack** on a machine with the patched game: `cargo run --release -p pob2-ggpk -- build-pack`. When GGG changed a `.datc64` layout, run `pob2-ggpk --audit-schema` to find the moved columns and add `crates/pob2-ggpk/schemas/poe2-<version>.schema.json`. `--game-version` labels a pack whose client is newer than the schema but kept its layout.
2. **Move the reference:** update the `vendor/PathOfBuilding-PoE2` submodule, then the pinned commit in `fixtures/corpus.json`. Check every entry of `tools/oracle/lua/pob2core/corrections.lua`: one that upstream has fixed stops with an error and must be removed.
3. **Extract the parser and config rules** (LuaJIT with PoB2's `lua-utf8`; run the first command in `<PoB2>/src`):
   ```bash
   luajit <repo>/crates/pob2-mods/gen/extract_rules.lua <work>/parser-rules.json
   python3 tools/pack-exporter/gen_config_rules.py <PoB2>/src/Modules/ConfigOptions.lua <commit> <work>/config-rules.json
   ```
4. **Refresh the committed semantic assets** (what PoB2 knows and the client does not state):
   ```bash
   cargo run --release -p pob2-pack -- build --fork <PoB2> --parser-rules <work>/parser-rules.json \
     --config-rules <work>/config-rules.json --out <work>/ref.pack
   cargo run --release -p pob2-ggpk -- export-rules     --pack <work>/ref.pack
   cargo run --release -p pob2-ggpk -- export-semantics --pack <work>/ref.pack
   cargo run --release -p pob2-ggpk -- export-uniques   --pack <work>/ref.pack
   cargo run --release -p pob2-ggpk -- build-pack
   ```
   `semantics-extensions-<version>.json` holds this project's own additions, each with its evidence. It is edited by hand.
5. **Capture the oracle again:** `python3 tools/oracle/capture_phase<N>_oracle.py` for N = 1 to 6 (`$POB2_LUAJIT` names the interpreter).
6. **Run `cargo parity`.** Investigate every difference: fix the engine, prove an upstream mistake and add a correction, or register it.

#### Custom JSON Overlay & Unique Catalog Schema

`pob2-ggpk` (`verify-pack`, `smoke-calc`, `verify-corpus`) accepts two versioned JSON layers so new uniques, passives, and skills can be added without recompiling Rust:

- **Unique Roll Catalog (`--uniques-catalog`, `"schema": "pob2-uniques/1"`):** Supplies explicit roll ranges (server-side in PoE2) via `"uniques": [{ "name", "base", "variants", "meta", "implicits", "lines" }]`.
- **Repeatable Overlays (`--overlay a.json --overlay b.json`, `"schema": "pob2-overlay/1"`):** Requires non-empty `"provenance": { "name", ... }` plus any optional subset of `"uniques"`, `"passives"` (upserts by `hash`, supports `normal`/`notable`/`keystone`/`jewel_socket`/`attribute` + bidirectional `connections`), `"skills"`, `"supports"`, and `"skill_stat_map"`. Later overlays win on matching IDs/keys.

### Recipe F: Dump the Spectre List (Monster Data) from a `.pack`

```bash
cargo run --release -p pob2-data --example dump_spectres -- packs/poe2-1_0.pack target/spectres.json
```

Writes one JSON array, one spectre per line: `id`, `name`, `category`, `tags`, `spirit`, `companionSpirit`, `life`/`damage` multipliers, `skills` (`[{id, name}]`; `name` is empty for monster-only skills), and `stats` (resists, armour/evasion/ES, attack time/range, crit, move speed, weapon types, `modList`, `spawnLocation`). Omit the output path to print to stdout.

- Client fields come from `MonsterVarieties`, `MonsterTypes` and `MonsterResistances` (`build_monsters_section` in `crates/pob2-ggpk/src/build_pack/world.rs`). `spirit` = `floor((ExperienceMultiplier/100)^0.75 * 50)`.
- Which monsters can be bound, and their `category`, `tags`, weapon types and extra skills, come from the committed semantics (`crates/pob2-ggpk/schemas/`).
- Refresh the pack first (Recipe E) after a patch, or the dump is the old patch's data.

### Recipe G: Releasing a pack

CI downloads the pack that `tools/get-pack.py` pins by URL and SHA-256. While it is not published, the `pack-tests` job warns and skips the tests that need it; everything else still runs.

1. Build the pack from a clean checkout: `cargo run --release -p pob2-ggpk -- build-pack`. The build is deterministic: the same client and revision give the same bytes.
2. Put its SHA-256 (`sha256sum packs/poe2-1_0.pack`) into `DEFAULT_SHA256`, and the tag into `DEFAULT_URL`, in `tools/get-pack.py`. Commit.
3. Publish it under the tag in that URL:
   ```bash
   gh release create pack-1.0.1 packs/poe2-1_0.pack --title "Data pack, client 1.0.1" --latest=false \
     --notes "PoE2 1.0.1 data pack. Install with: python3 tools/get-pack.py"
   ```
4. Run CI again and check that `pack-tests` ran instead of warning.

A changed pack needs a new tag. Never replace the file of a published release: older revisions pin its hash.

## 6. Hot-Path Performance Hygiene

To keep the sweeps fast and 0-ULP bit-exact (benchmarks, measured before the move to 1.0: see [docs/PERFORMANCE.md](docs/PERFORMANCE.md)):

- **Zero `format!()` in hot calc loops:** Use the `const` lookup tables and stack-concat helper in `crates/pob2-calc/src/stat_keys.rs` for damage types, resistances, pools, and ailments.
- **No `HashMap` order leaks:** `ModDB` (`db/mod.rs`, `db/flat_map.rs`) and `Output` (`perform/mod.rs`) use pure-ALU FxHash flat tables internally for `O(1)` lookup, but **every externally visible or `f64`-accumulating iteration must remain sorted or insertion-ordered**.
- **Preserve `ReadTrace` soundness:** Any new stat, condition, multiplier, or actor read added to `phase2/`, `perform/`, `minions.rs`, `offence/`, or `fulldps.rs` must flow through `ModDB` (or be guarded in `Pass1AttrGuard` / `SweepPass2Cache` / `FullDpsPerformGroup`) so incremental sweep caches remain 0-ULP bit-exact.
- **Measure & verify 0-ULP bit-identity:** Run `cargo run --release -p pob2-calc --example phase12_profile` (and optional `--features profile-counters`), then verify bit-identity via `cargo test --release -p pob2-calc --test phase6_sweeps`, `cargo test --release -p pob2-calc --test phase12_pipeline`, and `cargo test --release -p pob2-parity --test phase5`.

## 7. Code Structure & Low-Entropy Engineering Standards

Every PR and commit is programmatically gated by `tools/ci/check_structure.py` (wired into `python tools/ci/check.py scripts` and GitHub Actions on Linux, Windows, and macOS).

### Structural Budgets & Ratchet Policy

| Scope | Budget | Policy |
|---|---|---|
| Production `.rs` files in `crates/` (non-`#[cfg(test)]` lines) | `<= 800` lines | Ratcheted in `tools/ci/structure-ratchet.json` |
| Test `.rs` files in `crates/` (`tests/`, `benches/`, `examples/`, `*_tests.rs`) | `<= 1,000` lines | Ratcheted |
| First-party `.py` files in `tools/` | `<= 800` lines | Ratcheted |
| First-party `.js` / `.ts` / `.mjs` files in `sdk/` and `ui/src/` | `<= 800` lines | Ratcheted |
| Production Rust `fn` bodies in `crates/` | `<= 120` lines | Ratcheted |
| Production Python `def` bodies in `tools/` | `<= 100` lines | Ratcheted |
| `#[allow(clippy::too_many_arguments)]` in production Rust | `0` new | Ratcheted (group arguments into a typed struct) |
| Undocumented production `#[allow(...)]` | `0` new | Ratcheted (require `// allow: <reason>` on same or previous line) |

### The Extract-Before-Extending Law

Legacy monoliths recorded in `tools/ci/structure-ratchet.json` **may only shrink — CI fails if any ratcheted file or function grows by even 1 line**. Before adding new behavior to a file or function at its cap:

1. Extract a cohesive submodule or helper function first so the parent shrinks cleanly.
2. Lock in the improvement by running:
   ```bash
   python tools/ci/check_structure.py --tighten
   python tools/ci/check_structure.py --summary
   ```
3. Never hand-edit `tools/ci/structure-ratchet.json` upward; fix the structure instead.

### Hard-Banned Architectural & Hygiene Invariants (Zero Ratchet)

- **C1 Pure Core & `#![forbid(unsafe_code)]`:** Pure zero-unsafe crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-encyclopedia`, `pob2-sdk`, `pob2-runtime`, `pob2-ggpk`, `pob2-pack`, `pob2-parity`) must declare `#![forbid(unsafe_code)]`, and `pob2-calc` must forbid `unsafe_code` on `wasm32` (with native `unsafe` strictly isolated to `crates/pob2-calc/src/sweep/mod.rs`). Core library crates forbid `std::fs` (except `Pack::open` in `crates/pob2-data/src/pack.rs`), `std::net`, and `std::process`.
- **Core vs. UI Boundary:** `crates/pob2-*` production code must never reference `apps/pob-redux` or `pob-redux.exe` outside the documented `pob2 ui --redux` launcher (`crates/pob2-cli/src/cli/io_cmd.rs`) and divergence verifier (`crates/pob2-parity/src/divergences.rs`).
- **Single Source of Truth & Zero Hardcoding:** Derive item pools, weights, modifier caps, skill stats, and unique properties (such as Divine-rerollable identity stats from `.datc64` + `.csd`) directly from authoritative game data and the compiled `.pack` — never hardcode per-slot mod lists, preferred substrings, or guessed mechanics.
- **Public-Repo Hygiene:** Zero personal Windows paths, LAN IPs, or session cookies anywhere in tracked files.
