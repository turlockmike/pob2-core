# CAP-11 — Interfaces, UI SDK & Cross-Platform Distribution (Library, SDK, CLI & Server)

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-11**: an embeddable Rust library usable by native apps, web backends and WebAssembly builds; a first-class **UI & Client SDK** (typed client surface, schema-versioned contracts and UI-ready primitives: passive tree layout geometry, live hover what-if diffs, incremental edit/undo sessions, search and structured breakdown trees); one standalone CLI binary (`pob2`) with stable, schema-versioned JSON for inspection, summaries, breakdowns, socket-group management, search (nodes, gems, items, mods), what-if deltas, Node Power sweeps, real tree/build mutations and export; a persistent warm server over portable transports (stdio, OS-native local IPC, loopback-only HTTP/WebSocket JSON-RPC); and self-contained installation on Windows, Linux and macOS (x86_64 and ARM64) with data-pack discovery and self-test diagnostics. Serves Goal 4 (UI SDK and agent ergonomics), Goal 5 (effortless cross-platform installation) and the DESIGN §4 rows for cold start (< 100 ms), build load (< 50 ms) and warm summary (< 5 ms). Bound by C1 (single pure-Rust binary per platform, zero external runtime, offline: inputs are local files/stdin, listeners are loopback/IPC only), C2 (every surface returns the same bits for the same input on every platform; reads never mutate a Snapshot) and C3 (diagnostics travel with every result; the SDK never computes or rounds game values itself).

## 2. Goals
1. **Drop-in for v0.** Every v0 command, flag, RPC method, stat selector and result key (`pob2-core/bin/pob2`, `lua/server.lua`, `lua/pob2core/init.lua`) keeps its name and meaning, so existing agent prompts and the v0 test suite run unchanged against the Rust binary.
2. One envelope, one error taxonomy, one diagnostics shape (README §5.3) across library, SDK, CLI and every RPC transport.
3. The CLI is a thin client of the library; the server is the same library behind a framing loop; the SDK is the typed client of that same method set. No behaviour exists only in one surface.
4. **Building a UI is plumbing-free.** A third-party developer renders a passive tree, live hover deltas, an undoable edit session and a stat breakdown using only SDK calls and the JSON Schema, with zero game math and zero protocol code of their own. CAP-13 is the proof: it uses nothing else.
5. **Install in one step on every tier-1 platform** (README §5.7): download or package-manager install of one executable, run `pob2 --selftest`, done; no Lua, Python, Node, JVM, .NET or VC++ redistributable required.
6. Outputs are concise by default and expandable on request (`--fields`, `breakdown`, `--diagnostics full`); agents and UIs never scrape human text.

## 3. Non-goals
- Non-loopback network listeners, TLS, or any remote-access mode. Remote access is a caller's proxy concern (C1); the binary refuses to bind a non-loopback address.
- Any outbound network connection from `pob2` or the SDK: no downloading GGG characters or PoB share links, no update checks, no telemetry (C1). Installers and package managers are external tools that fetch release artifacts; the installed binary is offline.
- Widgets, rendering, styling or windowing in the SDK or core crates. The SDK returns data (coordinates, values, trees); drawing belongs to the UI (CAP-13 or third-party). Zero GUI dependencies in `pob2-core`, the SDK and the CLI.
- Game math in the SDK: no rounding, summing, scaling or inferring stat values client-side. Every number a UI shows comes from an engine result (C3).
- Human-formatted tables or colour output in the CLI. `--pretty` only indents JSON.
- Authentication beyond OS IPC permissions (socket mode / pipe ACL) and the loopback session token (§7.1).
- Mobile and browser-only hosting as tier-1 install targets; the WASM build runs in desktop browsers on tier-1 platforms (§5.4) but carries no install budget.

## 4. Library surface (contract, not code)

| Area | Operations | Notes |
|---|---|---|
| Pack | open pack (explicit path or discovery §10.3), header/info, hash, list tree versions | Read-only, shared across threads (CAP-01). |
| Build | import (XML / share code / GGG JSON / GGG Build Planner `.build`, auto-detected), export (XML, share code, GGG `.build`), BuildDoc edits | CAP-02; returns BuildDoc + diagnostics. |
| Session | create session over a pack; load build ⇒ `build_id`; drop build | Holds one current Snapshot per build (CAP-09). |
| Evaluate | summary, groups, info, outputs by key, breakdown of a stat | CAP-08; provenance only when requested. |
| Configure | list/get schema options, set config (commit), evaluate with overrides (no commit) | CAP-10. |
| Optimise | whatif, node power, path power, upgrade sweeps, shard | CAP-09; cancellation + deadline + progress events. |
| Mutate | allocate, deallocate, set main group, set Full DPS groups, set gem/support, replace item/rune, set config | Commit = new BuildDoc + new Snapshot (copy-on-write). |
| Layout | tree layout geometry, per-build tree state, node detail | Pack data (CAP-01/04) + EffectiveTree; §5.3. |
| Edit session | open, apply edits, undo, redo, diff revisions, commit | Revisions are Snapshots (CAP-09); §5.3. |
| Search | text search across domains (§8) | Pack indexes; node results annotated with build `dist` when a build is given. |
| Capabilities | protocol/schema versions, method and feature list, platform, pack hash | SDK handshake (§5.2). |

