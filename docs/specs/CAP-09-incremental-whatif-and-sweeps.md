# CAP-09 — Incremental What-If & Parallel Optimization Sweeps

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-09**: immutable base snapshots plus lightweight overlay deltas so a single passive, item, rune, gem or config change reuses all unchanged work; candidate deduplication before evaluation; full-tree Node Power sweeps (single-node, full-path, per-point, offence/defence pair, any target stat incl. minion and Infernal Legion metrics) across all cores; bounded/filtered sweeps and a foundation for multi-point tree, anoint, support-gem and gear-upgrade searches. Serves the performance rows "single-node / single-item what-if < 0.5 ms", "full Node Power sweep (4 cores, Full DPS) < 500 ms (stretch < 200 ms)" and "bounded sweep (depth ≤ 5) < 50 ms" (DESIGN §4). Bound by C2 (determinism independent of OS, thread count and shard order; no in-place mutation during hypotheticals; lock-free shared base state).

## 2. Goals
1. A what-if is *defined* as "full recalculation of the edited BuildDoc"; incremental evaluation is an optimisation that must return bit-identical outputs (README §5.4). There is no "approximate fast path" whose numbers differ.
2. Reproduce every v0 sweep invariant (§9) and PoB2's own `PowerBuilder` semantics (`Classes/CalcsTab.lua`) for candidate selection, per-node value, path value and the offence/defence pair.
3. Evaluate each distinct candidate effect once per sweep (dedupe by effect key), then fan values back out to every node that shares it.
4. Scale near-linearly to the available cores with a fixed, index-ordered merge; the same sweep on 1 or N threads yields identical rows in identical order.
5. Generalise the overlay to every edit kind an agent needs (tree, item, rune, gem, config, main skill, Full DPS membership) so upgrade sweeps reuse the same machinery as Node Power.

## 3. Non-goals
- Global optimisation (ILP, beam search, genetic search over whole trees). CAP-09 provides the primitives (cheap deltas, sweeps, path costs); search strategies are caller-side or a later capability.
- Trade/price-aware upgrade ranking (DESIGN §5 Explicit Non-Goals); upgrade sweeps rank candidate items the caller supplies.
- Persisting snapshots across processes. Snapshots live in memory; the CAP-11 daemon keeps them warm.
- PoB2's GUI-only power report extras (cluster-notable power table, `powerMax` colour scaling).

## 4. Domain model

| Entity | Content |
|---|---|
| `Snapshot` | Immutable evaluated state of one (BuildDoc, ConfigContext, pack hash): EffectiveTree (CAP-04), resolved item set (CAP-05), resolved skills and supports (CAP-06), actors (CAP-07), every staged intermediate CAP-08 marks as reusable, per-env outputs, Full DPS per-skill passes plus their **input references**, and the coupling surface (§6.3). Shared read-only across threads. |
| `Overlay` | Ordered list of `Edit`s applied on top of a Snapshot. Applying an overlay never mutates the Snapshot; it yields a transient `OverlayEval` that borrows unchanged layers. |
| `Edit` | `add_nodes{ids, mode}`, `remove_nodes{ids}`, `set_attribute_choice{node, Str\|Dex\|Int}`, `replace_item{slot, item}` (PoB `repSlotName`/`repItem`), `replace_rune{slot, index, rune}` (`repRune`), `toggle_flask{slot}` / `toggle_charm{slot}`, `set_gem{group, index, gem/level/quality/enabled}`, `add_support{group, gem}`, `set_main{group}`, `set_fulldps{groups}`, `set_config{var: value}`, `add_custom_mod{line}`, `grant_passive{notable}` (anoint/Instill). |
| `DeltaResult` | For each requested stat: `{before, after, delta, pct}` with `pct = delta / \|before\| × 100`, `null` when `before = 0` (v0 shape); plus overlay diagnostics and the `pack_hash`. |
| `StatSelector` | Any CAP-08 output key (`CombinedDPS`, `FullDPS`, `TotalEHP`, `Life`, …), `Minion.<key>`, `IL` (sum of Full DPS rows whose source ends in `(Infernal Legion)`), `AllDPS` (player `CombinedDPS` + `Minion.CombinedDPS`), or the composite `offence/defence` pair (§7.3). Unknown keys ⇒ `sweep.unknown_stat` error, never a silent 0. |
| `Candidate` | `{node id, effect key, dist, alloc, asc, path set or depends set}`. |
| `SweepSpec` | `{kind: node_power \| path \| anoint \| support \| item \| rune \| config, stat, filters, limit, allocated, fulldps, max_depth, per_point, threads}`. |
| `SweepResult` | `{rows[], candidates, evals, unique_keys, ms, stat, threads, pack_hash, diagnostics}`; each row `{id, name, type, alloc, dist, asc, value, perPoint, pathValue?, offence?, defence?}` (v0 row names kept for CAP-12 diffing). |

