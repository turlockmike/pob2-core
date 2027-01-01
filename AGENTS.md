# pob2-core Agent & Contributor Guidelines

See also `CONTRIBUTING.md` and `docs/ARCHITECTURE.md` (section 4 maps each concern to its code and tests).

## Core vs. UI Boundary (Read First!)

- **`crates/pob2-*` + `pob2-cli` (`target/release/pob2.exe`) IS the product.**
  - All build parsing, GGG character JSON import & sync-merge (`pob2_model::merge_character_sync`), calculation, optimization, trade weights, jewel socket density (`sockets`), and CLI commands (`pob2 summary`, `pob2 batch`, `pob2 import-ggg`, `pob2 optimize`, `pob2 weights`, `pob2 sockets`, `pob2 whatif`) belong in `crates/pob2-*` and `pob2-cli`.
  - **Tool-First / Zero-Hand-Querying Rule (Non-Negotiable):** Every equippable PoE2 slot (armour, jewellery, every jewel color `jewel`/`sapphire`/`ruby`/`emerald`, quiver, buckler, all weapon classes, and `squire-*` slots) MUST be supported natively in `pob2-core`. Use `pob2 weights <build> --slot all|gear|jewels|squire|<csv> --currency relative` to compute marginal weights (with `expected_roll`/`typical_score`) & Trade2 links across slots in a single snapshot, and `python tools/pob2-audit.py --compare <A> <B>` for side-by-side build diffs. NEVER hand-craft Trade2 stat filters, eyeball stat weights, or work around a missing slot/mechanic manually — extend `pob2-core` first, add a regression test, rebuild `pob2-cli`, and run the tool!
  - **Minion build sweeps:** Always use `--stat AllDPS` or `--stat FullDPS` (`CombinedDPS` is player-only and returns `0.0` on pure-minion builds). `pob2 upgrade --kind support --group G` automatically targets `main=G` when `--main` is omitted, and the engine structurally filters removed/minion-ineligible supports (`Brutus' Brain`, `Catha's Brilliance`, `Hyrri's Draw`, `Sevira's Devotion`).
- **`apps/pob-redux/` is ONLY an adapted desktop UI shell on top of `pob2-core`.**
  - **NEVER** put domain logic (calc rules, character-sync merging, `<Config>` preservation, sweeps, or trade math) exclusively in `apps/pob-redux/` — put it in `crates/pob2-*` first and have `apps/pob-redux/crates/pob-engine` delegate to it.
  - **NEVER** invoke `pob-redux.exe` as a headless CLI worker or ask scripts/agents to drive the desktop GUI for CLI tasks.
  - **NEVER** rebuild the heavy Tauri desktop app (`apps/pob-redux`) when working on CLI, calc, or model features — build and test `pob2-cli` / core crates directly (`cargo build --release -p pob2-cli`, `pob2.exe --selftest`).
  - Only rebuild/deploy `apps/pob-redux` (via `scripts/deploy-local.ps1`) when intentionally updating the desktop UI itself.

## Core Invariants (Non-Negotiable)

1. **C1 — Pure Cross-Platform Rust:** Core crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-encyclopedia`, `pob2-sdk`, `pob2-runtime`) stay zero-IO (beyond `Pack::open`), zero-network, zero-`std::process`, and WASM-safe, with `#![forbid(unsafe_code)]` on all zero-unsafe crates (`wasm32` forbid on `pob2-calc`).
2. **C2 — Bit-Exact Determinism:** Same `.pack` + `BuildDoc` + query produces identical `f64` outputs across OS, threads, and WASM.
3. **C3 — Zero Silent Drops:** Emit structured `Diagnostic`s and track intentional PoE2 divergences in `docs/divergences.json`.
4. **Structural Discipline & Extract-Before-Extending (Programmatically Enforced by `tools/ci/check_structure.py`):**
   - Budgets: production `.rs <= 800` non-test lines, test `.rs <= 1,000` lines, `tools/*.py <= 800` lines, `sdk/` & `ui/src/` `.js/.ts/.mjs <= 800` lines, production Rust `fn <= 120` lines, production Python `def <= 100` lines, `0` new `#[allow(clippy::too_many_arguments)]`, `0` new undocumented production `#[allow(...)]` (must carry `// allow: <reason>`).
   - Legacy monoliths in `tools/ci/structure-ratchet.json` **may only shrink** — CI fails if any ratcheted file or function grows by even 1 line. Extract a submodule first, then run `python tools/ci/check_structure.py --tighten`.
5. **Fix-on-Sight Bug Rule (Non-Negotiable):** Whenever you discover ANY broken code, test, script, or tool in this workspace, diagnose and fix it immediately without asking permission, add a regression test, verify clippy/tests/selftest pass, and report the fix.
6. **Git Hygiene — Keep `main` Merged & Up to Date:** Never leave verified changes uncommitted or stranded on side branches across sessions. Run clippy/tests/selftest + structural/hygiene checks, commit cleanly, and keep `main` merged and up to date (never leave dirty working trees behind).
7. **Zero Hardcoding — Pure Game Rules & Data-Driven Computation (Non-Negotiable):** Never hardcode per-slot mod lists, preferred mod substrings, stat-threshold heuristics, or guessed mechanics. Always read the authoritative game data (`.pack`, `poe2db_1_0.json`, client `.datc64`, exact currency/skill descriptions) first and derive every pool, constraint, and probability directly from game rules and data. The only permitted exception is an explicitly documented upstream game or data bug (tracked in `docs/divergences.json`).

## Fast Verification Commands

```powershell
# Everything CI runs, in one command (needs packs/poe2-1_0.pack for the pack-backed part)
python tools/ci/check.py

# Structural, C1, boundary & hygiene gate (<1s)
python tools/ci/check_structure.py --summary
python -m unittest tools/ci/test_check_structure.py

# Fast core unit tests (~1-3s)
cargo test -p pob2-model --lib
cargo clippy --offline -p pob2-data -p pob2-model -p pob2-mods -p pob2-tree -p pob2-calc -p pob2-runtime -p pob2-cli --all-targets -- -D warnings

# Build & selftest CLI binary
cargo build --release -p pob2-cli
.\target\release\pob2.exe --selftest --pack .\packs\poe2-1_0.pack

# Live GGG character sync (pure CLI via pob2-core OAuth companion -> pob2.exe import-ggg; zero UI!)
python .\tools\ggg-sync.py --selftest
python .\tools\ggg-sync.py login
python .\tools\ggg-sync.py sync <character> --into <build.xml> --out <build.xml>
```