Every operation returns `(result, diagnostics)`; errors use the §9 taxonomy. The library never prints, never exits the process, never opens a network socket and never reads the environment except where a caller passes it through (pack discovery is a separate, explicit library call that the CLI invokes).

## 5. UI & Client SDK

### 5.1 Packages

| Package | Form | Engine location | Transports |
|---|---|---|---|
| `pob2-sdk` (Rust crate) | typed requests/responses, transport clients, edit-session bookkeeping, layout cache | in-process (links `pob2-core`) or remote | in-process, stdio child, local IPC, loopback WebSocket/HTTP |
| `pob2-wasm` | `pob2-core` + SDK compiled to `wasm32` | in the browser page or a worker | in-process (pack supplied as bytes by the host page) |
| `@pob2/sdk` (TypeScript/JavaScript) | typed client generated from `pob2 schema`; ESM, no runtime dependencies | remote, or `pob2-wasm` | loopback WebSocket/HTTP, WASM in-process |

All three expose the same method names, params and result types as the server (§7.2). Types are **generated** from the JSON Schema emitted by `pob2 schema`, never hand-written, so the schema diff gate (§15 item 4) covers every SDK. A typed local client for any other language is a JSON-RPC client plus the schema; nothing else is needed for conformance.

### 5.2 Contracts and versioning
- Wire protocol: v0 framing `{"id","method","params"}` → `{"id","result","ms"}` / `{"id","error"}`; an optional `"jsonrpc":"2.0"` member is accepted and echoed, so stock JSON-RPC 2.0 clients work. Batches (JSON arrays) are accepted on HTTP and WebSocket.
- `capabilities` (alias `hello`) returns `{protocol: "pob2-rpc/1", schemas: ["pob2/1"], methods[], features[], version, pack_hash, tree_versions[], platform: {os, arch}, transport, limits: {max_request_bytes, max_batch}}`. `features` names optional capabilities (`breakdown`, `tree_layout`, `edit_session`, `hover_delta`, `heatmap`, `nodepower`, `upgrade`, `subscribe`, `export`) so a UI enables only what the running binary implements; calling an absent method returns `unsupported` (§9), never a partial guess.
- Schema compatibility: within `pob2/1` changes are additive only (new optional fields, new methods, new enum members on enums marked open). The SDK rejects a major mismatch at handshake with `sdk.schema_mismatch` and tolerates unknown fields. Every result carries `schema`.
- Identity: every result derived from build state echoes `build_id` and `snapshot_id` (and `revision` inside edit sessions) so UIs drop stale responses deterministically.

### 5.3 UI-ready primitives

| Method | Params | Result | Rules |
|---|---|---|---|
| `tree_layout` | `tree_version` | `{tree_version, layout_hash, bounds, nodes[{id, name, type, x, y, group, orbit, orbit_index, ascendancy?, class_start?, icon_key, is_jewel_socket, is_attribute}], edges[{a, b, kind: line\|arc, arc?: {cx, cy, r, from_angle, to_angle}}], groups[{id, x, y, orbits[]}], ascendancies[{name, origin_offset, bounds}], classes[{name, start_node}]}` | Coordinates in pack units, identical to the fork's node positions after CAP-01 normalisation; ordering by id; content-addressed (`layout_hash` = f(pack hash, tree version)) so UIs cache it indefinitely. No sprites or styling. |
| `tree_state` | `build`, optional `revision`, `mode` | `{nodes[{id, allocated, weapon_set: 0\|1\|2, source: allocated\|granted\|instilled\|jewel\|class_start, attribute_choice?, reachable, dist, path_cost}], points: {normal, ascendancy, secondary, ws1, ws2, available}, jewels[{socket, item}], diagnostics}` | From the CAP-04 EffectiveTree; `dist`/`path_cost` for alloc mode 0, 1 or 2 (`mode`, default 0). |
| `node_detail` | `build`, `node`, optional `mode` | `{id, name, stats[{line, parse_status, mods[]}], effective_stats, path[], path_cost, orphans_if_removed[]}` | Text is the pack's normalised text; parse status from CAP-03; `effective_stats` after jewel transforms. |
| `hover_delta` | `build`, `node` or `edits[]`, `stats[]`, optional `coalesce` | CAP-09 `DeltaResult` + `{path[], path_cost, snapshot_id}` | Adding an unallocated node evaluates its shortest path (CAP-09 path value); removing evaluates its orphans. With `coalesce`, a newer request with the same key cancels the older in-flight one (`cancelled`, no result): latest-wins for pointer motion. |
| `heatmap` | `build`, `stat`, optional `max_depth`, `per_point`, `filters` | CAP-09 `SweepResult` + `scale: {min, max, p50, p95}` | Raw values only; colour mapping is the UI's job. `scale` quantiles use a fixed nearest-rank rule over the returned rows. |
| `breakdown_tree` | `build`, `stat`, optional `actor` | CAP-08 Breakdown with a stable `node_id` per tree entry, `label`, `value`, `children[]`, `source: {kind: tree_node\|item\|rune\|gem\|config\|base\|buff\|derived, ref}` | `source.ref` uses the same ids as `tree_layout`, `inspect` and `groups`, so a UI can link a row to the node, item or gem it came from. |
| `session_open` | `build` | `{session, revision: 0, snapshot_id}` | One linear history per session; several sessions per build allowed. |
| `session_apply` | `session`, `base_revision`, `edits[]` (CAP-09 `Edit` list) | `{revision, snapshot_id, summary_delta (default stats), diagnostics}` | `base_revision` ≠ current ⇒ `conflict`. Applying after an undo discards the redo tail. |
| `session_undo` / `session_redo` | `session` | `{revision, snapshot_id}` | Pointer move only; revisions keep their Snapshots, bounded by `--history N` (default 256; oldest evicted with `session.history_evicted`). |
| `session_diff` | `session`, `from`, `to` | `{edits[], build_diff (BuildDoc paths changed), output_deltas}` | Deterministic edit order. |
| `session_commit` | `session` | `{build_id, snapshot_id}` | Publishes the current revision as the build's Snapshot under the §7.3 atomic rule. |
| `subscribe` | `build` or `session` | stream of `snapshot_changed {build_id, snapshot_id, cause}` notifications | WebSocket, stdio and IPC only; lets an agent and a UI share one live build. |
| `progress` (notification) | — | `{id, done, total, partial_rows?}` | Emitted for sweeps when the request sets `stream: true`; the final result is identical with or without streaming. |

