# CAP-11 — Agent-First Interfaces (Library, CLI & Server)

## 1. Mapping to DESIGN.md
Implements DESIGN §3 **CAP-11**: an embeddable Rust library; one standalone CLI binary (`pob2`) with stable, schema-versioned JSON for inspection, summaries, breakdowns, socket-group management, search (nodes, gems, items, mods), what-if deltas, Node Power sweeps, real tree/build mutations and export; a persistent server over stdio and a local Unix socket that keeps builds warm, with a clean error taxonomy and self-test diagnostics. Serves Goal 4 (agent ergonomics) and the DESIGN §4 rows for cold start (< 100 ms), build load (< 50 ms) and warm summary (< 5 ms). Bound by constraints 1 (single pure-Rust binary), 4 (offline: inputs are local files/stdin) and 5 (diagnostics travel with every result).

## 2. Goals
1. **Drop-in for v0.** Every v0 command, flag, RPC method, stat selector and result key (`pob2-core/bin/pob2`, `lua/server.lua`, `lua/pob2core/init.lua`) keeps its name and meaning, so existing agent prompts and the v0 test suite run unchanged against the Rust binary.
2. One envelope, one error taxonomy, one diagnostics shape (README §5.3) across library, CLI and RPC.
3. The CLI is a thin client of the library; the daemon is the same library behind a JSON-lines loop. No behaviour exists only in one surface.
4. Outputs are concise by default and expandable on request (`--fields`, `breakdown`, `--diagnostics full`); agents never scrape human text.

## 3. Non-goals
- Network listeners (TCP/HTTP/WebSocket). Only stdio and a local Unix socket; remote access is a caller's proxy concern (constraint 4).
- Downloading GGG characters or PoB share links (`pob2` reads files/stdin only).
- Human-formatted tables or colour output. `--pretty` only indents JSON.
- Authentication beyond Unix socket file permissions.

## 4. Library surface (contract, not code)

| Area | Operations | Notes |
|---|---|---|
| Pack | open pack (path or default), header/info, hash | Read-only, shared across threads (CAP-01). |
| Build | import (XML / share code / GGG JSON, auto-detected), export (XML, share code), BuildDoc edits | CAP-02; returns BuildDoc + diagnostics. |
| Session | create session over a pack; load build ⇒ `build_id`; drop build | Holds one current Snapshot per build (CAP-09). |
| Evaluate | summary, groups, info, outputs by key, breakdown of a stat | CAP-08; provenance only when requested. |
| Configure | list/get schema options, set config (commit), evaluate with overrides (no commit) | CAP-10. |
| Optimise | whatif, node power, path power, upgrade sweeps, shard | CAP-09; cancellation + deadline. |
| Mutate | allocate, deallocate, set main group, set Full DPS groups, set gem/support, replace item/rune, set config | Commit = new BuildDoc + new Snapshot (copy-on-write). |
| Search | text search across domains (§7) | Pack indexes; node results annotated with build `dist` when a build is given. |

Every operation returns `(result, diagnostics)`; errors use the §6 taxonomy. The library never prints, never exits the process and never reads the environment except where a caller passes it through.

## 5. CLI (`pob2`)

### 5.1 Inputs
`BUILD` is a PoB2 XML export, a GGG character-API JSON (`{"character":{…}}` or bare), a PoB build code, or `-` for stdin; detection follows CAP-02 (`<PathOfBuilding2` ⇒ XML, JSON object ⇒ GGG, base64url text ⇒ code). With `--socket PATH` (or `$POB2_SOCKET`) one-shot commands are forwarded to a running daemon and `BUILD` may be `.` = "the build the daemon already has loaded". `.` without a reachable daemon ⇒ usage error, as in v0.

### 5.2 Commands