Invariants:
- A Snapshot is never edited. "Commit" (CAP-11 `allocate`, `set_config`, …) builds a new BuildDoc and a new Snapshot; the old one stays valid for in-flight queries.
- An OverlayEval reads only its Snapshot, its Edits and the Data Pack. No global caches participate in results (the CAP-03 dynamic parse cache is content-addressed and value-neutral).
- `OverlayEval(snapshot, [])` reproduces the Snapshot's outputs exactly (delta 0, not ≤ ε).

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `snapshot(build, context)` | BuildDoc, ConfigContext (CAP-10) | Snapshot + diagnostics |
| `whatif(snapshot, overlay, stats, opts)` | opts: `fulldps` (default true), `ehp` (default: only if a requested stat needs it) | DeltaResult |
| `node_power(snapshot, spec)` | SweepSpec with `kind = node_power` | SweepResult |
| `path_power(snapshot, nodes, spec)` | explicit target list | per-target value of the whole path (§7.4) |
| `upgrade_sweep(snapshot, candidates, spec)` | list of Overlays (one per item/rune/gem/anoint/config candidate) | SweepResult ranked by stat |
| `shard(spec, i, n)` | shard index 1..n | the subset of unique effect keys owned by shard i (§8) |

All operations accept a cancellation token and a deadline; on expiry they return `sweep.cancelled` with the rows completed so far flagged `partial: true`.

## 6. Incremental evaluation

### 6.1 Layer graph
CAP-08 exposes its stages as layers with declared inputs. An Edit marks the minimal set of dirty layers; every layer downstream of a dirty layer recomputes; all others are borrowed from the Snapshot.

| Edit kind | First dirty layer | Typically reused |
|---|---|---|
| `add_nodes` / `remove_nodes` / `grant_passive` / `set_attribute_choice` | tree mod set (CAP-04 `node_mods` diff only; paths are *not* recomputed for what-ifs) | item resolution, gem levels, support eligibility, monster templates |
| `replace_item` / `replace_rune` | that slot's item math (CAP-05) → requirements → global ModDB | tree mods, other slots |
| `toggle_flask` / `toggle_charm` | flask/charm buff layer | tree, items, skills |
| `set_gem` / `add_support` | one socket group's skill resolution (CAP-06) | tree, items, other groups |
| `set_config` / `add_custom_mod` | config ModDB (CAP-10) and any skill whose gating reads the touched var | tree, items, skill resolution |
| `set_main` / `set_fulldps` | main-skill selection / Full DPS roll-up only | everything else |

### 6.2 Mod-set reuse
Tree edits are applied as a mod diff against the player ModDB: removed nodes' mods are masked, added nodes' pre-compiled mods appended at their deterministic insertion rank (README §5.2), so summation order equals a fresh build. Rounding points (CAP-03/08) are recomputed from the merged values, never patched by adding deltas to rounded numbers.

### 6.3 Full DPS per-skill reuse (port of the fork's cache)
The fork's `calcs.getMiscCalculator` captures, during the base pass, one snapshot per Full DPS skill keyed by `cacheSkillUUID(skill, env)`, together with (a) a reference copy of that skill's `baseSkillModList` and (b) the env's **coupling surface**: for every active skill, the `type/name` of each entry in its `buffList` plus all buff mods, and the meta markers `expoFlag` (skill has `InflictExposure`) and `expo<Element>` (has `<Element>ExposureChance`, Fire/Cold/Lightning/Chaos). On a later call a skill's cached passes are merged instead of recomputed iff the surface is equal (meta string and mod lists, `modListsEqual`) **and** the skill's own mod list is equal. Never reused: cross-weapon-set skills (`usingSkillSet ≠ env.weaponSet`) and triggered skills (`triggeredBy` or `skillData.triggered`).
Rust keeps the same correctness argument with structural equality on interned mod ids instead of table walks, and extends it to minion actors: a minion group's passes are reusable when its inherited-mod inputs (CAP-07 inheritance set) are equal too. Because Infernal Legion ignite is produced only in the Full DPS pass (CAP-07), `IL` deltas always exercise this path.

