# CAP-03 — Modifier System & Mod Text Parser

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-03**: strongly typed, interned/indexed modifiers with PoE2 stacking semantics (flat/base, increased/reduced, more/less, overrides, flags, conversions, gained-as-extra, conditional predicates, per-stat multipliers, damage/skill/actor tag filtering); a deterministic natural-language parser pre-compiled at pack build and cached for dynamic item lines; source attribution on every mod at near-zero cost when breakdowns are off; explicit tracking of unparsed lines. Serves Goals 2 and 4. Bound by C3 (truthful diagnostics and explainability by design) and C2 (deterministic parse and query order).

## 2. Goals
1. A ModDB query returns exactly what the oracle's `ModStore`/`ModDB`/`ModList` return for the same mods and config — including PoB2's rounding at `More` and at scaled insertion.
2. Mod text → typed mods is deterministic, total (every line yields mods or an `unparsed` record) and matches PoB2's `Modules/ModParser.lua` results on the oracle's own cache (`Data/ModCache.lua`).
3. Hot-path queries allocate nothing and do not hash strings: stat names, conditions and multipliers are dense ids.

## 3. Non-goals
- Re-deriving GGG stat semantics from first principles where PoB2 already encodes them; the parser's target is PoB2 parity, with deviations recorded in the divergence registry (CAP-12).
- Free-form natural-language understanding beyond PoE2 mod grammar.
- Display text generation for tooltips (a describer may reuse stat descriptions later; out of scope here).

## 4. Domain model

### 4.1 Mod
| Field | Meaning |
|---|---|
| `stat` | Interned stat id (e.g. `Life`, `Damage`, `FireDamage`, `CritChance`, `Spirit`, `MinionModifier`, `ExtraMinionSkill`, `Multiplier:InfernalLegionBaseDamage`, `Condition:WeaponSet1`). |
| `kind` | `BASE`, `INC`, `MORE`, `OVERRIDE`, `FLAG`, `LIST`, `MAX`. Reduced/less are negative INC/MORE. |
| `value` | number, boolean (FLAG) or structured payload (LIST: nested mod, skill reference, granted passive, conversion record). |
| `flags` | Damage-mode bitset — PoB2 `ModFlag`: Attack, Spell, Hit, Dot, Cast, Thorns, Melee, Area, Projectile, Ailment, MeleeHit, Weapon, weapon types (Axe, Bow, Claw, Dagger, Mace, Staff, Sword, Wand, Unarmed, Fishing, Crossbow, Flail, Spear, Warstaff, Talisman), Weapon1H/2H/Melee/Ranged. A mod applies when `query.flags ⊇ mod.flags`. |
| `keyword_flags` | Skill-keyword bitset — PoB2 `KeywordFlag`: Aura, Curse, Warcry, Movement, Physical/Fire/Cold/Lightning/Chaos, Bow, Arrow, Trap *(protected & reserved for 1.0 Shadow `TrapTool`)*, Totem, Minion, Attack, Spell, Hit, Ailment, Poison, Bleed, Ignite, per-element Dot, plus `MatchAll`; legacy PoB2 flags `Vaal`, `Mine`, `Brand` are Phase 8 purge targets (0 PoE2 player gems). Default semantics: match **any** set bit; `MatchAll` requires all. |
| `tags` | Ordered predicate/scaler list (§4.2). |
| `source` | Compact source id (§4.3). |

### 4.2 Tags (exhaustive list from `Classes/ModStore.lua:EvalMod`)
| Tag | Behaviour |
|---|---|
| `Multiplier` | Scale value by a multiplier variable (`var`/`varList`, optional `actor`, `div`, `base`, `limit`/`limitVar`/`limitTotal`/`limitNegTotal`, `limitActor`). |
| `MultiplierThreshold` | Apply only when a multiplier ≥ threshold. |
| `PerStat` | Scale by a computed stat (`stat`, `div`, `actor`), e.g. FireDegen per `Life` for IL. |
| `PercentStat` | Value = percent of another stat. |
| `StatThreshold` | Apply when a stat ≥ / ≤ threshold. |
| `DistanceRamp` | Interpolate by configured distance. |
| `Limit` | Clamp the evaluated value. |
| `Condition` / `ActorCondition` | Boolean condition (with `neg`, `actor` = enemy/parent/player). Conditions include `WeaponSet1/2`, `LowLife`, `Moving`, `UsingCharm` *(legacy `Have<AbyssJewelType>` is a Phase 8 purge target: PoE2 has 0 Abyss Jewel bases; Abyssal Eyes are gear Augments)*. |
| `ItemCondition` | Predicate on equipped items (rarity, base, corrupted…). |
| `SocketedIn` | Applies only to gems socketed in a given slot/item. |
| `SkillName` / `SkillId` / `SkillPart` / `SkillType` / `GemTag` / `BaseFlag` | Skill-scoped filters *(legacy `includeTransfigured` is a Phase 8 purge target: 0 transfigured gems in PoE2)*. |
| `SlotName` | Restrict to an item slot (local mods). |
| `ModFlagOr` / `KeywordFlagAnd` | Alternative flag matching modes. |
| `MonsterTag` | Predicate on monster tags (spectres/enemy). |
| `GlobalEffect` | Marks buff/aura/curse/debuff payloads (`effectType`, `effectName`, `unscalable`); consumed by CAP-06 buff merging, not by plain queries. |