| Command | v0? | Purpose / key flags |
|---|---|---|
| `summary BUILD` | yes | `--main G` (index or gem/label substring), `--fulldps 4,8\|all\|none`, `--config k=v` (repeatable; `true`/`false`/number/string coercion as v0), `--preset mapping\|boss\|pinnacle\|uber` (CAP-10), `--fields` |
| `groups BUILD` | yes | socket groups: `index, label, slot, enabled, includeInFullDPS, gems[], main` |
| `whatif BUILD` | yes | `--add ID[,ID]`, `--remove ID[,ID]`, `--stat S` (repeatable), `--fast`, `--no-fulldps`; Rust adds `--item SLOT=FILE`, `--rune SLOT:IDX=NAME`, `--gem G:IDX=NAME[@LVL/Q]`, `--support G=NAME`, `--anoint NOTABLE`, `--config k=v` (all compose into one CAP-09 overlay) |
| `nodepower BUILD` | yes | `--stat S`, `--limit N`, `--workers N` (Rust: threads), `--max-depth D`, `--allocated`, `--fast`, `--no-fulldps`; Rust adds `--type`, `--keyword`, `--path` (path values), `--attribute-options` |
| `search BUILD QUERY` | yes | `--limit N` (default 20); Rust adds `--in nodes\|gems\|items\|uniques\|bases\|mods\|runes\|config` (default nodes, v0 behaviour); BUILD optional for non-node domains |
| `export BUILD` | yes (RPC) | `--format xml\|code` (default xml: v0 returns PoB2 XML text from `build:SaveDB`, whose `"code"` argument is only a file-name label) |
| `serve` | yes | `--socket PATH`, `--workers N` (§6) |
| `call METHOD [JSON]` | yes | one RPC against a socket daemon |
| `info BUILD` | RPC | class, ascendancy, level, treeVersion, allocatedNodes, mainSocketGroup, source, load_ms |
| `inspect BUILD` | new | items, runes, gems, tree allocation, config with resolution status per id |
| `breakdown BUILD STAT` | new | CAP-08 provenance for one output key / `Minion.<key>` |
| `config list\|get\|explain` | new | schema options (filter by section/keyword/relevant-to-build), current values, gate status |
| `allocate` / `deallocate` | RPC | `--ids`; mutate and print `info`; `--out FILE` writes the mutated build (XML/code) |
| `upgrade anoint\|support\|item\|rune\|config BUILD` | new | CAP-09 upgrade sweeps |
| `schema [TYPE]` | new | JSON Schema of every output type |
| `--selftest` | yes | §9 |

### 5.3 Output envelope
One JSON object per invocation on stdout (compact, `--pretty` to indent). Rust adds three top-level keys to every v0 result object, never renaming v0 keys: `schema` (`"pob2/1"`), `pack_hash`, `diagnostics` (list; `--diagnostics none|errors|full`, default `errors+warnings`). The CLI adds `wall_ms` exactly like v0. Non-finite numbers are emitted as `null` with an `output.non_finite` diagnostic (v0 silently dropped them, which constraint 5 forbids).
Exit codes: 0 success; 1 structured error (`{"error":{code,message,…}}` on stdout, as v0); 2 usage error (message on stderr).

### 5.4 Summary shape (v0-compatible)
`{ build: {source, load_ms, class, ascendancy, level, treeVersion, allocatedNodes, mainSocketGroup, mainSkill}, player: {…}, minion: {…, type}, fullDPS: [{name, part, dps, count, source}], infernalLegionIgniteDPS }`.
- `player` keys: TotalEHP, Life, LifeUnreserved, Mana, ManaUnreserved, EnergyShield, Armour, Evasion, Spirit, PhysicalDamageReduction, {Physical,Fire,Cold,Lightning,Chaos}MaximumHitTaken, {Fire,Cold,Lightning,Chaos}Resist, BlockChance, SpellBlockChance, {Life,EnergyShield,Mana}RegenRecovery, EffectiveMovementSpeedMod, AverageHit, Speed, CritChance, CritMultiplier, HitChance, TotalDPS, TotalDotDPS, CombinedDPS, FullDPS, FullDotDPS, Str, Dex, Int.
- `minion` keys: Life, EnergyShield, Armour, Evasion, the four resists, Speed, AverageHit, TotalDPS, TotalDotDPS, CombinedDPS, CritChance, CritMultiplier, HitChance, LifeRegenRecovery, plus `type` (minion metadata id or PoB minion key).
- `infernalLegionIgniteDPS` = sum of Full DPS rows whose source ends with `(Infernal Legion)`; present only when such rows exist.
- Rust additions: `unparsed_count`, `unsupported_hooks`, `config: {preset, context_hash, overrides}`.