### 6.4 Fast mode
v0 `--fast` = PoB `skipEHP` plus env reuse. In Rust, EHP/max-hit solvers (CAP-08 `iterative` class) run lazily: they execute only when a requested stat or the offence/defence pair needs them. `TotalEHP` in a fast what-if is therefore never stale; it is either computed exactly or absent with `sweep.stat_skipped` info.

## 7. Node Power rules

### 7.1 Candidate selection (PoB `PowerBuilder` + v0 `nodepower`)
A tree node is a candidate iff all hold:
1. `modKey ≠ ""` (the node has at least one mod; key = concatenation of `[formatMod(mod)]` over its mods, PoB `PassiveTree.lua`).
2. Not granted (`mainEnv.grantedPassives`; CAP-04 granted set: Instilled anoints, item `Allocates …`).
3. Not hidden behind a locked ascendancy: for `unlockConstraint` nodes, every listed ascendancy node is allocated.
4. Unallocated, or allocated and `allocated = true` (refund candidates).
5. Reachable: `dist = pathDist` with `pathDist ≥ 1000` meaning unreachable; allocated candidates use `dist = 0`. Intuitive-leap-like effects lower `dist` to `max(min(leap.pathDist, dist), 1)` as in PoB.
6. `max_depth` unset or `dist ≤ max_depth`.
7. Optional filters (Rust extension, applied after 1–6): node type (normal/notable/keystone/socket/attribute), ascendancy only / exclude ascendancy, stat keyword substring over node text, weapon set mode.

### 7.2 Effect key and dedupe
`effect key = ("+" for unallocated | "-" for allocated) + modKey`. All candidates with the same key share one evaluation (moonlaif: 3,270 candidates → 1,439 unique keys). Rust additionally folds in the weapon-set alloc mode for mode-1/2 targets, because the same mods behave differently per set; the oracle never sees such candidates, so this cannot diverge from parity runs.

### 7.3 Per-node value
- Unallocated: evaluate overlay `add_nodes{node}`; allocated: `remove_nodes{node}`. The node alone is added (no path), exactly as PoB's override path.
- With a `stat`: `value = stat(after) − stat(base)`; for allocated nodes this is the removal delta (negative = loss), matching v0.
- Without a stat (PoB default parity mode): `offence = (D_after − D_base) / D_base` where `D = CombinedDPS + Minion.CombinedDPS`; `defence = ΔLifeUnreserved / max(3000, Life_base) + ΔArmour / max(10000, Armour_base) + ΔES_cap / max(3000, ES_cap_base) + ΔEvasion / max(10000, Evasion_base) + ΔLifeRegenRecovery / 500 + ΔEnergyShieldRegenRecovery / 1000`, with `ES_cap = EnergyShieldRecoveryCap` falling back to `EnergyShield` (`CalculateCombinedOffDefStat`, preserved verbatim for oracle parity). For allocated nodes both signs flip (v0). `value = offence`.
- **Full Power Report & 5-Dimension Scorecard + Red-Flag Constraint Gate (Phase 6 Rust extension, `README.md` §3):** Alongside PoB2's parity `offence/defence` pair, Rust what-if, Node Power, and item/unique upgrade comparisons produce a **Full Power Report** (best path + cumulative power along the way) and a **5-Dimension Scorecard** evaluating (1) Damage, (2) Total EHP + Weakest Max Hit (aware of 0.5 **Runic Ward**, **Sorcery Ward**, and **Deflect**), (3) Net Sustain (Life/ES/Runic Ward regen & recovery), (4) Unreserved Spirit + Mana Sustain, and (5) Speed/Feel, gated by explicit **Red-Flag Constraints** (broken resist caps, unmet attribute/level requirements, over-reserved Spirit/Mana, or dropped off-hands).
- `perPoint = value / dist` when `dist > 0`, else `value`.
- `fulldps` defaults to true (v0); with `fulldps = false`, `IL` and `FullDPS` selectors are rejected with `sweep.stat_needs_fulldps`.

