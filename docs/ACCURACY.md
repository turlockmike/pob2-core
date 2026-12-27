# Accuracy, Parity & Coverage Report

How `pob2-core` checks its numbers, what those checks prove, and what they do not. Only Path of Exile 2 **1.0** (client 1.0.1) is supported.

- **Date:** `2026-12-27`
- **Data Pack:** `packs/poe2-1_0.pack`, built by `pob2-ggpk build-pack` from client `1.0.1`
- **Reference:** Path of Building 2 `0.28.1`, commit `60e8e7c4b761f12421c6b883e17cf6fa7a94ab65` (the `vendor/PathOfBuilding-PoE2` submodule)
- **Platform:** `x86_64-pc-windows-msvc`

## What each check proves

| Check | What it can show | What it cannot show |
|---|---|---|
| **Oracle parity** (`pob2-parity`) | The engine agrees with an independent program, upstream PoB2, on the same build. | That PoB2 is right. Where both read a rule the same wrong way, parity passes. |
| **Mechanic tests** (`crates/pob2-calc/tests`) | One rule gives a value worked out by hand from the client's stats and text. | Anything about rules without a test. |
| **Engine baseline** (`fixtures/baselines/engine-1_0.json`) | **That a number changed.** | **That any number is correct.** The engine wrote the baseline itself. |
| **Coverage audit** (`phase10_coverage_audit.rs`) | Which lines of game text the parser reads. | That a parsed line has the right effect. |
| **Live character checks** | The engine agrees with the game for that character. | Other builds. There are few of these. |

**A baseline detects change. It does not prove correctness.** When the baseline test fails, find out why the number moved. Rewrite the baseline only when the new value is explained, and say why in the commit.

---

## 1. Differential parity with Path of Building 2

`tools/oracle` runs PoB2 headless (LuaJIT) on the builds in `fixtures/` and stores what it computes as snapshots. `pob2-parity` evaluates the same builds with the Rust engine and compares every value. The snapshots cover offence, ailments, defence and EHP, minions, Full DPS, tree and item sweeps, breakdowns and the RPC layer.

| Phase | Pass | Registered divergence | Fail | Oracle errors |
|---|---:|---:|---:|---:|
| 0 import | 73 | 2 | 0 | 0 |
| 1 attributes, pools | 2,366 | 4 | 0 | 0 |
| 2 offence | 10,207 | 16 | 0 | 0 |
| 3 buffs, reservation, config | 39,537 | 35 | 0 | 0 |
| 4 minions, Full DPS | 253,961 | 48 | 0 | 0 |
| 5 defence, EHP | 276,578 | 68 | 0 | 0 |
| 6 sweeps, breakdowns, RPC | 494,859 | 85 | 0 | 0 |

A phase includes the ones before it, so the last row is the total. When these snapshots were first captured, the engine and the old pack failed 37,164 of the phase 6 comparisons.

### Tolerance classes

- **`exact`:** strings, booleans, integer counts, ranked candidate IDs, error codes and determinism hashes must be identical.
- **`float`:** relative error `<= 1e-9`.
- **`iterative`:** hits-to-die and EHP estimates, relative error `<= 1e-6`.

### Corrections to the reference

PoB2 0.28.1 has mistakes that can be proven from the client data or from its own code. `tools/oracle/lua/pob2core/corrections.lua` patches those in memory before a capture. The submodule is never edited. Each correction has an ID, a confidence, its evidence, and text that must match exactly once. Every snapshot header lists the corrections it was made with, so a snapshot is never silently "PoB2 plus something".

### The PoB model

Some differences are deliberate: the engine models more than PoB2 (for example the summoned Demon Magus, or real minion counts for swarms). Those would hide errors in the totals that contain them. The parity run therefore evaluates such builds with `SkillCatalog::use_pob_model`, which leaves the extra modelling out. Normal use never sets it.

### Builds outside the repository

The fixtures are synthetic or anonymous. During the move to 1.0, four real characters were compared too, in phases 4 and 5. They are private and not committed. That run found bugs which the fixtures missed: 1,030 differences at first and 488 at the end, against 21,527 matching values. The 488 trace to registered divergences, to groups PoB2 adds while loading ("Default Attack", "Thorns"), to its automatic weapon-set choice per socket group, and to how reservation is listed.

---

## 2. Parser and mechanic coverage

Measured by `crates/pob2-calc/tests/phase10_coverage_audit.rs` on the 1.0.1 pack:

| Domain | Lines read | Combat lines not read |
|---|---|---:|
| Passive tree | 7,722 / 7,962 | 240 |
| Unique items | 5,095 / 5,308 | 195 |
| Runes, soul cores, idols | 1,130 / 1,167 | 17 |
| Base items and affixes | 11,511 / 12,221 | 591 |

