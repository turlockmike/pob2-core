# pob2-core

Path of Building 2's calculation engine rewritten from the ground up in Rust—with a typed UI/client SDK, standalone JSON CLI, persistent local server, and a lightweight Reference & Testing UI.

> **Branch status (`rust-rewrite`):** Active ground-up Rust rewrite. The legacy v0 Lua/Python wrapper remains untouched on `main` and is quarantined under `tools/oracle/` here strictly as an offline data source and differential verification oracle.

## Documentation

- [High-Level Design](docs/DESIGN.md) — Vision, goals, capabilities (`CAP-01`–`CAP-13`), performance targets, and architectural constraints (`C1`–`C3`).
- [Feature Specifications](docs/specs/README.md) — Capability dependency graph, vertical-slice implementation phases (Phase 0–7), shared conventions, and per-capability specs (`CAP-01` through `CAP-13`).

## Repository Layout

- `docs/` — Design doc and feature specifications (`CAP-01`–`CAP-13`).
- `crates/` — Rust workspace crates (`pob2-data`, `pob2-model`, `pob2-mods`, `pob2-tree`, `pob2-calc`, `pob2-sdk`, `pob2-cli`).
- `sdk/ts/` — Schema-generated TypeScript/JavaScript client SDK.
- `ui/` — Lightweight Reference & Testing UI (`CAP-13`), built strictly on the `CAP-11` SDK.
- `fixtures/` — Real PoE2 character fixtures (`moonlaif` and archetype corpus) and pinned oracle snapshots.
- `tools/` — Offline data-pack exporter (`CAP-01`), upstream fork sync, and quarantined Lua oracle runner (`CAP-12`).
- `vendor/PathOfBuilding-PoE2/` — Upstream PoB2 (`il-full`) git submodule (offline data source and verification oracle only; never linked at runtime).