### 5.4 WASM and browser rules
- `pob2-wasm` produces bit-identical results to the native build for the same pack and query (C2); the pack is passed in as bytes (a user-picked file or a same-origin static asset), never fetched by the engine.
- Threading: Web Workers with shared memory when the page is cross-origin isolated; single-threaded otherwise (`platform.feature_unavailable`, info). Thread count never changes results (CAP-09 §8).
- WASM latency and memory are tracked by CAP-12, not gated.

### 5.5 SDK behavioural rules
- The SDK caches only content-addressed data (`tree_layout` by `layout_hash`, search indexes by `pack_hash`) and drops responses whose `snapshot_id`/`revision` is older than the latest it has seen for that build/session (`sdk.stale_response`, info).
- Transport choice never changes results: in-process, stdio, IPC, HTTP, WebSocket and WASM produce byte-identical result JSON minus `ms`/`wall_ms`.
- Reconnect: on transport loss the SDK surfaces `cli.daemon_unreachable`; it never silently replays mutations.

## 6. CLI (`pob2`)

### 6.1 Inputs
`BUILD` is a PoB2 XML export, a GGG character-API JSON (`{"character":{…}}` or bare), a GGG in-game Build Planner `.build` JSON, a PoB build code, or `-` for stdin; detection follows CAP-02 (`<PathOfBuilding2` ⇒ XML, GGG character JSON ⇒ GGG, Build Planner JSON ⇒ `.build`, base64url text ⇒ code). With `--socket ENDPOINT` (or `$POB2_SOCKET`) one-shot commands are forwarded to a running server and `BUILD` may be `.` = "the build the server already has loaded". `ENDPOINT` is a Unix socket path on Linux/macOS or a named pipe (`\\.\pipe\NAME` or bare `NAME`) on Windows. `.` without a reachable server ⇒ usage error, as in v0. File paths accept the platform's native form (Windows drive letters, UNC and long paths included) and non-ASCII names.

### 6.2 Commands