### 7.4 Path value
For unallocated non-ascendancy candidates with `dist > 1`, `pathValue` evaluates `add_nodes{node.path}` (the full shortest path from CAP-04); at `dist = 1` it equals `value`. For allocated candidates with more than one dependent, `pathValue` evaluates `remove_nodes{depends}` (the orphan set). Path values are opt-in (`per_point` / `path` flag) because they cannot be deduped by effect key.

### 7.5 Ranking
Rows sort by `value` descending, ties broken by node id ascending (v0's unstable sort is replaced by a total order). `limit` truncates after sorting. `candidates` = rows before `limit`; `evals` = distinct effect keys evaluated.

### 7.6 Attribute travel nodes
The oracle evaluates an unallocated attribute node with its unswitched tree stats. Parity mode does the same. The opt-in `attribute_options` expands each such candidate into three (Str/Dex/Int, effect key suffixed with the option) evaluated via `set_attribute_choice`; these rows carry `variant` and are verified by allocate-and-recompute, not by the oracle sweep.

## 8. Parallelism & determinism
- Work unit = one unique effect key. Keys are sorted lexicographically; v0's static sharding (`key index mod n`) remains available for multi-process pools, while in-process sweeps use work stealing over the sorted key list.
- Each worker reads the shared Snapshot and owns a private scratch arena; no locks on the hot path. Results are written into a pre-sized slot per key and merged in key order, so floating-point reduction order never depends on scheduling.
- `threads` defaults to the available cores; `threads = 1` must produce byte-identical JSON (minus timing fields).

## 9. Upgrade-sweep foundations
- **Anoint ranking:** one `grant_passive` overlay per notable that has an Instill `recipe` (875 in `0_5`) and is not already allocated or granted; rows report the recipe emotions.
- **Support ranking:** for a socket group, one `add_support` (or `set_gem` replace) overlay per support gem passing CAP-06 eligibility for that group; ineligible supports are skipped and counted in `skipped` (never evaluated as zero).
- **Item/rune comparison:** caller-supplied items (BuildDoc item text) or runes per slot; requirement failures from CAP-05 are reported per row, not filtered silently.
- **Config sensitivity:** one `set_config` overlay per candidate var/value (e.g. each `enemyIsBoss` preset) for "what does this toggle buy" questions.
All reuse §6 layer reuse and §8 parallelism; rows keep the DeltaResult shape plus an `edit` echo.

## 10. Edge cases
- Candidate whose node is also on another candidate's path: values are independent single-node overlays; no cross-candidate state.
- Removing a node that orphans others: per-node value removes only that node (PoB override semantics); orphan consequences appear only in `pathValue`.
- Removing a jewel socket node removes the jewel's radius effects; adding a socket node with no jewel adds nothing but the node's own mods.
- Skills granted or lost by the edit (e.g. a keystone that disables a skill type, a node granting a skill) change the Full DPS skill set; the coupling surface differs and per-skill reuse falls back to recomputation.
- Edits referencing unknown ids ⇒ `sweep.unknown_node` / `overlay.unknown_item` errors (v0 `not_found`), surfaced per request, never dropped.
- A stat absent from both before and after (e.g. `Minion.Life` with no minion main skill) ⇒ `value = 0` plus `sweep.stat_absent` info, so agents can tell "no effect" from "not applicable".

## 11. Diagnostics
`sweep.unknown_stat`, `sweep.stat_absent`, `sweep.stat_skipped`, `sweep.stat_needs_fulldps`, `sweep.unknown_node`, `sweep.cancelled`, `overlay.unknown_item`, `overlay.invalid_edit`, `overlay.ineligible_support`, `overlay.requirement_unmet`, `cache.reuse_mismatch` (debug-verify mode only: incremental result ≠ fresh recalc; error).

## 12. Dependencies
- CAP-08: staged layers with declared inputs, Full DPS per-skill passes, lazy EHP.
- CAP-04: `path_dist`, `path_to`, `orphans_if_removed`, granted set, modKey.
- CAP-05/06/07/10: overlay targets (items/runes, gems/supports, minion inheritance, config).
- CAP-11 exposes `whatif`, `nodepower`, `allocate`/`deallocate` and upgrade sweeps; CAP-12 verifies and benchmarks.

## 13. Verification & parity acceptance
1. **No-op:** `whatif([])` delta is exactly 0 for every default stat (`CombinedDPS`, `Minion.CombinedDPS`, `FullDPS`, `IL`, `TotalEHP`, `Life`, `EnergyShield`).
2. **Whatif = Node Power:** for the top `AllDPS` node at `max_depth = 1` on moonlaif, `whatif(add top).AllDPS.delta == top.value` (`iterative` class, 1e-6, as v0).
3. **Allocate = whatif:** allocating that dist-1 node for real changes `AllDPS` by `top.value` (1e-6); deallocating restores `Minion.CombinedDPS` (`float`).
4. **Shards partition exactly:** for n = 3, the union of shard rows covers every node once and values equal the unsharded sweep (`float`).
5. **Pooled = single:** daemon multi-worker sweep equals single-engine sweep (`float`); Rust 1-thread vs N-thread sweep JSON is identical byte-for-byte.
6. **Incremental = fresh:** debug-verify mode recomputes every overlay from scratch and asserts bit equality, over the full moonlaif candidate set for `AllDPS`, `IL`, `TotalEHP` and the offence/defence pair (zero `cache.reuse_mismatch`).
7. **Oracle sweep parity:** Rust `node_power` on moonlaif (main group 4, Full DPS {4}, and main group 8, Full DPS {8}) matches the oracle's `nodepower` row-for-row: same candidate set (3,270), same unique-key count (1,439), values within `float` (`iterative` for EHP-based selectors).
8. **Performance (N150, 4 threads, moonlaif, IL main skill + Full DPS):** single-node what-if p50 < 0.5 ms; full sweep < 500 ms (stretch < 200 ms) versus v0 17–20 s; bounded sweep `max_depth ≤ 5` < 50 ms versus v0 1–4 s. Measured by CAP-12's bench suite.

## 14. Multi-slot optimizers (Phase 10)
Both optimizers search over CAP-09 overlays on one immutable `BaseSnapshot`, so the static PoB2 evaluation (and every parity output) is untouched. Candidates are scored with the fixed-order parallel runner (§8) and ties break on name / node hash, so results are bit-identical across runs and thread counts. Neither returns a change unless it is strictly better than the current build (`improved = false` otherwise, with no edits). Exposed as `optimize_links` / `optimize_respec` in `pob2-calc`, the `optimize` RPC method (CAP-11 §7.2) and `pob2 optimize <BUILD> --kind links|respec`.

### 14.1 Support-gem links solver
For socket group `g`, the solver works over K slots, one per enabled support gem in the group. Candidates are the group's current supports plus the `top` best new eligible supports. Eligibility is CAP-06 `can_support`, via `support_pool`, and new supports are ranked by their marginal value when added to the current links.

A deterministic beam search of width `beam` then fills the K slots, scoring each partial set as an overlay. In that overlay, kept supports stay in their slots and new ones take the freed slots at their natural maximum level with quality 0; slots not yet filled are disabled.

Constraints:
- A Lineage support is used once per character, so a Lineage support enabled in another group is never offered (`lineage_elsewhere`).
- No two supports in the set may share a gem family.
- With `gate`, finalists are tried best-first and the first legal one wins. A finalist is rejected (with an `optimize.gated` info diagnostic) if it raises a Red Flag absent from the base build (`spirit_over_reserved`, `attribute_unmet`, `resist_uncapped`), or if its main-skill `ManaCost` exceeds the unreserved Mana.

### 14.2 K-point tree respec
1. **Refund.** K times, refund the allocated leaf with the least loss. A leaf is a node whose `orphans_if_removed` set is only itself, so connectivity is preserved by construction. Refunds never touch ascendancy nodes, class starts, granted nodes, weapon-set-specific nodes, or sockets holding a jewel. The effective tree is rebuilt with `pob2-tree` after every step.
2. **Allocate.** Allocate as many frontier nodes as were refunded, best gain first. A frontier node is unallocated, at `path_dist = 1`, has stats, and is not an attribute or ascendancy node. Refunded nodes are excluded.
3. **Gate (optional).** With `gate`, any step that raises a new Red Flag is skipped.
4. **Verify.** The final allocation is rebuilt from scratch and must keep every intended node (`connected`) with an unchanged point count (`points_before = points_after`). If it does not, the solver returns the no-op with an `optimize.disconnected` warning.
