# CAP-12 — Differential Oracle Parity & Performance Harness

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-12**: an automated harness that runs identical builds and queries through the Rust engine and the legacy Lua PoB2 `il-full` oracle, anchored on the lvl 97 `moonlaif` Lich/Spectre/Infernal Legion build and expanding across attack, spell, ailment, ES/evasion/armour, dual-weapon-set and minion archetypes; explicit per-metric tolerances; transparent reporting of unparsed mods and divergences; cross-platform determinism verified across Windows, Linux and macOS CI targets; latency/throughput budgets tracked over time on reference hardware; and a structured parity diff report that the CAP-13 Reference & Testing UI renders. Serves Goal 2 (verified parity), Goal 5 (the same numbers on every platform players install on) and every row of DESIGN §4. Bound by C1 (the oracle is never a runtime dependency; it runs offline on the reference host only), C2 (determinism across thread counts, shard orders, operating systems and architectures is itself tested) and C3 (no silent tolerance changes, no hidden failures, every verdict traceable to values and sources).

## 2. Goals
1. Every phase gate in README §3 is a single harness invocation with a binary verdict: green = zero unregistered divergences on the named builds and metrics.
2. Oracle outputs are captured once per (oracle commit, corpus entry, query) into versioned **snapshots**, so Rust CI runs without LuaJIT; live-oracle mode re-captures on demand.
3. Every divergence is either fixed or recorded in a reviewed **divergence registry** with a reason and evidence; the registry is tight (stale entries fail).
4. Benchmarks reproduce the v0 `scripts/bench` measurements on the N150 so DESIGN §4's "legacy vs Rust" table is measured, not estimated.
5. **Cross-platform determinism:** every tier-1 target (README §5.7) and the WASM build produce byte-identical canonical output JSON for the gating corpus (§7.2); a phase gate is green only when every platform lane is green.
6. **One machine-readable report** (§12) per run, schema-versioned, from which both the rendered summary and the CAP-13 Parity Diff viewer are generated; no verdict exists only in human text.

## 3. Non-goals
- Testing PoB2 itself. Oracle bugs are registered (`oracle_bug`), not patched in the fork by this harness.
- GUI parity (tree rendering, tooltips text). The harness emits data; CAP-13 renders the §12 report and is never part of a verdict.
- Cross-machine performance normalisation. Budgets apply to the reference machine only; other hosts (including the Windows/macOS/ARM64 lanes and WASM) report but do not gate. Determinism, by contrast, gates on every platform.
- Verifying against the live game. In-game numbers are out of scope; PoB2 is the reference.

## 4. The oracle

| Item | Definition |
|---|---|
| Engine | `pob2-core` v0: `bin/pob2` (Python CLI) → `lua/server.lua` JSON-lines RPC → `lua/pob2core/init.lua` driving PoB2's own objects headlessly (importers, `calcsTab` misc calculator, `PassiveSpec`). |
| Fork | `vendor/PathOfBuilding-PoE2` = `turlockmike/PathOfBuilding-PoE2@il-full` (upstream `dev` + Infernal Legion), head `0a0f8e4`. |
| Runtime | LuaJIT 2.1 with PoB's syntax backports (`$POB2_LUAJIT` or `luajit`), lua-zlib and lua-utf8 on `LUA_CPATH`. Offline only, on the Linux reference host only; Windows/macOS lanes compare against the stored snapshots and never run the oracle. |
| Pinning | The oracle commit must equal the fork commit in the Data Pack manifest (CAP-01). A snapshot whose oracle commit ≠ pack fork commit is rejected with `parity.commit_mismatch`. |
| Baseline fixture | `tests/fixtures/moonlaif.char.json` (GGG JSON, Witch3 = Witch/Lich, level 97, Standard) and `moonlaif.baseline.json` (PoB2 Full DPS run; `verified_vs_estimated`: real PoB2 engine, no gaps flagged; engine note: 14 tree nodes fail to resolve at boot, none allocated by moonlaif). |
| Float output | LuaJIT `tostring` formats numbers with 14 significant digits (`575.60316666667`). Legacy baselines therefore carry ≤ 14 digits. New captures use a harness-side serializer emitting 17 significant digits (round-trip exact binary64). |