- The unread lines are new 1.0 mechanics that PoB2 does not model either. The exact list is `fixtures/baselines/unparsed-lines-1_0.tsv`, so a new unread line fails and so does a listed line that is now read.
- **PoB2's own parser cache:** every line that PoB2 0.28.1 parses gives the same modifiers here, except for lines where PoB2 has only a stub.
- **Skill hooks:** all 20 `preDamageFunc` hooks that skills use are implemented.

An unread line on an item or passive is never dropped silently: `summary` reports it as a diagnostic.

---

## 3. Registered divergences

[divergences.json](divergences.json) lists every accepted difference with its reason, evidence and scope. An unregistered difference fails the gate.

- **`oracle_bug`:** PoB2 is wrong.
- **`beyond_pob`:** the engine models something PoB2 leaves out, or reports it in another way.
- **`known_gap`:** PoB2 is ahead and the engine is behind.

| ID | Summary |
|---|---|
| `oracle_bug.runic_ward_multihit` | Runic Ward does not break on the first hit; PoB2 applies the PoE1 rule. |
| `beyond_pob.distance_more_damage` | Shield Charge and Rake damage at full distance. |
| `beyond_pob.native_support_stat_map` | Support gems whose stats PoB2 leaves unmapped. |
| `beyond_pob.incinerate_fuel_stage_cap` | Incinerate stops at the gem's maximum stage. |
| `beyond_pob.poe2_condition_wiring` | Conditions that lines ask for and PoB2 never sets. |
| `beyond_pob.poe2_stat_math` | Stats that no PoB2 module reads. |
| `beyond_pob.sibling_skill_stats` | Stats that PoB2 maps for one skill and not for its sibling. |
| `beyond_pob.multi_instance_supports` | Supports that add instances, with both the bonus and the penalty. |
| `beyond_pob.infusion_and_skill_stats` | Infusion, banner, Glory and other active-skill stats. |
| `beyond_pob.batch4_support_stats` | Further unmapped support stats. |
| `beyond_pob.enduring_legacy_reservation_and_granted_quality` | Enduring Legacy reserves Spirit per socketed Banner, checked against a live character. |
| `beyond_pob.demon_magus_actor` | The Demon Magus is a minion that casts the socketed Spell. |
| `beyond_pob.squire_actor` | The Squire is an actor with its gems and gear, partly from assumed numbers. |
| `beyond_pob.swarm_minion_count` | Swarm skills count their real number of minions. |
| `beyond_pob.client_spectres` | Spectres that the client allows and PoB2's list lacks. |
| `beyond_pob.strongbox_strangler_is_not_a_spectre` | A monster that the client does not allow as a Spectre. |
| `beyond_pob.guard_on_block_estimate` | Guard from blocked damage, reported as an estimate. |
| `beyond_pob.support_pool_follows_the_client` | Support lists contain every support of the client. |
| `beyond_pob.concussive_runes_shockwave` | The skill that Concussive Runes grants. |
| `beyond_pob.player_side_row_names` | Row label only. |
| `beyond_pob.over_limit_charms_stay_equipped` | Charms over the limit stay equipped, inactive and reported. |
| `beyond_pob.renamed_gem_is_reported` | A gem that 1.0 renamed is reported, not dropped. |
| `beyond_pob.blasphemy_reports_zero_costs` | Costs of 0 instead of unset. |
| `beyond_pob.item_life_rows_are_merged` | Two breakdown rows shown as one. |
| `known_gap.dark_consequences_rate` | No rate model for skills that a support triggers: Doedre's Undoing is **underestimated** (1,483 against 11,864 DPS in the test build). |
| `known_gap.bone_shrapnel_rate` | Same cause: Bone Shrapnel adds nothing. |

---

## 4. Known limits

- Trigger rates of skills that supports trigger, and Energy generation of meta gems, follow an older model than PoB2 0.28.1.
- PoB2's 0.28.1 rework of leech and its Decay system are not ported.
- Numbers that the client does not contain are estimates. They live in one named place each and are reported with an `..._estimate` diagnostic, for example the Spirit cost of Spectres and everything the Squire deals. The realism report instead names its estimated Remnant and Overflow fields in `resources.remnants.estimates`. The command line shows these at the default `--diagnostics` level.

---

## 5. Reproducing these checks

```bash
# Differential parity, phases 0-6
cargo run --release --locked -p pob2-parity -- \
  --phase 6 --corpus fixtures/corpus.json --snapshots fixtures/snapshots \
  --pack packs/poe2-1_0.pack

# Engine baseline: has any number changed?
cargo test --release --locked -p pob2-parity --test baseline

# Coverage audit
cargo test --release --locked -p pob2-calc --test phase10_coverage_audit -- --nocapture

# Self-test of the command line tool
./target/release/pob2 --selftest
```

Capturing new snapshots needs LuaJIT and the submodule: see "Updating to a new game or PoB2 version" in [CONTRIBUTING.md](../CONTRIBUTING.md).
