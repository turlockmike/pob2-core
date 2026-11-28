# CAP-12 — Differential Oracle Parity & Performance Harness

## 1. Mapping to DESIGN.md
Implements DESIGN §3 **CAP-12**: an automated harness that runs identical builds and queries through the Rust engine and the legacy Lua PoB2 `il-full` oracle, anchored on the lvl 97 `moonlaif` Lich/Spectre/Infernal Legion build and expanding across attack, spell, ailment, ES/evasion/armour, dual-weapon-set and minion archetypes; explicit per-metric tolerances; transparent reporting of unparsed mods and divergences; latency/throughput budgets tracked over time on reference hardware. Serves Goal 2 (verified parity) and every row of DESIGN §4. Bound by constraints 1 (the oracle is never a runtime dependency), 2 (determinism is itself tested) and 5 (no silent tolerance changes, no hidden failures).

## 2. Goals
1. Every phase gate in README §3 is a single harness invocation with a binary verdict: green = zero unregistered divergences on the named builds and metrics.
2. Oracle outputs are captured once per (oracle commit, corpus entry, query) into versioned **snapshots**, so Rust CI runs without LuaJIT; live-oracle mode re-captures on demand.
3. Every divergence is either fixed or recorded in a reviewed **divergence registry** with a reason and evidence; the registry is tight (stale entries fail).
4. Benchmarks reproduce the v0 `scripts/bench` measurements on the N150 so DESIGN §4's "legacy vs Rust" table is measured, not estimated.

## 3. Non-goals
- Testing PoB2 itself. Oracle bugs are registered (`oracle_bug`), not patched in the fork by this harness.
- GUI parity (tree rendering, tooltips text).
- Cross-machine performance normalisation. Budgets apply to the reference machine only; other hosts report but do not gate.
- Verifying against the live game. In-game numbers are out of scope; PoB2 is the reference.

## 4. The oracle

| Item | Definition |
|---|---|
| Engine | `pob2-core` v0: `bin/pob2` (Python CLI) → `lua/server.lua` JSON-lines RPC → `lua/pob2core/init.lua` driving PoB2's own objects headlessly (importers, `calcsTab` misc calculator, `PassiveSpec`). |
| Fork | `vendor/PathOfBuilding-PoE2` = `turlockmike/PathOfBuilding-PoE2@il-full` (upstream `dev` + Infernal Legion), head `0a0f8e4`. |
| Runtime | LuaJIT 2.1 with PoB's syntax backports (`$POB2_LUAJIT` or `luajit`), lua-zlib and lua-utf8 on `LUA_CPATH`. Offline only. |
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
| `BenchRecord` | `{git sha, pack hash, host fingerprint (CPU model, cores, OS/WSL kernel), build id, operation, threads, samples[], median, p95, budget, verdict}`. |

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
7. Export round trip: Rust export → oracle import → oracle `summary` equals the original oracle `summary` (Phase 7).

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
- Tolerance classes are README §5.5 verbatim: `exact` (equal after PoB2 rounding), `float` (`|a−b| ≤ 1e-9 · max(1, |b|)`), `iterative` (`|a−b| ≤ 1e-6 · max(1, |b|)`). A metric's class is fixed in its MetricSpec; changing it is a registry entry, never a config edit.
- A key present on one side only ⇒ `parity.missing_key` failure (oracle-absent Rust additions such as `diagnostics`, `pack_hash`, `schema` are allow-listed by name).
- Non-finite values: oracle omits NaN/inf (v0 `pick`); Rust emits `null` + `output.non_finite`; the pair compares equal only when both mark the value absent.
- Keyed rows (`fullDPS`, nodepower `nodes`, `groups`) are matched by key (`source+name`, node id, group index), never by position; ranking order is compared after applying the Rust total order (value desc, id asc) to both sides, since v0's sort is unstable for ties.
- Set-valued outputs (candidate sets, shard unions, search hits) compare as sets plus counts.
- Determinism checks run Rust twice per query (1 thread and N threads) and require byte-identical JSON minus timing fields (`parity.nondeterministic` on failure).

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
Reference host: 4-core Intel N150, Linux under WSL2, release build, fixed CPU governor where available. Each operation: warm-up runs, then N timed samples (N ≥ 20; sweeps ≥ 5); report median and p95; host fingerprint recorded. Engine-internal time and end-to-end (CLI/RPC) time are both recorded, as v0 separates `ms` from `wall_ms`. Workload: moonlaif with main group 4 (PlagueBringer IL) and Full DPS {4}, matching v0 `scripts/bench`.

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
- **CI (every change):** snapshot mode — Rust vs stored snapshots for all gating entries; determinism checks; coverage gates; schema gate (CAP-11).
- **Capture (on oracle or corpus change):** live mode drives the v0 CLI/daemon (one warm daemon per build, `--workers 4`), writes 17-digit snapshots, and diffs them against the previous capture to flag oracle drift.
- **Phase gate:** README §3 table; report lists every metric of the phase with class, worst relative error and registry ids used.
- **Patch refresh drill (Final phase):** rebuild pack from a newer fork commit (CAP-01 `refresh`), re-capture snapshots at that commit, run the full corpus; accept only with zero unregistered divergences and all registry entries re-reviewed.