### 5.5 Stat selectors
Shared with CAP-09: any output key, `Minion.<key>`, `IL` (alias `InfernalLegion`), `AllDPS`. `whatif` default stats: CombinedDPS, Minion.CombinedDPS, FullDPS, IL, TotalEHP, Life, EnergyShield. `nodepower` default: PoB's offence/defence pair (`stat: "offence/defence"`). Unknown selector ⇒ `bad_args` error with `sweep.unknown_stat` (v0 silently returned 0).

## 6. Server (`pob2 serve`)

### 6.1 Transport
- **stdio:** one JSON object per line each way. First line on stdout is the ready record `{"id":0,"result":{"ready":true,"workers":N,"boot_s":…,"version":…,"pack_hash":…}}`.
- **Unix socket:** `--socket PATH` (conventional `/run/user/$UID/pob2.sock`); a stale socket file is unlinked first; created with mode `0600`; the ready record `{"ready":true,"socket":PATH,"workers":N,"boot_s":…}` is printed as one JSON line on **stderr**; any number of concurrent client connections; the socket file is removed on shutdown or SIGTERM.
- Request `{"id", "method", "params"}`; response `{"id", "result", "ms"}` or `{"id", "error": {code, message, data?}}`. `ms` = engine time (v0 semantics). Blank lines are ignored. Responses on one connection preserve request order.

### 6.2 Methods
v0 set, unchanged names and params: `ping` (→ `{pong, version, boot_ms, workers}`), `load` (`{xml}|{code}|{json}`, optional `name`), `info`, `summary`, `groups`, `set_main` (`{group}` index or substring → `{mainSocketGroup}`), `set_fulldps` (`{groups: [..]|"all"|"none"}` → groups), `set_config` (`{config: {var: value}}` → `{ok}`), `whatif`, `nodepower` (incl. `shard: [i, n]` and `ids`), `allocate` / `deallocate` (`{ids}` → info), `search` (`{query, limit}`), `export` (→ `{xml}` with PoB2 XML text as v0; Rust adds a `format` param returning `{code}` for share codes), `shutdown` (→ `{bye: true}`, then exit).
Rust additions: `breakdown`, `inspect`, `config_schema`, `config_get`, `evaluate` (summary with per-query `overrides`, no commit), `upgrade`, `builds` (list loaded), `drop`, `cancel` (`{id}` of an in-flight sweep), `schema`, `selftest`.
Multi-build: `load` returns `build_id`; every method takes optional `build`; omitted = most recently loaded (v0 single-build semantics).

### 6.3 Concurrency
Reads (`summary`, `whatif`, `nodepower`, `search`, …) run concurrently against the build's current Snapshot. Mutations (`load`, `set_*`, `allocate`, `deallocate`) are serialized per build and publish a new Snapshot atomically; in-flight reads finish on the Snapshot they started with (v0 serialized everything behind one lock — Rust results are identical, only latency improves). `--workers N` sets the sweep thread pool size (v0: N engine processes with state broadcast); `ping.workers` reports it.

## 7. Search
- **v0 compatible (nodes):** case-insensitive substring over node name and stat lines; rows `{id, name, type, alloc, dist, stats}` sorted by `dist` ascending (unreachable last), then id.
- **Domains (Rust):** gems (name, tags, skill types), bases, uniques (incl. variants), affixes/mods (text, mod id, group), runes/augments (name, slot category, type), config options (var, label). Ranking: exact name, then prefix, then token match count, then domain-specific key (dist for nodes, level for gems), then id — total order, deterministic.
- Search never needs the oracle and works without a build except for node `alloc/dist`.

## 8. Error taxonomy

