# CAP-13 — Reference & Testing UI

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-13**: a lightweight, cross-platform visual UI built strictly on top of the CAP-11 SDK, with zero GUI dependencies inside the core engine crates; hands-on visual testing and verification — importing builds (XML, share code, GGG JSON, GGG `.build`), an interactive passive tree with live hover what-if tooltips and Node Power heatmaps, browsing equipped items/skills/minions/config, drilling into stat provenance breakdowns, and inspecting PoB2 oracle diffs and diagnostics; and a working reference implementation showing third-party UI builders how to consume the SDK. Serves Goal 4 (UI SDK: CAP-13 is its first consumer and its proof), Goal 6 (capabilities verified by a testing UI as well as by CAP-12) and Goal 5 (launches on Windows, Linux and macOS with nothing else installed). Honours the DESIGN §5 non-goal "no monolithic desktop GUI in the core engine". Bound by C1 (ships inside the `pob2` binary as a static bundle; no extra runtime; no outbound network), C2 (the UI holds no build state of its own; every number comes from an immutable Snapshot or revision) and C3 (engine diagnostics are shown verbatim; the UI computes no game values).

## 2. Goals
1. **SDK-only.** Every byte of game data the UI shows arrives through public CAP-11 methods listed in `capabilities`; no private endpoints, no engine linkage, no game math. If the UI needs something, CAP-11 gains a public method first.
2. **One command to see a build** on every tier-1 platform (README §5.7): `pob2 ui moonlaif.char.json` opens a browser tab with the tree, summary and diagnostics; no install step beyond CAP-11's.
3. **Make engine behaviour visible for testing:** allocation and weapon-set state, hover deltas, Node Power, swaps, provenance and oracle diffs are inspectable without writing a query.
4. **Useful from Phase 0** and growing with the engine: panels light up as CAP-11 advertises their features (§6.7), so the UI never waits on the full engine.
5. **Readable reference code** that a UI builder can copy: each view is a thin mapping from SDK results to drawing, with the SDK calls it makes listed in §5.

## 3. Non-goals
- A PoB2 replacement or end-user product UI: no theming polish, item crafting simulator, build notes, trade, account sync or cloud save.
- Native windowing toolkits or an embedded browser runtime in the binary; the UI runs in the user's installed desktop browser.
- Pixel-level visual parity with PoB2 (sprites, node art, tooltip text formatting). Node art is reduced to shapes keyed by `icon_key`/type.
- Running the Lua oracle. The parity viewer reads CAP-12 `ParityReport` files; it never launches LuaJIT (C1).
- Mobile and touch-first layouts; the target is a desktop browser window ≥ 1280×720.
- Any computation of stat values, deltas, path costs, rounding, Node Power normalisation or DPS roll-ups in UI code.
- Persisting builds: the UI stores only view preferences in browser storage; builds persist through CAP-11 `export`.

## 4. Domain model

| Entity | Content |
|---|---|
| `Connection` | transport (`loopback-ws` to a native `pob2` server, or `wasm` in-page engine), `capabilities` result, SDK schema check status, token (server mode). |
| `BuildTab` | `build_id`, source label, `info`, active edit `session` + current `revision` + `snapshot_id`, last `summary`, diagnostics list. Several tabs may be open; each maps to one CAP-11 build. |
| `ViewState` | per tab: tree viewport (centre, zoom), weapon-set filter (`both` \| `I` \| `II`), heatmap `{stat, max_depth, per_point, enabled}`, selected node, selected breakdown `{stat, actor}`, preset for per-query overrides. Browser storage only; never sent to the engine except as query params. |
| `Panel` | id, required SDK `features[]`, SDK methods used, state `ready` \| `unavailable(feature)` \| `error(code)`. |
| `FixtureCatalog` | entries from a CAP-12 corpus manifest (`pob2 ui --corpus DIR`) plus user-provided files (XML, GGG JSON, GGG `.build`), pasted share codes and pasted JSON. |
| `ParityView` | one or more loaded `ParityReport` documents (CAP-12 §12), filters, the selected metric and its `explain` request. |