| Command | v0? | Purpose / key flags |
|---|---|---|
| `summary BUILD` | yes | `--main G` (index or gem/label substring), `--fulldps 4,8\|all\|none`, `--config k=v` (repeatable; `true`/`false`/number/string coercion as v0), `--preset mapping\|boss\|pinnacle\|uber` (CAP-10), `--fields` |
| `groups BUILD` | yes | socket groups: `index, label, slot, enabled, includeInFullDPS, gems[], main` |
| `whatif BUILD` | yes | `--add ID[,ID]`, `--remove ID[,ID]`, `--stat S` (repeatable), `--fast`, `--no-fulldps`; Rust adds `--item SLOT=FILE`, `--rune SLOT:IDX=NAME`, `--gem G:IDX=NAME[@LVL/Q]`, `--support G=NAME`, `--anoint NOTABLE`, `--config k=v` (all compose into one CAP-09 overlay) |
| `nodepower BUILD` | yes | `--stat S`, `--limit N`, `--workers N` (Rust: threads), `--max-depth D`, `--allocated`, `--fast`, `--no-fulldps`; Rust adds `--type`, `--keyword`, `--path` (path values), `--attribute-options` |
| `search BUILD QUERY` | yes | `--limit N` (default 20); Rust adds `--in nodes\|gems\|items\|uniques\|bases\|mods\|runes\|config` (default nodes, v0 behaviour); BUILD optional for non-node domains |
| `export BUILD` | yes (RPC) | `--format xml\|code\|build` (default xml: v0 returns PoB2 XML text from `build:SaveDB`, whose `"code"` argument is only a file-name label; `build` exports Phase 7 GGG Build Planner `.build` JSON) |
| `serve` | yes | `--socket ENDPOINT`, `--stdio` (default when no listener is given), `--http 127.0.0.1:PORT` (loopback only; port 0 = ephemeral), `--allow-origin ORIGIN`, `--workers N`, `--history N` (§7) |
| `call METHOD [JSON]` | yes | one RPC against a running server (`--socket` or `--http`) |
| `info BUILD` | RPC | class, ascendancy, level, treeVersion, allocatedNodes, mainSocketGroup, source, load_ms |
| `inspect BUILD` | new | items, runes, gems, tree allocation, config with resolution status per id |
| `breakdown BUILD STAT` | new | CAP-08 provenance for one output key / `Minion.<key>`; `--tree` returns the §5.3 `breakdown_tree` shape |
| `config list\|get\|explain` | new | schema options (filter by section/keyword/relevant-to-build), current values, gate status |
| `allocate` / `deallocate` | RPC | `--ids`; mutate and print `info`; `--out FILE` writes the mutated build (XML/code) |
| `upgrade anoint\|support\|item\|rune\|config BUILD` | new | CAP-09 upgrade sweeps |
| `tree-layout [VERSION]` | new | §5.3 `tree_layout` as JSON, for static UIs and caching |
| `schema [TYPE]` | new | JSON Schema of every request, result and notification type; the SDK code-generation source |
| `pack list\|which` | new | discovered packs with path, hash, tree versions; `which` prints the pack that would be chosen and why (§10.3) |
| `ui` | new | launches the CAP-13 Reference & Testing UI (contract in CAP-13) |
| `encyclopedia QUERY` | new | Phase 9: offline, patch-versioned PoE2 Mechanics Encyclopedia lookup (`pob2 encyclopedia <query>`, `--topic ID`, `--check-trap TEXT`, `--status live\|redesigned\|1.0\|poe1-only`, `--category C`, `--limit N`, `--json`), PoE1-vs-PoE2 status, exact formulas & linked engine stat keys. Pack-free (catalog embedded in the binary); `--json` prints the `encyclopedia` RPC result; exit 3 when `--check-trap` finds a PoE1 rule or known false claim |
| `--selftest` | yes | §11 |
| `--version` | new | `{version, schema, protocol, target, pack_hash?}` |

### 6.3 Output envelope
One JSON object per invocation on stdout (compact, `--pretty` to indent), always UTF-8 without BOM and with `\n` line endings on every OS, independent of the Windows console code page. Rust adds three top-level keys to every v0 result object, never renaming v0 keys: `schema` (`"pob2/1"`), `pack_hash`, `diagnostics` (list; `--diagnostics none|errors|full`, default `errors+warnings`). The CLI adds `wall_ms` exactly like v0. Non-finite numbers are emitted as `null` with an `output.non_finite` diagnostic (v0 silently dropped them, which C3 forbids).
Exit codes, identical on every platform: 0 success; 1 structured error (`{"error":{code,message,…}}` on stdout, as v0); 2 usage error (message on stderr).

### 6.4 Summary shape (v0-compatible)
`{ build: {source, load_ms, class, ascendancy, level, treeVersion, allocatedNodes, mainSocketGroup, mainSkill}, player: {…}, minion: {…, type}, fullDPS: [{name, part, dps, count, source}], infernalLegionIgniteDPS }`.
- `player` keys: TotalEHP, Life, LifeUnreserved, Mana, ManaUnreserved, EnergyShield, Armour, Evasion, Spirit, PhysicalDamageReduction, {Physical,Fire,Cold,Lightning,Chaos}MaximumHitTaken, {Fire,Cold,Lightning,Chaos}Resist, BlockChance, SpellBlockChance *(v0/PoB2-parity compat alias slated for Phase 8 deprecation — PoE2 Block is unified)*, {Life,EnergyShield,Mana}RegenRecovery, EffectiveMovementSpeedMod, AverageHit, Speed, CritChance, CritMultiplier, HitChance, TotalDPS, TotalDotDPS, CombinedDPS, FullDPS, FullDotDPS, Str, Dex, Int.
- `minion` keys: Life, EnergyShield, Armour, Evasion, the four resists, Speed, AverageHit, TotalDPS, TotalDotDPS, CombinedDPS, CritChance, CritMultiplier, HitChance, LifeRegenRecovery, plus `type` (minion metadata id or PoB minion key).
- `infernalLegionIgniteDPS` = sum of Full DPS rows whose source ends with `(Infernal Legion)`; present only when such rows exist.
- Rust additions: `unparsed_count`, `unsupported_hooks`, `config: {preset, context_hash, overrides}`; `player` also carries the main skill's ailment outputs, live 0.3–0.5 PoE2 defence layers (`Ward` [Runic Ward], `WardRegenRecovery`, `NetWardRegen`, `DeflectChance`, `DeflectionRating`, `SorceryWard`), and the Phase 3 keys {Spirit,Mana,Life}Reserved, SpiritUnreserved, {Power,Frenzy,Endurance}Charges and their `Max`, EnemyCurseLimit, EnemyMarkLimit (each present only when the engine produces it).