## 5. Domain model

| Entity | Content |
|---|---|
| `CorpusEntry` | `id`, input file (XML / code / GGG JSON), provenance (source, date, game version, tree version), archetype tags, phase in which it becomes gating, config variants (§6.2), expected structural facts (class, ascendancy, level, allocated count, group count). |
| `Query` | A CAP-11 command or RPC call with params, e.g. `summary --main 8 --fulldps 8 --config enemyIsBoss=Uber`. Queries are data; the same Query runs on both engines. |
| `OracleSnapshot` | `{corpus id, query, oracle commit, fork commit, pack hash, capture time, precision (14\|17), outputs JSON, oracle diagnostics, oracle wall time}`. Immutable; content-addressed. |
| `MetricSpec` | output path (e.g. `minion.CombinedDPS`, `fullDPS[*].dps`, `nodes[id].value`) → tolerance class (`exact` / `float` / `iterative`, README §5.5) and comparison kind (scalar, keyed rows, set). |
| `ParityResult` | per (entry, query, metric): `pass \| fail \| divergence(id)`, Rust value, oracle value, abs/rel error, class. |
| `Divergence` | Registry entry (§8). |
| `BenchRecord` | `{git sha, pack hash, host fingerprint (CPU model, cores, OS/WSL kernel), target triple, build id, operation, threads, samples[], median, p95, budget, verdict}`. |
| `PlatformRun` | `{target (README §5.7 triple or `wasm32`), runner kind (native \| emulated), threads tested, per (entry, variant, query): canonical output hash, verdict, first_mismatch? {path, values per target}}`. |
| `ParityReport` | The run's single JSON artifact (§12), schema `pob2-parity/1`. |

## 6. Corpus and query matrix

