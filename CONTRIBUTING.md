# Contributing to pob2-core

Thank you for contributing to `pob2-core`. Every change must preserve our three core invariants (**C1** pure offline Rust, **C2** bit-exact determinism across OS/WASM/threads, **C3** full provenance & zero silent drops — see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).

## 1. Prerequisites & Tooling

- **Rust:** Stable toolchain `>= 1.85` (`rustup target add wasm32-unknown-unknown` for WASM builds).
- **Node.js:** `>= 20` (for `sdk/ts` and `ui` tests using `node --test`).
- **Data Pack (optional for pack-free CI, required for parity & full calc integration tests):** Place `packs/poe2-0_5.pack` (plus `parser-rules.json` / `config-rules.json` if using legacy sidecar rules) in `packs/`, or set `$POB2_PACK`.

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