### 6.5 Stat selectors
Shared with CAP-09: any output key, `Minion.<key>`, `IL` (alias `InfernalLegion`), `AllDPS`. `whatif` default stats: CombinedDPS, Minion.CombinedDPS, FullDPS, IL, TotalEHP, Life, EnergyShield. `nodepower` default: PoB's offence/defence pair (`stat: "offence/defence"`). Unknown selector ⇒ `bad_args` error with `sweep.unknown_stat` (v0 silently returned 0).

## 7. Server (`pob2 serve`)

### 7.1 Transports (identical method set on all)

| Transport | Platforms | Endpoint | Framing | Access control |
|---|---|---|---|---|
| stdio | all | process stdin/stdout | one JSON object per line each way; the first stdout line is the ready record `{"id":0,"result":{"ready":true,"workers":N,"boot_s":…,"version":…,"pack_hash":…}}` | parent process only |
| Unix domain socket | Linux, macOS | `--socket PATH`; default `$XDG_RUNTIME_DIR/pob2.sock` (Linux) or `$TMPDIR/pob2-$UID.sock` (macOS) | JSON lines | file mode `0600`; a stale socket file is unlinked first; removed on shutdown, SIGTERM or SIGINT |
| Named pipe | Windows | `--socket NAME`; default `\\.\pipe\pob2-<user>` | JSON lines over a byte-mode pipe | pipe DACL grants only the current user's SID; remote pipe clients rejected; a live server on the same name ⇒ `ipc.endpoint_in_use` |
| Loopback HTTP + WebSocket | all | `--http 127.0.0.1:PORT` or `[::1]:PORT` | `POST /rpc` (one request or a batch, JSON body); `GET /ws` (WebSocket, JSON text frames both ways, notifications) | loopback bind only; per-launch random session token required (`Authorization: Bearer` header, or `token` query parameter on the WebSocket upgrade); `Host` must be a loopback name; `Origin` must be absent, same-origin or listed by `--allow-origin`; no wildcard CORS |