Invariants: the UI never caches derived values except SDK responses keyed by `(build_id, snapshot_id)` or `(session, revision)` and content-addressed data (`tree_layout` by `layout_hash`); a response older than the tab's current revision is discarded, never displayed.

## 5. Contracts (views and the SDK calls behind them)

| View | SDK calls | Shows | Interactions |
|---|---|---|---|
| **Build import & fixture picker** | `load` (`xml` / `code` / `json` / `build`), `info`, `inspect`, `builds`, `drop` | class/ascendancy/level, tree version, counts, import diagnostics grouped by code | drag-and-drop file (incl. `.build`), paste share code or JSON, pick a corpus fixture; open several builds as tabs |
| **Passive tree canvas** | `tree_layout` (cached), `tree_state`, `node_detail`, `hover_delta` (`coalesce: "hover"`), `session_apply` (`add_nodes` / `remove_nodes` / `set_attribute_choice`), `heatmap`, `search` | nodes and edges at layout coordinates; allocated set; Weapon Set I/II nodes highlighted distinctly from set-0 nodes; granted/instilled/jewel sources marked; ascendancy sub-tree | pan/zoom; weapon-set filter; hover = tooltip with stat lines, parse status, path cost and live delta for the selected stats (path preview for unallocated nodes, orphan preview for allocated ones); click = allocate path / deallocate with orphans in the current alloc mode; attribute-choice picker; search highlights hits using `match_spans` |
| **Node Power heatmap** | `heatmap` (`stat`, `max_depth`, `per_point`, filters), `progress` notifications | per-node raw value, rank, colour from SDK `scale`; unreachable and filtered nodes greyed | choose stat (any CAP-09 selector incl. `Minion.<key>`, `IL`, `AllDPS`, `offence/defence`), depth filter, per-point toggle, cancel a running sweep |
| **DPS & defence summary** | `summary`, `evaluate` (per-query preset/overrides), `groups` | Player, Minion (per type), Spectre groups, Infernal Legion ignite, Full DPS rows, EHP/max hit, pools, resists; delta vs revision 0 of the session | choose main group and Full DPS groups (as session edits `set_main` / `set_fulldps`); compare presets (`mapping` / `pinnacle` / `uber`) side by side without committing |
| **Items, skills & config inspector / swap tester** | `inspect`, `groups`, `config_schema`, `config_get`, `hover_delta` with `replace_item` / `replace_rune` / `set_gem` / `add_support` / `toggle_flask` / `toggle_charm` / `set_config` edits, `session_apply`, `upgrade` | equipped items with local/global lines (incl. Runic Ward) and per-line parse status, runes/soul cores/idols/*Aldur's Legacy Runes*, Transcendent Limbs, flasks/charms, socket groups and supports (incl. Phase 8 first-class weapon/item innate skill slots), minion/spectre lists, config options with gate status | preview a swap (delta only), keep it (session edit), rank caller-supplied candidates (pasted item text, rune list, support list) via `upgrade` |
| **Provenance breakdown** | `breakdown_tree` | expandable tree: formula inputs, BASE/INC/MORE/override buckets, contributing rows with values and sources | choose stat and actor; click a source to select the node on the canvas, the item or the gem it references |
| **Oracle parity diff & diagnostics** | reads `ParityReport` JSON (file pick or `pob2 ui --report FILE`); `load` + `breakdown_tree` for `explain` links | verdict, per-entry/variant/query metric table (Rust, oracle, abs/rel error, class, tolerance, verdict, divergence id), worst errors per class, per-lane hash table and `first_mismatch`, Rust vs oracle diagnostics side by side, coverage deltas | filter by verdict, class, entry, metric path, lane, diagnostic code; "Explain" loads the corpus build in a tab and opens the breakdown for that metric |
| **History & export** | `session_undo`, `session_redo`, `session_diff`, `session_commit`, `export` | revision list with edit summaries and output deltas | undo/redo (keyboard shortcuts), diff any two revisions, commit to the server build, export XML, share code or GGG `.build` of any revision |
| **About & self-test** | `capabilities`, `selftest` | version, schema/protocol, platform, transport, pack hash and tree versions, enabled/missing features | run self-test and show its check list |

`pob2 ui [BUILD…] [--corpus DIR] [--report FILE] [--wasm] [--no-open] [--port N]` (CAP-11 §6.2) starts the UI. Server mode (default): the binary runs `serve --http 127.0.0.1:<port>` (ephemeral by default) with the embedded static bundle mounted at `/`, prints the ready record with the tokenised URL, and opens it in the OS default browser unless `--no-open`. WASM mode (`--wasm`): the binary serves only the static bundle and the chosen pack's bytes; the engine runs in the page through `pob2-wasm`. The same bundle can be hosted by any static file server, with the user picking a pack file.

## 6. Behavioural rules

### 6.1 Architecture (SDK-only)
- UI source is a separate package whose only project dependency is `@pob2/sdk`; it draws with standard browser APIs (2D canvas or WebGL for the tree, DOM for panels). No dependency of the UI is linked into `pob2-core`, `pob2-sdk` or the CLI; the binary embeds the built bundle as opaque static assets behind a build option, and a binary built without it still passes the full CAP-11 acceptance suite.
- Every method the UI calls is in `capabilities.methods` and the CAP-11 schema. A missing method is a CAP-11 change request, never a UI-side workaround.
- The UI makes no requests other than to its own origin (CAP-11 endpoints and the bundle); its content security policy allows `self` and the loopback WebSocket only.

### 6.2 Numbers (zero game math)
- Displayed values are engine values. Formatting is presentation only and fixed: integers as given; floats rounded half-even to the panel's display precision (DPS 1 decimal, percentages 2, multipliers 2), with the full 17-significant-digit value shown on demand (tooltip/copy). Deltas and percentages come from `DeltaResult.delta`/`pct`; `pct = null` displays as "—".
- Heatmap colour is a monotone map of `value` onto `[scale.min, scale.max]` from the SDK response (with `p95` clamping option); the UI never re-ranks, normalises per point or sums values itself.
- `null` outputs (non-finite) display as "—" next to their `output.non_finite` diagnostic.

### 6.3 Responsiveness
- Hover issues at most one in-flight `hover_delta` per tab with `coalesce: "hover"`; a newer hover cancels the older request; responses for any revision but the current one are dropped (`sdk.stale_response`).
- Sweeps (`heatmap`, `upgrade`) stream `progress`; the canvas shows partial rows as they arrive and replaces them with the final result, which is identical to a non-streamed run.
- The tree layout is fetched once per `layout_hash` and cached in browser storage; tree state updates redraw only node and edge styling.

### 6.4 Edit model
- Every build change from the UI goes through a CAP-11 edit session; the server's committed build changes only on explicit **Commit**. Export works from any revision without committing.
- When another client commits to the same build (`snapshot_changed`), the tab shows a "build changed elsewhere" banner offering to open a new session on the new Snapshot; it never merges silently.

### 6.5 Diagnostics display (C3)
- All diagnostics from every response are listed with code, severity, capability, subject and message, filterable, never collapsed into a count only. Any `error`-severity diagnostic on a subject marks the panels showing that subject as **untrustworthy** with a visible badge.
- Unparsed lines are highlighted inline in node tooltips and item views; unsupported hooks are flagged on their skill group.

### 6.6 Launch, platforms and security
- Supported browsers: current desktop Chromium-based browsers, Firefox and Safari on the tier-1 platforms. The OS default browser is opened through the platform's standard URL handler; failure to open is non-fatal (URL printed).
- Server mode inherits CAP-11 loopback rules: 127.0.0.1/::1 only, per-launch token in the URL fragment (moved into the SDK's `Authorization` header and WebSocket token, then removed from the address bar), `Origin`/`Host` checks. `Ctrl+C` in the terminal stops the server; `--idle-exit SECONDS` stops it after the last WebSocket closes.
- WASM mode runs single-threaded unless the page is cross-origin isolated (`platform.feature_unavailable`, info). Server mode and WASM mode display identical numbers for the same pack and build.

### 6.7 Milestones (bring-up order, aligned with README §3)
Panels are enabled by `capabilities.features`; an absent feature shows the panel as `unavailable(feature)` rather than hiding it.

| Milestone | Lands with | Views enabled |
|---|---|---|
| **M0 — Shell** | Phase 0 | `pob2 ui` launch (server mode) on all tier-1 targets; build import & fixture picker; `info`/`inspect` view; diagnostics list; parity diff viewer over CAP-12 Phase 0 reports; about & self-test. |
| **M1 — Tree & pools** | Phase 1 | passive tree canvas (layout, allocation, Weapon Set I/II highlight, node detail tooltips with parse status); summary panel for pools, attributes, Spirit, defences and resists; items & runes inspector. |
| **M2 — Offence, minions, breakdowns** | Phases 2–5 | skills & config inspector; main group / Full DPS / preset controls; Player, Minion, Spectre, IL and Full DPS summary; click allocate/deallocate via edit sessions (full recalc until CAP-09); history & export; provenance breakdown drill-down (Phase 5). |
| **M3 — Live what-if & sweeps** | Phase 6 | live hover delta; Node Power heatmap with depth filter and streaming; swap tester previews and `upgrade` ranking; WASM mode. |
| **M4 — Breadth** | Phase 7 | corpus browsing across archetypes; export round-trip check view (export XML / share code / GGG `.build`, reload, compare summaries via the SDK). |
| **M5 — Encyclopedia** | Phase 9 | searchable offline PoE2 Mechanics Encyclopedia inspector & PoE1-vs-PoE2 rule browser driven by CAP-11's `encyclopedia` SDK method, cross-linked to engine stat keys and breakdowns. |

### 6.8 Persistence and privacy
- Browser storage holds only `ViewState`, the cached `tree_layout` and recent fixture labels; clearing it loses nothing but preferences. No telemetry, analytics or remote fonts.

## 7. Edge cases
- **SDK major mismatch** between bundle and server (e.g. a newer bundle on an older binary): the UI stops at the handshake with `ui.sdk_incompatible` showing both versions; nothing is evaluated.
- **Feature absent** (early phase, or a binary built without sweeps): affected panels show `unavailable(feature)`; other panels work.
- **Server exits while the UI is open:** `ui.connection_lost`; the UI keeps the last results read-only, marked stale, and offers reconnect; it never replays edits automatically.
- **Nodes without coordinates** (GGG JSON referencing nodes absent from the pack's tree, e.g. moonlaif's 14 unknown nodes): listed in the diagnostics panel with `tree.unknown_node`; not drawn; allocated counts match `info`.
- **Hover on an unreachable node** (blocked by alloc mode or ascendancy): tooltip shows "unreachable" from `tree_state.reachable = false`; no delta is requested.
- **Hover on an allocated node:** shows the removal delta and highlights the orphan set from `node_detail.orphans_if_removed`.
- **Weapon-set filter with imbalanced ws1/ws2:** displays the engine's `tree.weapon_set_imbalance` warning; the filter only changes highlighting, never allocation.
- **Rapid edits during a sweep:** the sweep result for the older revision is discarded; the heatmap re-runs for the current revision on request.
- **Parity report from another pack or fork commit than the loaded pack:** viewer works; `explain` links are disabled with `ui.report_pack_mismatch` because the breakdown would not describe the same engine inputs.
- **Malformed or newer-major parity report:** `ui.report_invalid` with the schema error path; nothing partially rendered.
- **Very large builds or many tabs:** each tab holds only its latest responses and session ids; evicted session history surfaces `session.history_evicted`.
- **High-DPI and narrow windows:** canvas scales to device pixel ratio; below 1280×720 panels stack, no functionality is removed.
- **Port in use / blocked loopback:** launch fails with CAP-11 `ipc.endpoint_in_use`; the default ephemeral port avoids collisions.

## 8. Diagnostics
Shows every CAP-01..12 diagnostic verbatim. Own codes (UI-side, shown in the diagnostics panel and the browser console): `ui.sdk_incompatible` (error), `ui.feature_unavailable` (info; names the panel and feature), `ui.connection_lost` (error), `ui.browser_open_failed` (info; URL printed instead), `ui.report_invalid` (error), `ui.report_pack_mismatch` (warning), `ui.stale_view` (info; results kept from a superseded revision or a lost connection), `ui.render_budget_exceeded` (info; developer overlay only, §10 item 7).

## 9. Dependencies
- **Hard:** CAP-11 only — the SDK (`@pob2/sdk`, `pob2-wasm`), the loopback transport and `pob2 ui` launcher, and the embedded bundle packaging (CAP-11 §10). README §5.7 tier-1 platform list.
- **Soft (data):** CAP-12 `ParityReport` schema `pob2-parity/1` and corpus manifest format.
- Indirect only, through SDK results: CAP-01..10 outputs and diagnostics. CAP-13 imports no engine crate, so it can never become a dependency of any other capability.

## 10. Verification & acceptance
1. **Architecture gate:** a dependency scan proves `pob2-core`, `pob2-sdk` and the CLI contain zero GUI/windowing/browser dependencies, and the UI package's project dependencies are exactly `@pob2/sdk` (plus build tooling); a static check fails CI on any UI import of engine code or on any SDK method used by the UI that is absent from `capabilities.methods`. A `pob2` binary built without the UI passes the CAP-11 acceptance suite unchanged.
2. **Zero game math:** with moonlaif loaded in every view, an automated pass collects every displayed number together with the SDK response field it is bound to; each displayed value equals its bound field under the §6.2 formatting rule (`exact` on the unformatted value, README §5.5); 0 unbound numbers.
3. **Golden bindings (moonlaif):** summary panel values equal `pob2 summary` for the same main group, Full DPS set and preset; the canvas allocated set equals `tree_state` (128 allocated nodes per `info`) and the Weapon Set I/II highlight sets equal the ws1/ws2 node sets; the fixture picker shows Witch / Lich / 97 with 10 socket groups.
4. **Interaction scripts** (headless Chromium, Firefox and WebKit; server mode on each tier-1 target and WASM mode on Linux): hovering 50 deterministic unallocated nodes shows deltas equal to `pob2 whatif --add <path>` on the default stats; click-allocate then undo returns the revision-0 `snapshot_id` and summary; `heatmap` at depth 2 shows values equal to `pob2 nodepower --max-depth 2` row by row; a rune swap preview equals `pob2 whatif --rune`; the `Life` breakdown rows sum and multiply to the displayed `Life` (CAP-08 §10 item 7); export of revision n re-imported via `load` reproduces revision n's summary.
5. **Parity viewer:** loading the CAP-12 fault-injection reports (CAP-12 §16 item 2 and item 4) lists exactly the injected failing metrics with Rust and oracle values, abs/rel errors and class; the lane table names the perturbed lane and `first_mismatch` path; "Explain" on a failing metric opens the matching `breakdown_tree`; a report with a different pack hash disables Explain with `ui.report_pack_mismatch`.
6. **Cross-platform launch:** on clean images of every tier-1 target with only the release archive unpacked, `pob2 ui --no-open fixtures/moonlaif.char.json` prints a loopback URL and the interaction script of item 4 passes against it; no files are written outside the browser profile; zero outbound network requests are observed during the script (C1).
7. **Responsiveness budgets (N150, Chromium, server mode):** first render of the moonlaif tree and summary < 1.5 s after `pob2 ui` starts; hover-to-displayed-delta p95 < 50 ms with M3 enabled; pan/zoom median ≥ 60 frames per second on the full `0_5` tree; depth-≤ 5 heatmap displayed < 200 ms after request. These gate CAP-13 milestones only; DESIGN §4 engine budgets remain CAP-12's.
8. **Security:** requests without the token fail (CAP-11 §15 item 8); the page loads with a content security policy permitting only `self` and the loopback WebSocket; no remote resource loads.
