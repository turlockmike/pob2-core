# Contributing to pob2-core

Thank you for contributing to `pob2-core`. Every change must preserve our three core invariants (**C1** pure offline Rust, **C2** bit-exact determinism across OS/WASM/threads, **C3** full provenance & zero silent drops — see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).

## 1. Prerequisites, Source Build & Data Packs

- **Rust:** Stable toolchain `>= 1.85` from [rustup.rs](https://rustup.rs) (`rustup target add wasm32-unknown-unknown` for WASM builds). No `git clone --recursive` or submodules are needed; everything builds using Cargo and crates.io.
- **Node.js:** `>= 20` (for `sdk/ts` and `ui` tests using `node --test`).
- **Bun + Platform WebView:** Required only if building the opt-in PoB Redux desktop app in `apps/pob-redux` (see [apps/pob-redux/README.md](apps/pob-redux/README.md)).

### Quick Clone & Build

```bash
git clone https://github.com/turlockmike/pob2-core.git
cd pob2-core
cargo build --release -p pob2-cli
```

### Obtaining `packs/poe2-0_5.pack` (Developer Options)

Data packs are optional for the pack-free CI subset, and required for parity and full calc integration tests (`$POB2_PACK` overrides the search path). Schema-2 `.pack` files embed compiled `parser-rules` and `config-rules`, so sidecar JSON files are optional.

- **Option A — Download prebuilt pack (with SHA-256 verification):**
  ```bash
  python3 tools/get-pack.py
  ```
- **Option B — Build directly from a Steam / Standalone PoE2 install (~2 seconds, pure Rust):**
  ```bash
  cargo run --release -p pob2-ggpk -- build-pack
  # Or pass an explicit game directory:
  cargo run --release -p pob2-ggpk -- build-pack --poe2 "D:\SteamLibrary\steamapps\common\Path of Exile 2"
  ```
- **Option C — Build from an open-source `PathOfBuilding-PoE2` Lua checkout (requires `luajit`):**
  ```bash
  cargo run --release -p pob2-pack -- build --fork path/to/PathOfBuilding-PoE2
  ```

### Building the Opt-In Desktop App (PoB Redux)

`pob2 ui` launches the lightweight Reference & Testing UI in your browser by default. To build the full native Tauri 2 + Svelte 5 desktop app adapted from [PoB Redux](https://github.com/pobredux/pob-redux) (MIT) on pure-Rust `pob2-core`:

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

### Documentation & Core Invariants

- **[Architecture & File Map](docs/ARCHITECTURE.md)** — Crate dependency graph, Static Parity vs. PoE2-Native Realism/Combo modes, C1–C3 invariants, and the full modular directory map.
- **[High-Level Design](docs/DESIGN.md)** — Vision, capabilities (`CAP-01`–`CAP-13`), performance budgets, and architectural constraints (`C1`–`C3`).
- **[Feature Specifications](docs/specs/README.md)** — Per-capability contracts (`CAP-01` through `CAP-13`) and `@spec` traceability rules.
- **[PoE2 0.5.5 Mechanics Encyclopedia](docs/POE2-MECHANICS-ENCYCLOPEDIA.md)** & **[Divergences Ledger](docs/divergences.json)** — Verified PoE2 `0.5.5` rules and every intentional `oracle_bug` / `beyond_pob` divergence.
- **[Phase 12 Performance Profile](docs/PHASE12-PROFILE.md)** & **[Overlay Format](docs/OVERLAY-FORMAT.md)** — Empirical hot-path profiling and custom JSON pack overlay schema.

1. **C1 — Pure Cross-Platform Rust:** Zero Lua/LuaJIT/Python/C at runtime; identical core crates across Linux, Windows, macOS, and `wasm32-unknown-unknown` (`494,561 / 494,561` parity metrics GREEN, **22.9×** faster full-tree `power-report` & **13.8×** faster `FullDPS` sweeps at 0-ULP bit-exactness).
2. **C2 — Bit-Exact Determinism:** Same `.pack` hash + `BuildDoc` + query produces identical IEEE-754 `f64` bits across OS, thread count, and native vs. WASM (`libm`, insertion-ordered `ModDB`, sorted deterministic iteration).
3. **C3 — Transparent, Verifiable Semantics:** Zero silent drops (structured `Diagnostic`s), built-in modifier provenance breakdowns, and `pob2-trace` (`Code -> Test -> Spec -> Design`) enforced at `0` violations.

## 2. Building & Testing

### Linux / macOS

```bash
# Lint (0 warnings enforced)
cargo clippy --workspace --all-targets -- -D warnings

# Build release binaries
cargo build --release -p pob2-cli -p pob2-pack -p pob2-ggpk -p pob2-trace -p pob2-parity

# Pack-free test suite (identical to GitHub Actions CI — works without packs/)
bash tools/ci/test-no-pack.sh

# Full Rust tests (requires packs/poe2-0_5.pack)
cargo test --release -p pob2-model -p pob2-mods -p pob2-calc -p pob2-sdk -p pob2-cli -p pob2-wasm -- --test-threads=1

# Phase 5 parity & cross-platform determinism gate (requires packs/poe2-0_5.pack)
cargo test --release -p pob2-parity --test phase5 -- --test-threads=1

# CLI self-test & @spec traceability gate (must be 0 violations)
./target/release/pob2 --selftest
./target/release/pob2-trace --root .

# TypeScript SDK & Reference UI tests
node --test sdk/ts/test/*.test.js
node --test ui/test/*.test.js

# Opt-in PoB Redux desktop UI verification (requires Bun + packs/poe2-0_5.pack)
(cd apps/pob-redux && bun test tests/ui-contracts.test.ts && bun run check && bun run build && cargo clippy --workspace --all-targets -- -D warnings && cargo test --release -p pob-engine -- --nocapture --test-threads=1)
```

### Windows (PowerShell)

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p pob2-cli -p pob2-pack -p pob2-ggpk -p pob2-trace -p pob2-parity
# Pack-free unit/integration tests (or run tools/ci/test-no-pack.sh in Git Bash / WSL)
cargo test --release -p pob2-mods --test moddb
cargo test --release -p pob2-encyclopedia
.\target\release\pob2.exe --selftest
.\target\release\pob2-trace.exe --root .
```

> **Line Endings:** `.gitattributes` pins fixture/snapshot text files to `LF` so SHA-256 determinism fingerprints match across Windows and Unix. Do not override `eol=lf` on `fixtures/**`.

### WebAssembly (`wasm32-unknown-unknown`)

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown -p pob2-wasm
```

All core math crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-encyclopedia`, `pob2-sdk`) must remain `wasm32`-clean: no `std::fs`, no `std::net`, and use `libm::*` instead of platform `f64::{powf, exp, ln, ceil, floor}` where cross-platform transcendental determinism applies.

## 3. Adding or Verifying a PoE2 `0.5.5` Skill, Support, Unique, or Mechanic

Follow this 3-step zero-trust recipe for every new or updated mechanic:

### Step 1: Verify the Live PoE2 `0.5.5` Game Data First (Never Blindly Trust PoB2)

Legacy PoB2 still carries stale PoE1 branches, missing `statMap` entries, and pre-rework formulas. Before writing code:

1. Check the live client `.datc64` stat IDs/values and `.csd` stat descriptions (via `pob2-ggpk` or the extracted `0.5.5` pack) and cross-check [docs/POE2-MECHANICS-ENCYCLOPEDIA.md](docs/POE2-MECHANICS-ENCYCLOPEDIA.md) and [docs/SKILL-AND-STAT-CONSUMPTION-AUDIT.md](docs/SKILL-AND-STAT-CONSUMPTION-AUDIT.md).
2. Confirm whether the stat is:
   - Already mapped by the pack's `statMap` (check whether `pob2-calc` consumes the resulting stat key),
   - Dropped into `skill.unmapped_stat` (needs an entry in `crates/pob2-calc/src/mechanics/supports.rs`),
   - A skill `preDamageFunc` / special hook (belongs in `crates/pob2-calc/src/hooks/`), or
   - An unparsed item/unique/tree text line (belongs in `crates/pob2-mods/src/poe2_ext.rs` or `poe2_ext_items.rs`).
3. Note exact runtime assumptions (e.g., max stages, sustained stacks, full charge distance) when a mechanic depends on dynamic combat state.

### Step 2: Implement Modularly with `@spec` Tags & Co-Located Tests

1. Place the implementation in a focused module — avoid growing monolith files:
   - **Skill hooks (`preDamageFunc`):** `crates/pob2-calc/src/hooks/{channeling,explode,combat,...}.rs`, registered in `NATIVE_HOOKS` inside `crates/pob2-calc/src/hooks/mod.rs`.
   - **Zero-trust `0.5.5` mechanics & unmapped gem stats:** `crates/pob2-calc/src/mechanics/{chains_and_area,supports,...}.rs`.
   - **Item / unique / rune mod-parser rules:** `crates/pob2-mods/src/poe2_ext_items.rs` (tree/keystone/general rules in `poe2_ext.rs`).
2. Quote the exact PoE2 `0.5.5` gem/item description and any modelling assumption in a doc comment right above the function or table entry.
3. Add a valid `// @spec <CAP-NN#section>` comment directly above **every** new function, helper, and `#[test]` (see [docs/specs/README.md](docs/specs/README.md) §5.8). Every `@spec` anchor cited by production code must also be cited by at least one test.
4. Add co-located unit tests in the module (fast, pack-free whenever possible) **plus** an end-to-end integration test in `crates/pob2-calc/tests/` exercising the real `0.5.5` pack. If you add a new unit test in `pob2-cli` or `pob2-wasm` that opens `packs/poe2-0_5.pack`, also add its path to `PACK_UNIT_TESTS` in `tools/ci/test-no-pack.sh`.

### Step 3: Run Every Verification Gate

Before opening a PR or pushing, all of the following must pass with **0 warnings and 0 violations**:

1. `cargo clippy --workspace --all-targets -- -D warnings`
2. `cargo build --release --target wasm32-unknown-unknown -p pob2-wasm`
3. `./target/release/pob2-trace --root .` (`RESULT: PASS`, 0 violations)
4. `bash tools/ci/test-no-pack.sh`
5. `cargo test --release -p pob2-model -p pob2-mods -p pob2-calc -p pob2-sdk -p pob2-cli -p pob2-wasm -- --test-threads=1`
6. `cargo test --release -p pob2-parity --test phase5 -- --test-threads=1`
7. `./target/release/pob2 --selftest`
8. `node --test sdk/ts/test/*.test.js && node --test ui/test/*.test.js`

## 4. `docs/divergences.json` Policy

[docs/divergences.json](docs/divergences.json) (`CAP-12 §8`) is the binding ledger of every intentional difference between `pob2-core` and the legacy Lua PoB2 oracle:

- **Never silently loosen a parity tolerance or ignore a diff.**
- Whenever a change alters any metric that PoB2 also computes — either fixing a PoB2 bug (`"kind": "oracle_bug"`, e.g. PoE1 breaking Ward vs. PoE2 Runic Ward) or implementing a real PoE2 `0.5.5` mechanic PoB2 leaves blank/unmapped (`"kind": "beyond_pob"`, e.g. Shield Charge distance `MORE`, unmapped `0.5.5` support gems, Incinerate Fuel max-stage cap) — add an entry to `docs/divergences.json` with:
  - Stable dotted `id` (`oracle_bug.<name>` or `beyond_pob.<name>`),
  - Exact `scope` (`corpus`, `metrics`, `applies_when`),
  - Clear `justification` citing the `0.5.5` rule,
  - Concrete `evidence` (upstream Lua location, Rust file/symbol, Rust test name),
  - `allowed` policy, `parity_impact`, `introduced_in`, and `review_by`.
- Unregistered diffs fail the CAP-12 parity gate by design.

## 5. Feature Recipes ("How Do I Add X?")

### Recipe A: `// @spec` & `pob2-trace` in 60 Seconds

Every function, helper, and `#[test]` in Rust (and exported/top-level helper in `ui/src/*.js`) must carry a `// @spec` tag right above its signature, pointing at an existing heading/anchor in `docs/specs/CAP-NN.md`:

```rust
// @spec CAP-08#6.3
pub fn calc_my_mechanic(db: &ModDB) -> f64 { ... }

#[test]
// @spec CAP-08#6.3
fn my_mechanic_scales_linearly() { ... }
```

- Browse valid anchors in `docs/specs/CAP-01.md`..`CAP-13.md` (or check `./target/release/pob2-trace --root .`, which prints the exact file/line/rule for any `R1`–`R5` violation).
- Rule **R5**: every anchor cited by production code must also be cited by at least one `#[test]`.

### Recipe B: Add a New Config Toggle or Condition

1. Whitelist the config key in `crates/pob2-calc/src/config.rs` (so it never triggers a spurious `config.unsupported_option` diagnostic).
2. Wire its condition/multiplier mapping in `crates/pob2-calc/src/mechanics/conditions.rs` (or `perform/buffs.rs` / `perform/enemy.rs` for core PoB2 options).
3. Add a `@spec`-tagged test in `crates/pob2-calc/tests/phase11_mechanics.rs` asserting both the toggle's numeric effect and that default-off leaves existing builds bit-identical.

### Recipe C: Add a New RPC / SDK Method End-to-End

Because `pob2-cli`, `pob2-wasm`, and `pob-redux` all share `pob2-runtime`, adding one method ships everywhere at once:

1. **Wire contract (`crates/pob2-sdk/`):** Add request/response structs (deriving `Serialize`/`Deserialize` + `JsonSchema` where applicable) and register the method name/capability.
2. **Engine handler (`crates/pob2-runtime/src/`):** Implement the handler in the matching submodule (`calc.rs`, `sessions.rs`, `search.rs`, `phase6.rs`, or `engine.rs`) and add its arm to the central RPC dispatcher in `crates/pob2-runtime/src/engine.rs`. Keep it `wasm32`-clean (no `std::fs`, use `crate::clock` instead of `std::time::Instant`).
3. **TypeScript SDK (`sdk/ts/src/index.js`):** Add the thin typed client method forwarding to `this.call('<method>', params)` and add a test in `sdk/ts/test/`.
4. **CLI subcommand (optional, `crates/pob2-cli/src/cli/`):** Wire CLI flags in `args.rs` and dispatch in `inspect.rs`, `sweeps.rs`, or `io_cmd.rs`.
5. **Verify:** Run `cargo test --release -p pob2-sdk -p pob2-runtime -p pob2-wasm`, `cargo build --release --target wasm32-unknown-unknown -p pob2-wasm`, and `node --test sdk/ts/test/*.test.js`.

### Recipe D: Add a New Panel to the Reference UI (`ui/`)

1. Put pure zero-DOM logic/formatting helpers in the appropriate pure module (`ui/src/format.js`, `tree.js`, `calcs.js`, `sweeps.js`, or `phase10.js`) and re-export them from `ui/src/app.js`.
2. Put DOM rendering in `ui/src/render_*.js` (or add a new `ui/src/render_<feature>.js`), register any cross-panel hooks via the late-bound `UI` object in `ui/src/render_core.js` to keep imports strictly acyclic, and add any new filename to `PUBLIC_MODULES` or `INTERNAL_MODULES` in `ui/build.mjs`.
3. Rebuild and verify: `node ui/build.mjs` (enforces the 4-file `ui/dist/` + strict CSP + `./sdk.js`-only import invariant) and `node --test ui/test/*.test.js`.

### Recipe E: Add a PoE2 Encyclopedia Entry or PoE1-Trap Rule

1. Edit `crates/pob2-encyclopedia/data/poe2_mechanics_0_5_5.json` with verified `summary`, `poe2_formula`, `poe1_difference`, `engine_stats` (must match real stat names in `crates/pob2-calc/src/`), `sources`, and `traps`.
2. Run `cargo test --release -p pob2-encyclopedia` — it automatically verifies JSON schema, trap regex matches/false-positive safety, and that every `engine_stats` name exists in `pob2-calc`.

### Recipe F: Build or Refresh `.pack` for a New PoE2 Patch Directly from Steam / Standalone `.ggpk`

No PoB2 Lua installation is required. On a machine with PoE2 installed:

```bash
# 1. Build a self-contained schema-2 packs/poe2-0_5.pack directly from your PoE2 install
#    (auto-detects Steam / Standalone PoE2, or pass --poe2 "<Path of Exile 2 dir>")
cargo run --release -p pob2-ggpk -- build-pack

# 2. Or build & verify against an explicit reference pack / custom JSON overlays
cargo build --release -p pob2-ggpk
./target/release/pob2-ggpk verify-pack \
  --poe2 "C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2" \
  --schema crates/pob2-ggpk/schemas/poe2-0.5.5h.schema.json \
  --semantics crates/pob2-ggpk/schemas/skill-stat-map-0.5.5h.json \
  --uniques-catalog crates/pob2-ggpk/schemas/uniques-0.5.5h.json \
  --out packs/poe2-new.pack
  # (repeat --overlay <custom.json> for patch-day hotfixes; see docs/OVERLAY-FORMAT.md)

# 3. Verify corpus calc parity against the previous pack
./target/release/pob2-ggpk verify-corpus --pack packs/poe2-new.pack
```

If GGG changes a `.datc64` table layout in a major patch, run with `--audit-schema` to pinpoint the changed column offsets and drop an updated `crates/pob2-ggpk/schemas/poe2-<ver>.schema.json`.

### Recipe G: Dump the Spectre List (Monster Data) from a `.pack`

```bash
cargo run --release -p pob2-data --example dump_spectres -- packs/poe2-0_5.pack target/spectres.json
```

Writes one JSON array, one spectre per line: `id`, `name`, `category`, `tags`, `spirit`, `companionSpirit`, `life`/`damage` multipliers, `skills` (`[{id, name}]`; `name` is empty for monster-only skills), and `stats` (resists, armour/evasion/ES, attack time/range, crit, move speed, weapon types, `modList`, `spawnLocation`). Omit the output path to print to stdout.

- Client fields come from `MonsterVarieties`, `MonsterTypes` and `MonsterResistances` (`build_monsters_section` in `crates/pob2-ggpk/src/build_pack/world.rs`). `spirit` = `floor((ExperienceMultiplier/100)^0.75 * 50)`.
- `category`, `tags`, weapon types, extra skills and `modList` come from PoB2's spectre overlay, which also supplies the bindable-spectre allow-list: the 0.5.5h pack has 617 spectres, while the raw `NotSpectre` filter alone passes ~1,500 monsters.
- Refresh the pack first (Recipe F) after a patch, or the dump is the old patch's data.

## 6. Hot-Path Performance Hygiene (Phase 12 Rules)

To preserve our Phase 12 speedups (**22.9×** faster full-tree `power-report` and **13.8×** faster `FullDPS` sweeps at 0-ULP bit-exactness — see [docs/PHASE12-PROFILE.md](docs/PHASE12-PROFILE.md)):

- **Zero `format!()` in hot calc loops:** Use the `const` lookup tables and stack-concat helper in `crates/pob2-calc/src/stat_keys.rs` for damage types, resistances, pools, and ailments.
- **No `HashMap` order leaks:** `ModDB` (`db/mod.rs`, `db/flat_map.rs`) and `Output` (`perform/mod.rs`) use pure-ALU FxHash flat tables internally for `O(1)` lookup, but **every externally visible or `f64`-accumulating iteration must remain sorted or insertion-ordered**.
- **Preserve `ReadTrace` soundness:** Any new stat, condition, multiplier, or actor read added to `phase2.rs`, `perform/`, `minions.rs`, `offence/`, or `fulldps.rs` must flow through `ModDB` (or be guarded in `Pass1AttrGuard` / `SweepPass2Cache` / `FullDpsPerformGroup`) so incremental sweep caches remain 0-ULP bit-exact.
- **Measure & verify 0-ULP bit-identity:** Run `cargo run --release -p pob2-calc --example phase12_profile` (and optional `--features profile-counters`), then verify bit-identity via `cargo test --release -p pob2-calc --test phase6_sweeps`, `cargo test --release -p pob2-calc --test phase12_pipeline`, and `cargo test --release -p pob2-parity --test phase5`.