### 4.3 Source
`{kind, ref, line?}` where kind ∈ `Base`, `Tree(node)`, `Item(slot, item_id, section, line)`, `Rune(slot, socket)`, `Jewel(socket node, item)`, `Gem(group, gem, stat)`, `Config(var)`, `Buff(skill)`, `Derived(stage)`. Stored as a 32-bit id into a per-env source table; the human label is resolved only when a breakdown is requested. Source-prefix filtering (PoB's `cfg.source` match on the part before `:`) is supported.

## 5. ModDB query semantics (parity-critical)

| Query | Result |
|---|---|
| `Sum(BASE\|INC, cfg, stats…)` | Sum of matching values (tags evaluated) across own list and parent chain. |
| `More(cfg, stats…)` | Product of `(1 + v/100)` over matching MORE mods; **per ModDB layer** the product is rounded to 2 decimals (`round(x, 2)`) unless any contributing stat has a `highPrecisionMods` precision `p`, in which case it is floored to `p` decimals; the layer result multiplies the parent's. |
| `Flag(cfg, stats…)` | True if any matching FLAG is true. |
| `Override(cfg, stats…)` | First matching OVERRIDE value (own list before parent). |
| `List(cfg, stats…)` | All matching LIST payloads in order. |
| `Tabulate(kind, cfg, stats…)` | Matching `(value, mod)` rows — the provenance primitive. |
| `Max(cfg, stats…)` | Max of matching MAX mods. |
| `val(stat)` | `BASE × (1 + INC/100) × MORE`, returning 0 when BASE = 0 (`calcLib.val`). |
| `mod(stat)` | `(1 + INC/100) × MORE` (`calcLib.mod`). |

Scaled insertion (`ScaleAddMod`): unscalable mods are inserted unchanged; otherwise numeric values are multiplied by `scale` and rounded — floor to `highPrecisionMods` precision if defined (or `defaultHighPrecision` for non-integers), else `roundSymmetric` when `roundToNearest`, else truncate after `round(v·scale, 2)`; `+level` payloads floor. These rules apply to jewel radius effects, flask/charm effect and buff effect scaling.

## 6. Parser

### 6.1 Contract
Input: one normalized line (markup stripped, lower-cased for matching, numbers kept) plus context (`line kind`: tree/item/jewel/gem/flask/charm/rune/config-custom; `is_local` hint; slot category). Output: `ParseResult = { mods: [Mod], status: parsed | partial(remainder) | unparsed, rule_ids: [..] }`. PoB2 returns `(modList, extra)`; `extra` (unmatched remainder) maps to `partial`/`unparsed`.

### 6.2 Grammar (mirrors ModParser stages)
1. **Special-case table** (`specialModList`, ≈2,200 single-line entries plus generated variants) — exact/regex lines producing bespoke mods; tried first.
2. **Form** (`formList`): `N% increased|reduced|more|less`, `+N`, `+N%`, `N to M added <type> damage`, `adds N to M … to attacks|spells`, `penetrates N%`, `regenerate N(%) … per second`, `you gain`, `is N%` (override), `is doubled`, `immune to`, `cannot be`, cost forms, chance forms, `GRANTS` (local) / `GRANTS_GLOBAL`.
3. **Mod name** (`modNameList`): phrase → stat id(s).
4. **Mod flags** (`modFlagList`, `preFlagList`): `with attacks`, `spell`, `with bows`, `minions have …` (wraps into `MinionModifier` LIST), `allies in your presence …`, `while on low life` …
5. **Mod tags** (`modTagList`): `per N <stat>`, `while …`, `if you've … recently`, `for each …`, `against enemies that are …`.
6. **Jewel functions** (`jewelOtherFuncs`, `jewelSelfFuncs`, `jewelSelfUnallocFuncs`, `jewelThresholdFuncs`) — radius/threshold jewel lines become radius-function records consumed by CAP-04.
7. Two-pass behaviour: if pass 1 leaves a remainder, pass 2 retries with the alternate scan order (PoB2 calls `parseMod(line, 1)` then `parseMod(line, 2)`).

### 6.3 Determinism & caching
- All static lines are parsed at pack build (CAP-01) and stored with their `rule_ids`.
- Dynamic lines (crafted items, custom config modifiers) go through a process-wide, read-mostly cache keyed by `(normalized line, line kind)`; cache population is idempotent so concurrent fills are safe.
- Number placeholders: the cache key replaces numbers with `{n}` and stores a template; values are substituted at lookup (PoB2's unsupported-form logging uses the same normalisation).

### 6.4 Local vs global
Lines on items are classified local when PoB2 would: local defence/weapon stats (`Local*` mods, `adds … damage` on weapons, `% increased Armour` on armour, `% increased Spirit` on sceptres, attack speed/crit on weapons) carry `SlotName` scope and are consumed by CAP-05 item math, never added to the global ModDB.

## 7. Behavioural rules
- **Conversion & gain-as:** `X% of A converted to B` and `gain X% of A as extra B` produce structured LIST records `{from, to, pct, scope(skill|global)}`; CAP-08 applies PoE2's two-step conversion (Skill conversion first, then Global conversion and gain-as-extra simultaneously, scaling over-100% shares proportionally) with final-type-only modifier scaling (no PoE1 double-dipping).
- **Minion/ally wrappers:** `Minions have/deal …` ⇒ `MinionModifier` LIST payload; `Allies in your Presence …` ⇒ ally-aura payload (CAP-06/07 decide which actors receive it).
- **Bonded lines** (`Bonded: …`, enabled by Druid *Shaman* `CanUseBonded` or Idol bonded activation `SocketedIdolsUseBondedModifiers`) parse normally and carry their bonded activation gate (CAP-05).
- **`Allocates <Notable>`** ⇒ `GrantedPassive` LIST (CAP-04). `Allocates N Sinister Jewel Sockets` (*Voices*) and `Can Allocate Passive Skills from the <Class>'s starting point` (*Split Personality*) follow dedicated PoE2 jewel rules *(legacy PoE1 `Allocates X if you have the matching modifier on Forbidden …` is a Phase 8 purge target: 0 Forbidden Flame/Flesh jewels in PoE2)*.
- **Unsupported lines** listed in PoB2's `unsupportedModList` yield `status: unparsed` with `reason: known_unsupported`.

## 8. Edge cases
- Lines with embedded newlines (GGG `\n` in one mod, e.g. Lattice Sandals' movement-speed rune line): split into sub-lines only where PoB2 does; otherwise parse as one.
- Range text `(10-20)%` on unrolled uniques: resolved by CAP-05 variant/roll selection before parsing; the parser rejects unresolved ranges with `parse.unresolved_range`.
- Negative zero and `+0` values are preserved (some flags key off presence).
- Case/locale: matching is ASCII-lowercase; non-ASCII apostrophes normalized to `'`.

## 9. Diagnostics
`parse.unparsed_line` (warning; includes line, kind, source), `parse.partial_line` (warning; remainder text), `parse.known_unsupported` (info), `parse.unresolved_range` (error). Every result exposes `unparsed_count` and the list; CAP-11 surfaces them in `summary` and CAP-12 gates on them.

## 10. Dependencies
CAP-01 (stat id table, stat descriptions, skill names for `SkillName` matching, highPrecisionMods). Consumed by CAP-04/05/06/07/08/10.

## 11. Verification & acceptance
1. **Cache parity:** for all 10,022 lines in the fork's `Data/ModCache.lua`, the Rust parser yields mods structurally equal to the cached PoB2 mods (stat, kind, value, flags, keyword flags, tags). Allowed differences live in the divergence registry with justification. Lines PoB2 cannot parse (1,438) must be reported `unparsed`/`partial` by Rust too, unless Rust parses them correctly — each such improvement is listed and verified by a calculation test.
2. **Query parity:** property tests generate random mod sets (incl. tags, parent chains, high-precision stats) and compare `Sum/More/Flag/Override/List` against the oracle's ModDB through a CAP-12 micro-harness. `More` rounding must match exactly.
3. **moonlaif coverage:** all item, rune, jewel, tree and gem lines on moonlaif parse; unparsed count equals the oracle's for the same build (expected 0 unparsed on lines that affect DPS, per baseline `verified_vs_estimated`).
4. **Provenance cost:** with breakdowns disabled, a moonlaif summary is ≤ 3 % slower than a build compiled without source tracking (benchmark in CAP-12).
5. **Determinism:** parsing the full static corpus on 1 vs N threads yields identical mod tables and rule ids.