For IPC and HTTP listeners the ready record `{"ready":true,"endpoint":…,"transport":…,"token"?:…,"url"?:…,"workers":N,"boot_s":…}` is printed as one JSON line on **stderr** (as v0's socket ready line). Several listeners may run in one process and share builds; any number of concurrent clients per listener. Windows Ctrl+C / console-close and Unix SIGTERM/SIGINT trigger the same graceful shutdown (in-flight requests finish or are cancelled; endpoints are removed).
- Request `{"id", "method", "params"}`; response `{"id", "result", "ms"}` or `{"id", "error": {code, message, data?}}`. `ms` = engine time (v0 semantics). Blank lines are ignored. Responses on one connection preserve request order; notifications (`progress`, `snapshot_changed`) carry no `id` and may interleave.
- Limits: request size (default 64 MiB, room for multi-MB GGG JSON) and batch length are advertised in `capabilities.limits`; exceeding them ⇒ `bad_args`.

### 7.2 Methods
v0 set, unchanged names and params: `ping` (→ `{pong, version, boot_ms, workers}`), `load` (`{xml}|{code}|{json}|{build}`, optional `name`), `info`, `summary`, `groups`, `set_main` (`{group}` index or substring → `{mainSocketGroup}`), `set_fulldps` (`{groups: [..]|"all"|"none"}` → groups), `set_config` (`{config: {var: value}}` → `{ok}`), `whatif`, `nodepower` (incl. `shard: [i, n]` and `ids`), `allocate` / `deallocate` (`{ids}` → info), `search` (`{query, limit}`), `export` (→ `{xml}` with PoB2 XML text as v0; Rust adds a `format` param returning `{code}` for share codes or `{build}` for Phase 7 GGG Build Planner `.build` JSON), `shutdown` (→ `{bye: true}`, then exit).
Rust additions: `capabilities`/`hello`, `breakdown`, `breakdown_tree`, `inspect`, `config_schema`, `config_get`, `evaluate` (summary with per-query `overrides`, no commit), `upgrade`, `encyclopedia` (Phase 9 offline PoE2 mechanics lookup), `builds` (list loaded), `drop`, `cancel` (`{id}` of an in-flight request), `schema`, `selftest`, and the §5.3 UI primitives (`tree_layout`, `tree_state`, `node_detail`, `hover_delta`, `heatmap`, `session_*`, `subscribe`).
Phase 10 additions (features `combo` / `optimize`): `combo` (CAP-08 §6.10 Auto-Combo graph, default or custom APL as DSL text or structured rules, deterministic timeline → SustainedRotationDPS / BurstWindowDPS, per-skill uptime / action share / direct vs enabled DPS; with `edits` it is a combo-aware what-if) and `optimize` (`kind: "links"` support-gem links of `group`, or `kind: "respec"` K-point tree respec with `points`; CAP-09 §14). CLI: `pob2 combo <BUILD> [--apl FILE] [--window 30]`, `pob2 optimize <BUILD> --kind links|respec [--group N] [--points K]`.
Multi-build: `load` returns `build_id`; every method takes optional `build`; omitted = most recently loaded (v0 single-build semantics).

### 7.3 Concurrency
Reads (`summary`, `whatif`, `nodepower`, `search`, `hover_delta`, …) run concurrently against the build's current Snapshot, or against the session revision named. Mutations (`load`, `set_*`, `allocate`, `deallocate`, `session_commit`) are serialized per build and publish a new Snapshot atomically; in-flight reads finish on the Snapshot they started with (v0 serialized everything behind one lock — Rust results are identical, only latency improves). Edit-session `apply`/`undo`/`redo` are serialized per session and never touch the build's committed Snapshot. `--workers N` sets the sweep thread pool size (v0: N engine processes with state broadcast); `ping.workers` reports it.

## 8. Search
- **v0 compatible (nodes):** case-insensitive substring over node name and stat lines; rows `{id, name, type, alloc, dist, stats}` sorted by `dist` ascending (unreachable last), then id.
- **Domains (Rust):** gems (name, tags, skill types), bases, uniques (incl. variants), affixes/mods (text, mod id, group), runes/augments (name, slot category, type), config options (var, label). Ranking: exact name, then prefix, then token match count, then domain-specific key (dist for nodes, level for gems), then id — total order, deterministic.
- UI support: each hit carries `match_spans` (code-point offsets into the matched field) so a UI highlights without re-implementing matching; case folding is Unicode simple case folding, identical on every platform and locale.
- Search never needs the oracle and works without a build except for node `alloc/dist`.

## 9. Error taxonomy

| Code | Meaning | v0 origin |
|---|---|---|
| `parse` | request line is not valid JSON | `server.lua` |
| `bad_args` | missing/ill-typed params, unknown stat selector, bad `--config` value, request over limits | `load needs xml, code or json` |
| `not_found` | unknown node, socket group, gem, item, build id, session or revision | `no passive node …`, `no socket group matches …` |
| `no_build` | method needs a loaded build | `need_build()` |
| `no_method` | unknown method name | `server.lua` |
| `unsupported` | known method or feature not available in this binary or on this transport (e.g. `subscribe` over `POST /rpc`) | — |
| `unauthorized` | loopback token missing or wrong; `Origin` or `Host` rejected | — |
| `conflict` | `session_apply` against a stale `base_revision` | — |
| `version` | client schema/protocol major not supported | — |
| `import` | input could not be imported (format, realm, PoE1 build); carries CAP-02 diagnostics | v0 surfaced as `engine` |
| `pack` | pack missing, schema/hash mismatch (`pack.schema_mismatch`), or absent from every discovery path (`pack.not_found`) | — |
| `cancelled` | request cancelled, coalesced or deadline hit; `data.partial` holds completed rows | — |
| `engine` | internal invariant violation; includes a stable `trace_id`, never a panic message alone | Lua error |

Errors are values: the server never exits on a request error; a panic inside one request is caught, reported as `engine`, and the build's last good Snapshot remains served. Over HTTP, errors travel in the JSON body with status 200, except `unauthorized` (401 for token, 403 for `Origin`/`Host`) and oversized bodies (413), so plain HTTP clients see transport-level refusals.

## 10. Packaging & installation

### 10.1 Artifacts
- One self-contained `pob2` executable per tier-1 target (README §5.7): Windows x86_64 and ARM64 (static CRT, no redistributable), Linux x86_64 and ARM64 (statically linked, no glibc version floor), macOS x86_64 and ARM64 (plus a universal binary; signed and notarized). No installer is required: unpack and run.
- Two flavours per target: `pob2` (pack discovered at runtime) and `pob2-full` (current league Data Pack embedded; the first run needs no other file). Both behave identically once a pack is chosen.
- Release archives (`.zip` on Windows, `.tar.gz` elsewhere) contain the binary, the default Data Pack, and licence/attribution files, with game data kept separate from engine source (C1). Every archive ships a SHA-256 checksum and a detached signature.
- SDK artifacts: `pob2-core` and `pob2-sdk` on crates.io; `@pob2/sdk` and `pob2-wasm` on npm; the CAP-13 static UI bundle is embedded in both binary flavours.

### 10.2 Install channels

| Channel | Platforms | Contract |
|---|---|---|
| Direct download | all | archive + checksum; unpack anywhere, including a user-writable folder without admin rights |
| One-line installer | Linux, macOS (POSIX shell); Windows (PowerShell) | downloads the release archive for the detected OS/arch, verifies checksum and signature, installs the binary to a per-user bin dir and the pack to the per-user data dir (§10.3); never needs root/admin; prints the installed path and runs `pob2 --selftest` |
| Package managers | Windows: winget, Scoop; macOS and Linux: Homebrew; any: `cargo install` and prebuilt-binary installers | same binary and pack as the release archive; the package installs the pack into that manager's data dir |
| Uninstall | all | delete the binary and the data dir; `pob2` writes nothing else (no registry keys, services or caches outside the data dir) |

### 10.3 Data Pack discovery
The first match wins, in this order; `pob2 pack which` reports the chosen pack, every path searched and why others were skipped.
1. `--pack PATH` (file or directory).
2. `$POB2_PACK`.
3. Pack embedded in the executable (`pob2-full`).
4. Next to the executable: `<exe dir>/pob2.pack`, then `<exe dir>/packs/` (portable installs, USB folders).
5. Per-user data dir: Linux `$XDG_DATA_HOME/pob2/packs` (default `~/.local/share/pob2/packs`); macOS `~/Library/Application Support/pob2/packs`; Windows `%LOCALAPPDATA%\pob2\packs`.
6. System data dir: Linux `/usr/local/share/pob2/packs`, then `/usr/share/pob2/packs`; macOS `<package-manager prefix>/share/pob2/packs`; Windows `%ProgramData%\pob2\packs`.

Within one location holding several packs: choose the newest pack whose tree versions include the build's tree version (newest overall when no build is given); ties broken by pack hash ascending (`pack.multiple_candidates`, info). A pack whose schema major mismatches is skipped with `pack.schema_mismatch` (warning) and discovery continues. No pack anywhere ⇒ `pack` error with `pack.not_found` listing the searched paths. Discovery never touches the network and never writes.

### 10.4 Platform behaviour
- Same results, exit codes, envelope bytes (minus timings) and diagnostics on every tier-1 target (C2; verified by CAP-12 §7.2).
- Paths in results (e.g. `pack which`) are reported as the OS gives them; no computed value depends on path separators or file-system case sensitivity.
- No dependence on locale, time zone or console encoding for parsing or output; number formatting is locale-independent.

## 11. Self-test
`pob2 --selftest` (and RPC `selftest`) prints `{passed, failed, platform: {os, arch, target}, checks:[{name, ok, detail}]}` and exits non-zero on any failure. Checks: pack discovery reports a chosen pack and its hash verifies; format sniffing (XML/JSON/code) as v0 `test_sniff`; moonlaif fixture (when the fixture pack is present) loads as Witch/Lich 97 with 10 socket groups and 128 allocated nodes; no-op whatif is zero; shard partition on a bounded sweep; IPC round trip over a temporary endpoint native to the platform (Unix socket or named pipe: ready line, `.` reuse, ping, shutdown removes the endpoint); loopback HTTP/WebSocket round trip on an ephemeral port, including token rejection; stdio round trip with XML and code loads; `tree_layout` hash matches the pack's recorded layout hash; a determinism probe (a fixed micro-build summary equals the value recorded at release build time, bit-for-bit). It never uses the network beyond the loopback interface and never contacts the oracle.

## 12. Edge cases
- `--socket` given but endpoint missing: one-shot commands fall back to in-process evaluation (v0), except `call` and `BUILD = .`, which fail with a usage error.
- Very large inputs on stdin (multi-MB GGG JSON): streamed; load budget < 50 ms excludes stdin transfer time, which `wall_ms` includes.
- Concurrent `load` and `whatif` on the same build: the whatif answers from whichever Snapshot was current when it started; its response echoes `snapshot_id`.
- Mutating via CLI one-shot without `--socket` mutates only the in-process copy; `--out` is required to persist (stated in the result as `persisted: false`).
- Rapid hover across many nodes: with `coalesce`, only the latest request completes; earlier ones return `cancelled` without results, so a UI never renders an out-of-order delta.
- Undo past the history bound: `session_undo` at the oldest retained revision returns `not_found` with `session.history_evicted`.
- An agent commits a mutation while a UI holds an edit session on the same build: the session keeps its base Snapshot; `snapshot_changed` is emitted; the UI rebases by opening a new session (no implicit merge).
- `--http` with a non-loopback address (`0.0.0.0`, a LAN IP, a hostname resolving off-host): refused at startup with `cli.non_loopback_bind`, exit 2.
- Port in use: `--http …:PORT` fails with `ipc.endpoint_in_use`; port 0 always binds and the chosen port is in the ready record.
- Windows paths with non-ASCII characters or over 260 characters, a macOS quarantine attribute on a downloaded binary, a read-only install dir: all load and run; the binary never writes next to itself.
- Two servers started by the same user without `--socket`: the second fails on the default endpoint with `ipc.endpoint_in_use` rather than taking it over.

## 13. Diagnostics
Carries all CAP-01..10 diagnostics unchanged. Own codes: `cli.usage` (exit 2), `cli.daemon_unreachable`, `cli.non_loopback_bind`, `rpc.parse`, `rpc.unknown_param` (warning; ignored param named), `rpc.unauthorized`, `rpc.origin_rejected`, `ipc.endpoint_in_use`, `output.non_finite`, `output.field_unknown` (`--fields` names an absent key), `sdk.schema_mismatch`, `sdk.stale_response` (info), `session.history_evicted` (info), `session.conflict`, `pack.not_found`, `pack.multiple_candidates` (info; names the chosen and skipped packs), `platform.feature_unavailable` (info; e.g. WASM without shared memory runs on one thread).

## 14. Dependencies
CAP-02 (import/export), CAP-08 (evaluate, breakdown trees), CAP-09 (whatif, hover deltas, sweeps, overlays, edit-session revisions), CAP-10 (config, presets, overrides), CAP-04 (EffectiveTree for `tree_state`/`node_detail`), CAP-01 (pack, normalised tree coordinates, search indexes). CAP-12 drives the CLI and server as its system-under-test interface and runs the cross-platform matrix; CAP-13 consumes only this spec's SDK.

## 15. Verification & parity acceptance
1. **v0 contract suite:** the subprocess-driven v0 tests (`pob2-core/tests/test_pob2core.py` `test_daemon`, `test_stdio_xml_code`) pass against the Rust binary with only the binary path changed; `test_sniff` and every `test_engine` check (which drive v0's Python `Engine` wrapper) are ported 1-to-1 onto RPC calls with identical assertions and tolerances — 0 failures; v0 key names present in every result.
2. **Golden outputs:** `summary`, `groups`, `info`, `whatif`, `nodepower --max-depth 2`, `search` on moonlaif match the oracle's JSON key-by-key under README §5.5 tolerance classes (CAP-12 runner).
3. **Error taxonomy:** each §9 code has a test that provokes it via CLI and RPC (on every transport where it applies) and checks code, exit status or HTTP status, and that the server keeps serving.
4. **Schema:** every output and notification validates against `pob2 schema`; a schema diff gate fails CI on non-additive changes within `pob2/1`; the Rust and TypeScript SDK types regenerate from the schema with zero diff.
5. **Concurrency:** 8 clients issuing mixed reads plus one client mutating produce, per request, the same result as a serial replay against the Snapshot id echoed in the response; the same holds with clients split across stdio, IPC and WebSocket in one process.
6. **SDK conformance:** one scripted session (load moonlaif, `tree_layout`, `tree_state`, 50 `hover_delta`, 10 `session_apply`, 5 undo, 2 redo, `breakdown_tree Life`, `heatmap` at depth 2, export) runs through the Rust SDK in-process; the Rust SDK over stdio, IPC and WebSocket; and the TypeScript SDK over WebSocket and over `pob2-wasm`. All result JSON is byte-identical minus timing fields. Undo then redo returns the identical `snapshot_id` and outputs; replaying `session_diff(0, n)` through `session_apply` on a fresh session reproduces revision n exactly.
7. **UI primitives:** `tree_layout` node coordinates equal the fork's computed node positions for tree `0_5` (`exact` after CAP-01 normalisation); every edge references existing nodes and arc edges lie on their group's orbit; `breakdown_tree` rows sum (BASE/INC) and multiply (MORE) to their output as in CAP-08 §10 item 7; every `source.ref` resolves through `tree_layout`, `inspect` or `groups`.
8. **Loopback security:** non-loopback bind refused; a request without or with a wrong token ⇒ 401; a foreign `Origin` ⇒ 403; `Host: attacker.example` on the loopback port ⇒ 403 (DNS-rebinding guard); a named pipe opened by another local user ⇒ access denied; Unix socket mode is `0600`.
9. **Cross-platform install:** on clean images of each tier-1 target (no Lua, Python, Node, VC++ redistributable or developer tools), every §10.2 channel installs; `pob2 --selftest` reports 0 failed; `pob2 pack which` resolves through the expected §10.3 step; uninstall leaves no files outside the binary and data dir. The binary's dynamic dependencies are limited to OS system libraries (checked per target).
10. **Performance (N150, gating):** cold start (process exec + pack discovery + pack open + header verify, measured as `pob2 serve` ready-line latency) < 100 ms; `load` of moonlaif GGG JSON < 50 ms; warm `summary` over IPC < 5 ms end-to-end (v0: 0.6 ms engine / ~2 ms CLI with cache, 65 ms recalc); RPC framing overhead < 0.1 ms per request on IPC and < 0.5 ms on loopback WebSocket; `hover_delta` engine time < 0.5 ms (CAP-09) and < 2 ms end-to-end over WebSocket; `session_undo`/`session_redo` < 1 ms; cached `tree_layout` served < 20 ms. Other tier-1 hosts and WASM report the same metrics to CAP-12 without gating.