### 6.1 Corpus
| Entry | Role | Gating from |
|---|---|---|
| `moonlaif` (GGG JSON) | Lich, spectres + skeletons, Infernal Legion on two spectre groups, curses/Blasphemy, Frost Bomb, quest rewards, runes/idols, Instilled anoint | Phase 0 |
| attack archetype (weapon hit, crit, leech) | offence: accuracy, attack speed, conversion | Phase 2 |
| DoT / ailment archetype (ignite or poison stacking, bleed) | ailment math, `DotCanStack`, DoT cap | Phase 2 |
| spell archetype (non-minion caster) | cast speed, spell crit, Spell Echo-style supports | Phase 2 |
| defence archetypes: ES, evasion, armour (one each) | pools, mitigation, EHP / max hit | Phase 5 |
| dual weapon set build (allocMode 1/2 nodes, set-bound groups) | weapon-set envs, cross-set Full DPS | Phase 7 |
| minion breadth (companion, totem, mirage) | non-spectre actors | Phase 7 |
| 0.5 PoE2 mechanics corpus: Runic Ward (`Runeforged` bases, below-1-Life pool, 5%/s regen), PoE2 Mageblood (14-Legacy duplicate scaling), Voices Sinister Sockets + Split Personality, Deflect + 50% Block cap / *Turtle Charm*, PoE2 Impale (`0.3`/60 Extract model + `oracle_bug` registry entry for PoB2's leftover `Data.lua:276` `0.1` constant), plus GGG `.build` round-trip fixtures | live 0.3–0.5 PoE2-native mechanics & Build Planner sharing parity | Phase 7 |
| synthetic micro-builds | one node / one item / one gem on a bare character; isolate a rule | per spec |
Real builds are stored as their original export; no hand edits. Each addition records why it adds coverage (domains not yet exercised).

### 6.2 Config variants
Every real build runs under its own saved config plus the CAP-10 presets `mapping` (None), `pinnacle` (default) and `uber`, so boss-dependent paths (penetration, `DamageTaken` MORE −70, enemy level floor 82) are always exercised.

### 6.3 Queries per build and variant
1. `info`, `groups` (structural, `exact`).
2. `summary` with each socket group as main, Full DPS = {that group}; plus one run with Full DPS = all enabled groups.
3. Player metrics: attributes, pools, Spirit, reservation, resists (`exact`); DPS family, speed, crit, hit chance (`float`); `TotalEHP`, `*MaximumHitTaken` (`iterative`).
4. Minion metrics per minion type: the moonlaif baseline fields Life, Armour, Evasion, EnergyShield, the five resists (incl. Physical), CombinedDPS, TotalDPS, TotalDotDPS, Speed, CritChance, CritMultiplier, HitChance, LifeRegenRecovery, LifeInc/LifeMore/LifeNetScaling; `IL_IgniteDPS` for IL groups.
5. `whatif` on 40 reachable unallocated nodes picked deterministically (the first 40 rows of a depth-3 `CombinedDPS` sweep, as v0 `scripts/bench`), default stats.
6. `nodepower --max-depth 2 --stat AllDPS` (all rows keyed by node id) and a full default-pair sweep.
7. Export round trip: Rust export → oracle import → oracle `summary` equals the original oracle `summary`, plus GGG Build Planner `.build` import/export round-trip against real GGG / `poe.ninja` `.build` fixtures (Phase 7).

### 6.4 Pinned moonlaif facts (from the baseline)
| Metric | Value | Class |
|---|---|---|
| `info` | Witch / Lich / 97, 128 allocated nodes, 10 socket groups | `exact` |
| group 5 (Frost Bomb) `TotalDPS` = `CombinedDPS` | 575.60316666667 | `float` |
| group 4 PlagueBringer spectre `CombinedDPS` / `IL_IgniteDPS` / `Life` | 58965.523932533 / 207688.32 / 81173 | `float` / `float` / `exact` |
| group 8 BogCorpseOneHandAxe `CombinedDPS` / `TotalDotDPS` / `IL_IgniteDPS` / `Life` | 22826.430764461 / 167.90651324278 / 152753.664 / 38144 | `float` / `float` / `float` / `exact` |
| RaisedSkeletonWarriors / Cleric / StormMage / Reaver `Life` | 24318 / 14195 / 13298 / 25073 | `exact` |
| All six minions: resists Fire 86, Cold 83, Lightning 83, Chaos 27; `LifeInc` 279, `LifeMore` 1.2 | — | `exact` |
| Groups 2, 6, 9 (curse / offering / Blasphemy) DPS | 0 | `exact` |
Comparisons against 14-digit legacy values use `float` at most; `exact` applies to integers and 17-digit captures.

## 7. Comparison rules

### 7.1 Rust vs oracle
- Tolerance classes are README §5.5 verbatim: `exact` (equal after PoB2 rounding), `float` (`|a−b| ≤ 1e-9 · max(1, |b|)`), `iterative` (`|a−b| ≤ 1e-6 · max(1, |b|)`). A metric's class is fixed in its MetricSpec; changing it is a registry entry, never a config edit.
- A key present on one side only ⇒ `parity.missing_key` failure (oracle-absent Rust additions such as `diagnostics`, `pack_hash`, `schema` are allow-listed by name).
- Non-finite values: oracle omits NaN/inf (v0 `pick`); Rust emits `null` + `output.non_finite`; the pair compares equal only when both mark the value absent.
- Keyed rows (`fullDPS`, nodepower `nodes`, `groups`) are matched by key (`source+name`, node id, group index), never by position; ranking order is compared after applying the Rust total order (value desc, id asc) to both sides, since v0's sort is unstable for ties.
- Set-valued outputs (candidate sets, shard unions, search hits) compare as sets plus counts.
- Determinism checks run Rust twice per query (1 thread and N threads) and require byte-identical JSON minus timing fields (`parity.nondeterministic` on failure).

### 7.2 Cross-platform determinism (C1/C2)
- **Lanes:** one lane per tier-1 target (Windows x86_64/ARM64, Linux x86_64/ARM64, macOS x86_64/ARM64, README §5.7) plus a `wasm32` lane running `pob2-wasm` under a headless runtime. Each lane runs the release-profile binary built for that target.
- **Rule:** for every (entry, variant, query), the canonical output JSON (CAP-11 envelope minus `ms`, `wall_ms` and host paths) hashes identically on every lane and at 1 and N threads per lane. Comparison across platforms is bitwise, never tolerance-based: tolerance classes apply only to Rust vs oracle. Any difference ⇒ `parity.platform_divergence` with the first differing path and the per-lane values.
- **Reference lane:** Linux x86_64 on the reference host also runs §7.1 against the oracle; other lanes inherit the oracle verdict only through hash equality with the reference lane, so a platform cannot pass parity with different numbers.
- **Known divergence sources the lanes are designed to catch:** platform `libm` transcendental functions (`pow`, `exp`, `log`; the engine must use one portable implementation on every target), compiler-introduced fused multiply-add or x87 extended precision, hash-order iteration, locale-dependent parsing or number formatting, float-to-text formatting differences, path separators and CRLF input handling (CAP-02 normalises input line endings), and thread scheduling in reductions (CAP-09 §8).
- **Runners:** native runners where available; an emulated runner is acceptable for determinism (results must still match) and is recorded as `runner kind: emulated`; emulated lanes never produce BenchRecords.
- **Cadence:** every change runs all lanes on the determinism subset (moonlaif, all §6.3 queries, under its saved config and `pinnacle`, plus all synthetic micro-builds); nightly, every phase gate and every release run the full gating corpus on all lanes. Cross-platform install checks (CAP-11 §15 item 9) run on the same lanes for releases.

## 8. Divergence registry
A reviewed file in the repository; each entry: `id`, `scope` (corpus ids × metric paths, globs allowed), `kind`, `justification`, `evidence` (fork file/line, in-game observation, or calculation trace), `allowed` (replacement tolerance or "skip"), `introduced_in` (pack/fork commit), `review_by` (next pack refresh).

| Kind | Meaning | Required evidence |
|---|---|---|
| `oracle_bug` | PoB2 computes a wrong value; Rust is right | fork file/line + reasoning; a Rust unit test pinning the correct rule |
| `rust_improvement` | Rust models something PoB2 does not (e.g. a line PoB2 leaves unparsed) | calculation test showing the improvement; CAP-03 coverage delta |
| `shared_gap` | neither engine models it; both report it | matching diagnostics on both sides (e.g. `tree.timeless_notable_unmodelled` in CAP-04; `skill.trigger_unmodelled` / `minion.mirage_unmodelled` while disabled in the oracle, CAP-06/07/08) |
| `known_unmodelled` | Rust does not yet model what PoB2 does | open work item; scope limited to builds that hit it; must carry a Rust diagnostic (`skill.unsupported_hook`, …) |
Rules: an unregistered divergence fails the gate; an entry whose scope no longer diverges fails as `parity.stale_divergence`; `known_unmodelled` entries are not allowed in a phase's own gating metrics.

## 9. Coverage gates
- **Parse:** Rust unparsed static lines ⊆ the oracle's 1,438 unparsed `ModCache` lines (CAP-01/03); per corpus build, Rust `unparsed_count` ≤ oracle unparsed count, with every extra registered.
- **Hooks:** unsupported behavior hooks used by a gating build = 0 or registered as `known_unmodelled` outside that phase's metrics.
- **Import:** zero `import.*` errors on gating builds; warnings listed in the report.

## 10. Benchmarks

### 10.1 Reference and method
Reference host: 4-core Intel N150, Linux under WSL2, release build, fixed CPU governor where available. Each operation: warm-up runs, then N timed samples (N ≥ 20; sweeps ≥ 5); report median and p95; host fingerprint recorded. Engine-internal time and end-to-end (CLI/RPC) time are both recorded, as v0 separates `ms` from `wall_ms`. Workload: moonlaif with main group 4 (PlagueBringer IL) and Full DPS {4}, matching v0 `scripts/bench`. Native runners of the other tier-1 targets and the WASM lane record the same BenchRecords with their target triple for trend tracking (`bench.host_mismatch`, info; never gating).

### 10.2 Budgets

| Operation | v0 measured (N150) | Rust budget (gates Phase 6+) |
|---|---|---|
| Cold start + pack load | 3.8–5.7 s engine boot | < 100 ms |
| Load build (GGG JSON) | 1.6–2.1 s | < 50 ms |
| Warm full summary (player + minion + Full DPS) | 0.6 ms engine / ~2 ms CLI (cached), 65 ms recalc | < 5 ms fresh recalc |
| Single-node what-if | 9–13 ms light main skill; 20–30 ms IL + Full DPS | < 0.5 ms |
| Full Node Power sweep, 4 cores, IL + Full DPS | 17–20 s (35–40 s single worker; 8.5 s light main skill) | < 500 ms (stretch < 200 ms) |
| Bounded sweep, depth ≤ 5, 4 cores | 1–4 s | < 50 ms |
| Memory | — | pack loaded < 150 MB RSS (CAP-01); per-build increment tracked |
Micro-benchmarks (tracked, not gating): full static parse corpus, pack open, ModDB `Sum` query, path/orphan rebuild (CAP-04 < 200 µs), ConfigContext resolution (CAP-10 < 50 µs), provenance overhead ≤ 3 % (CAP-03).

### 10.3 Regression policy
History is appended per commit. A median more than 10 % slower than the rolling median of the last 10 reference runs fails `bench.regression` unless the commit message references a registry-style justification; any budget breach fails `bench.over_budget` regardless of history.

## 11. Workflow
- **CI (every change):** snapshot mode — Rust vs stored snapshots for all gating entries on the reference lane; determinism checks (1 vs N threads) and the §7.2 cross-platform determinism subset on every lane; coverage gates; schema gate (CAP-11). Nightly: full corpus on every lane.
- **Capture (on oracle or corpus change):** live mode drives the v0 CLI/daemon (one warm daemon per build, `--workers 4`), writes 17-digit snapshots, and diffs them against the previous capture to flag oracle drift.
- **Phase gate:** README §3 table; green requires the reference lane parity verdict and every §7.2 lane green; the report lists every metric of the phase with class, worst relative error and registry ids used, plus the per-lane hash table.
- **Patch refresh drill (Phase 8 / Final phase):** rebuild pack from a newer fork commit (CAP-01 `refresh`) — or in Phase 8+ directly from GGG `.ggpk`/`.datc64` with zero PoB2 files present while using PoB2 strictly as comparison oracle — re-capture snapshots at that commit, run the full corpus; accept only with zero unregistered divergences and all registry entries re-reviewed.

## 12. Reports
One JSON `ParityReport` plus a rendered summary per run. Reports are artifacts of the run; the human-readable summary and the CAP-13 Parity Diff viewer are generated from the JSON, never hand-edited.

| Section | Content |
|---|---|
| `header` | `schema: "pob2-parity/1"`, harness version, git sha, pack hash, pack fork commit, oracle commit, snapshot precision, mode (`snapshot` \| `live`), phase (when a gate run), lanes run |
| `verdict` | `green` \| `red`, counts of pass / fail / divergence / oracle_error, list of failing diagnostic codes |
| `entries[]` | per corpus entry × variant × query: the input reference (corpus id, file hash, config variant, query exactly as run), `metrics[]` and the Rust and oracle diagnostics lists |
| `metrics[]` | `{path, class, comparison kind, rust, oracle, abs_err, rel_err, verdict: pass \| fail \| divergence, divergence_id?, explain?}`; `explain` is the CAP-11 `breakdown_tree` request (`build` = corpus id + variant, `stat`, `actor`) that reproduces the Rust provenance for that metric, present for every non-pass numeric metric |
| `platforms[]` | `PlatformRun` per lane: target, runner kind, verdict, output hash per (entry, variant, query), `first_mismatch` |
| `worst` | per tolerance class: worst relative error, its metric path and entry |
| `divergences` | registry ids used (with kind and scope) and stale ids |
| `coverage` | unparsed lines, unsupported hooks, import warnings; delta vs the previous run |
| `bench[]` | BenchRecords vs budgets and the v0 column; non-reference hosts flagged `bench.host_mismatch` |
| `timing` | capture and run times; the only section excluded when two reports are diffed |

Rules: ordering is deterministic (entries by corpus id, variant, query; metrics by path); numbers use 17-significant-digit round-trip formatting; within `pob2-parity/1` changes are additive only (same rule as CAP-11 §5.2), and the report's JSON Schema is versioned with the harness. A report that fails its own schema is `parity.report_invalid` and the run is red.

## 13. Edge cases
- **Oracle nondeterminism:** Lua `pairs` order leaks into v0 outputs (nodepower ties, search ordering). Such outputs are normalised (§7) before comparison; numeric values themselves must be stable across two oracle runs or the snapshot is rejected (`parity.oracle_unstable`).
- **Oracle failure:** crash, timeout or structured error on a query ⇒ the query is marked `oracle_error` and excluded from the verdict only via a registry entry; otherwise it fails.
- **Stale PoB data vs live game:** GGG JSON referencing nodes absent from the fork's tree (moonlaif: 14 at boot, none allocated) — both engines must report them; mismatched handling is a divergence.
- **Precision mixing:** a 14-digit legacy value compared under `exact` is an error in the MetricSpec, caught at harness load (`parity.precision_too_low`).
- **Time-dependent inputs:** none allowed; corpus files carry no timestamps that affect evaluation.
- **Missing platform lane:** a lane that does not run (runner unavailable, build failure) makes the gate red with `parity.platform_missing`; lanes are never skipped silently.
- **Platform-only divergence on a non-gating metric:** still a failure. Cross-platform equality has no tolerance and no registry escape; the fix is in the engine (portable math, ordering), never in the comparison.
- **Emulated lane disagrees with a native lane of the same target:** reported as `parity.platform_divergence` naming both runner kinds; treated as an engine or toolchain bug until shown otherwise.

## 14. Diagnostics
`parity.commit_mismatch`, `parity.missing_key`, `parity.value_mismatch`, `parity.nondeterministic`, `parity.stale_divergence`, `parity.oracle_unstable`, `parity.oracle_error`, `parity.precision_too_low`, `parity.coverage_regression`, `parity.platform_divergence`, `parity.platform_missing`, `parity.report_invalid`, `bench.over_budget`, `bench.regression`, `bench.host_mismatch` (info: non-reference host, not gating).

## 15. Dependencies
- CAP-11 CLI/daemon as the system-under-test interface; CAP-02 corpus import/export; CAP-01 pack manifest (fork commit, hash) and coverage report; CAP-03 unparsed sets; CAP-09 sweep invariants; CAP-10 presets.
- README §5.7 tier-1 target list (lanes); CAP-11 packaging (per-target release binaries, `pob2-wasm`).
- Consumed by CAP-13 (renders `ParityReport`, follows `explain` links through the CAP-11 SDK).
- External, offline, test-time only: `pob2-core` v0 checkout with the pinned fork submodule and LuaJIT toolchain (Linux reference host only); CI runners for every tier-1 target.

## 16. Verification & acceptance (of the harness itself)
1. **Self-consistency:** oracle vs oracle (two captures, same commit) passes every metric at its class; Rust vs Rust (1 vs N threads) is byte-identical.
2. **Fault injection:** perturbing one Rust output by 2e-9 relative fails a `float` metric; by 2e-6 fails an `iterative` metric while 5e-7 passes it; removing a key fails `parity.missing_key`; deleting a used registry entry fails the gate; adding an unused one fails `parity.stale_divergence`.
3. **v0 reproduction:** with the oracle on both sides, the harness reproduces all v0 test assertions on moonlaif (IL ignite 207688.32 and 152753.664, minion CombinedDPS and Life per group, whatif = nodepower at 1e-6, shard partition, pooled = single).
4. **Cross-platform lanes:** with an identical engine on every lane, all lanes report identical output hashes; injecting a 1-ulp perturbation into one output on one lane fails `parity.platform_divergence` naming that lane and path; disabling one lane fails `parity.platform_missing`; a deliberately platform-`libm`-backed `pow` in a test build diverges on at least one lane pair across the micro-build corpus (proving the lanes detect the class of bug they exist for).
5. **Report contract:** every run's `ParityReport` validates against `pob2-parity/1`; two runs of the same inputs produce reports identical outside `timing`; every non-pass numeric metric carries an `explain` request that the CAP-11 SDK answers without error.
6. **Bench reproduction:** running the v0 workload through the harness on the N150 reproduces v0's published timings within their published ranges, establishing the legacy column of §10.2 on the same host and method used for Rust.