| Code | Meaning | v0 origin |
|---|---|---|
| `parse` | request line is not valid JSON | `server.lua` |
| `bad_args` | missing/ill-typed params, unknown stat selector, bad `--config` value | `load needs xml, code or json` |
| `not_found` | unknown node, socket group, gem, item, build id | `no passive node …`, `no socket group matches …` |
| `no_build` | method needs a loaded build | `need_build()` |
| `no_method` | unknown method | `server.lua` |
| `import` | input could not be imported (format, realm, PoE1 build); carries CAP-02 diagnostics | v0 surfaced as `engine` |
| `pack` | pack missing, schema/hash mismatch (`pack.schema_mismatch`) | — |
| `cancelled` | sweep cancelled or deadline hit; `data.partial` holds completed rows | — |
| `engine` | internal invariant violation; includes a stable `trace_id`, never a panic message alone | Lua error |

Errors are values: the daemon never exits on a request error; a panic inside one request is caught, reported as `engine`, and the build's last good Snapshot remains served.

## 9. Self-test
`pob2 --selftest` (and RPC `selftest`) prints `{passed, failed, checks:[{name, ok, detail}]}` and exits non-zero on any failure. Checks: pack opens and its hash verifies; format sniffing (XML/JSON/code) as v0 `test_sniff`; moonlaif fixture (when the fixture pack is present) loads as Witch/Lich 97 with 10 socket groups and 128 allocated nodes; no-op whatif is zero; shard partition on a bounded sweep; daemon round trip over a temporary socket (ready line, `.` reuse, ping, shutdown removes socket); stdio round trip with XML and code loads. It never contacts the network or the oracle.

## 10. Edge cases
- `--socket` given but socket missing: one-shot commands fall back to in-process evaluation (v0), except `call` and `BUILD = .`, which fail with a usage error.
- Very large inputs on stdin (multi-MB GGG JSON): streamed; load budget < 50 ms excludes stdin transfer time, which `wall_ms` includes.
- Concurrent `load` and `whatif` on the same build: the whatif answers from whichever Snapshot was current when it started; its response echoes `snapshot_id`.
- Mutating via CLI one-shot without `--socket` mutates only the in-process copy; `--out` is required to persist (stated in the result as `persisted: false`).

## 11. Diagnostics
Carries all CAP-01..10 diagnostics unchanged. Own codes: `cli.usage` (exit 2), `cli.daemon_unreachable`, `rpc.parse`, `rpc.unknown_param` (warning; ignored param named), `output.non_finite`, `output.field_unknown` (`--fields` names an absent key).

## 12. Dependencies
CAP-02 (import/export), CAP-08 (evaluate, breakdown), CAP-09 (whatif, sweeps, overlays), CAP-10 (config, presets, overrides), CAP-01 (pack, search indexes). CAP-12 drives the CLI and daemon as its system-under-test interface.

## 13. Verification & parity acceptance
1. **v0 contract suite:** the subprocess-driven v0 tests (`pob2-core/tests/test_pob2core.py` `test_daemon`, `test_stdio_xml_code`) pass against the Rust binary with only the binary path changed; `test_sniff` and every `test_engine` check (which drive v0's Python `Engine` wrapper) are ported 1-to-1 onto RPC calls with identical assertions and tolerances — 0 failures; v0 key names present in every result.
2. **Golden outputs:** `summary`, `groups`, `info`, `whatif`, `nodepower --max-depth 2`, `search` on moonlaif match the oracle's JSON key-by-key under README §5.5 tolerance classes (CAP-12 runner).
3. **Error taxonomy:** each §8 code has a test that provokes it via CLI and RPC and checks code, exit status and that the daemon keeps serving.
4. **Schema:** every output validates against `pob2 schema`; a schema diff gate fails CI on non-additive changes within `pob2/1`.
5. **Concurrency:** 8 clients issuing mixed reads plus one client mutating produce, per request, the same result as a serial replay against the Snapshot id echoed in the response.
6. **Performance (N150):** cold start (process exec + pack open + header verify, measured as `pob2 serve` ready-line latency) < 100 ms; `load` of moonlaif GGG JSON < 50 ms; warm `summary` over the socket < 5 ms end-to-end (v0: 0.6 ms engine / ~2 ms CLI with cache, 65 ms recalc); RPC framing overhead < 0.1 ms per request.