## 12. Reports
One JSON report plus a rendered summary per run: per entry × variant × query × metric verdicts; worst-error table per tolerance class; divergences used (with kinds); coverage numbers (unparsed, hooks, import warnings) vs the previous run; benchmark table vs budgets and v0. Reports are artifacts of the run; the human-readable summary is generated from the JSON, never hand-edited.

## 13. Edge cases
- **Oracle nondeterminism:** Lua `pairs` order leaks into v0 outputs (nodepower ties, search ordering). Such outputs are normalised (§7) before comparison; numeric values themselves must be stable across two oracle runs or the snapshot is rejected (`parity.oracle_unstable`).
- **Oracle failure:** crash, timeout or structured error on a query ⇒ the query is marked `oracle_error` and excluded from the verdict only via a registry entry; otherwise it fails.
- **Stale PoB data vs live game:** GGG JSON referencing nodes absent from the fork's tree (moonlaif: 14 at boot, none allocated) — both engines must report them; mismatched handling is a divergence.
- **Precision mixing:** a 14-digit legacy value compared under `exact` is an error in the MetricSpec, caught at harness load (`parity.precision_too_low`).
- **Time-dependent inputs:** none allowed; corpus files carry no timestamps that affect evaluation.

## 14. Diagnostics
`parity.commit_mismatch`, `parity.missing_key`, `parity.value_mismatch`, `parity.nondeterministic`, `parity.stale_divergence`, `parity.oracle_unstable`, `parity.oracle_error`, `parity.precision_too_low`, `parity.coverage_regression`, `bench.over_budget`, `bench.regression`, `bench.host_mismatch` (info: non-reference host, not gating).

## 15. Dependencies
- CAP-11 CLI/daemon as the system-under-test interface; CAP-02 corpus import/export; CAP-01 pack manifest (fork commit, hash) and coverage report; CAP-03 unparsed sets; CAP-09 sweep invariants; CAP-10 presets.
- External, offline, test-time only: `pob2-core` v0 checkout with the pinned fork submodule and LuaJIT toolchain.

## 16. Verification & acceptance (of the harness itself)
1. **Self-consistency:** oracle vs oracle (two captures, same commit) passes every metric at its class; Rust vs Rust (1 vs N threads) is byte-identical.
2. **Fault injection:** perturbing one Rust output by 2e-9 relative fails a `float` metric; by 2e-6 fails an `iterative` metric while 5e-7 passes it; removing a key fails `parity.missing_key`; deleting a used registry entry fails the gate; adding an unused one fails `parity.stale_divergence`.
3. **v0 reproduction:** with the oracle on both sides, the harness reproduces all v0 test assertions on moonlaif (IL ignite 207688.32 and 152753.664, minion CombinedDPS and Life per group, whatif = nodepower at 1e-6, shard partition, pooled = single).
4. **Bench reproduction:** running the v0 workload through the harness on the N150 reproduces v0's published timings within their published ranges, establishing the legacy column of §10.2 on the same host and method used for Rust.
