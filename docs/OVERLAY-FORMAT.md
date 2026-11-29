# Custom JSON Overlay & Standalone Unique Catalog Format (`CAP-01` Phase 8)

`pob2-ggpk` compiles a verified `pob2_data::Pack` directly from a live Path of Exile 2 client (`Bundles2/` or `Content.ggpk`) with **zero PathOfBuilding-PoE2 runtime dependency**.

Because GGG keeps unique explicit mod roll ranges server-side and players/theorycrafters frequently want to test custom or unreleased content (new league uniques, reworked passives, datamined/preview skills and supports) **without rebuilding Rust**, `pob2-ggpk` supports two versioned JSON data layers:

1. **Standalone Unique Roll Catalog (`schema: "pob2-uniques/1"`)** — passed via `--uniques-catalog <path>` (or legacy alias `--uniques-overlay <path>`).
2. **Repeatable Custom JSON Overlays (`schema: "pob2-overlay/1"`)** — passed via repeatable `--overlay <file.json>` flags, applied in CLI order on top of the compiled pack.

---

## 1. CLI Usage

```powershell
# Export standalone unique roll catalog (combining .datc64 UniqueStashLayout+Words with explicit roll ranges)
pob2-ggpk export-uniques `
  --poe2 "C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2" `
  --ref-pack packs/poe2-0_5.pack `
  --out crates/pob2-ggpk/schemas/uniques-0.5.5h.json

# Compile a zero-PoB pack with standalone unique catalog + one or more custom JSON overlays
pob2-ggpk verify-pack `
  --poe2 "C:\Program Files (x86)\Steam\steamapps\common\Path of Exile 2" `
  --semantics crates/pob2-ggpk/schemas/skill-stat-map-0.5.5h.json `
  --uniques-catalog crates/pob2-ggpk/schemas/uniques-0.5.5h.json `
  --overlay my-custom-uniques.json `
  --overlay unreleased-0.6-skills.json `
  --out packs/poe2-0.5.5h-custom.pack
```

All overlay flags (`--uniques-catalog` and repeatable `--overlay`) are supported across `verify-pack`, `smoke-calc`, and `verify-corpus`.

---

## 2. Standalone Unique Catalog (`pob2-uniques/1`)

Stored per patch (e.g. `crates/pob2-ggpk/schemas/uniques-0.5.5h.json`):

```json
{
  "schema": "pob2-uniques/1",
  "game_version": "0.5.5h",
  "provenance": {
    "source": "pob2-ggpk export-uniques (live .datc64 UniqueStashLayout+Words + standalone roll catalog)",
    "client_datc64_names": 441,
    "catalog_entries": 443,
    "matched_client_names": 434
  },
  "uniques": [
    {
      "name": "The Vertex",
      "base": "Tribal Mask",
      "variants": [],
      "meta": [["Requires Level", "52"]],
      "implicits": 0,
      "lines": [
        "Has no Attribute Requirements",
        "+(20-30)% to Chaos Resistance",
        "+4 to Level of all Skills"
      ]
    }
  ]
}
```

Legacy bare JSON arrays (`[ { "name": ..., "base": ..., "lines": [...] } ]`) remain accepted for backwards compatibility.

---

## 3. Custom JSON Overlay (`pob2-overlay/1`)

Every custom overlay file must declare `"schema": "pob2-overlay/1"` and a non-empty `provenance.name`. All entity arrays (`uniques`, `passives`, `skills`, `supports`, `skill_stat_map`) are optional and default to empty.

```json
{
  "schema": "pob2-overlay/1",
  "provenance": {
    "name": "league-0.6-preview",
    "version": "1.0.0",
    "author": "theorycraft-team",
    "game_version": "0.5.5h",
    "description": "Preview uniques, passive rework, and unreleased active/support gems",
    "source": "patch-notes-2026-12"
  },
  "uniques": [
    {
      "name": "Band of the Frostweaver",
      "base": "Gold Ring",
      "variants": [],
      "meta": [["League", "Preview 0.6"]],
      "implicits": 1,
      "lines": [
        "15% increased Rarity of Items found",
        "+80 to maximum Life",
        "+25 to Intelligence"
      ]
    }
  ],
  "passives": [
    {
      "hash": 999001,
      "name": "Glacial Mastery Preview",
      "kind": "notable",
      "stats": [
        "+40 to maximum Life",
        "+20 to Intelligence"
      ],
      "x": 120.0,
      "y": -45.0,
      "connections": [364],
      "recipe": ["Distilled Guilt", "Distilled Ire", "Distilled Envy"]
    }
  ],
  "skill_stat_map": {
    "custom_cold_min": [
      { "$ctor": "skill", "name": "SkillData", "key": "ColdMin", "type": "LIST", "flags": 0, "keywordFlags": 0, "tags": [] }
    ],
    "custom_cold_max": [
      { "$ctor": "skill", "name": "SkillData", "key": "ColdMax", "type": "LIST", "flags": 0, "keywordFlags": 0, "tags": [] }
    ],
    "custom_support_more_cold": [
      { "$ctor": "mod", "name": "ColdDamage", "type": "MORE", "flags": 0, "keywordFlags": 0, "tags": [] }
    ]
  },
  "skills": [
    {
      "id": "CustomGlacialPulsePlayer",
      "name": "Glacial Pulse",
      "skill_types": ["Spell", "Damage", "Cold", "Area"],
      "cast_time": 1.0,
      "crit_chance": 10.0,
      "levels": {
        "20": { "levelRequirement": 70, "critChance": 10.0 }
      },
      "stat_sets": [
        {
          "label": "Glacial Pulse",
          "base_flags": ["spell", "hit", "area"],
          "constant_stats": [
            ["custom_cold_min", 100.0],
            ["custom_cold_max", 200.0]
          ],
          "stats": [],
          "levels": { "20": {} }
        }
      ]
    }
  ],
  "supports": [
    {
      "id": "SupportCustomCryoAmp",
      "name": "Cryo Amplification",
      "require_skill_types": ["Spell", "Cold"],
      "cost_multiplier": 125,
      "levels": { "1": { "levelRequirement": 1 } },
      "stat_sets": [
        {
          "label": "Cryo Amplification",
          "constant_stats": [
            ["custom_support_more_cold", 50.0]
          ],
          "stats": [],
          "levels": { "1": {} }
        }
      ]
    }
  ]
}
```

### Entity Semantics & Precedence

- **Repeatable ordering:** `--overlay a.json --overlay b.json` applies `a.json` then `b.json`. Later overlays win on matching unique `(name, variants)`, passive `hash`, skill/support `id`, or `skill_stat_map` key.
- **`uniques`:** Upserts into `ItemsSection::uniques`, automatically setting `base_resolved` against `ItemsSection::bases` and tagging `file = "overlay:<provenance.name>"`.
- **`passives`:** Upserts into the latest passive tree (`TreesSection::trees[0]`) by `hash`. Supports `kind` values `normal`, `notable`, `keystone`, `jewel_socket`, and `attribute`. Any `connections` hashes automatically wire bidirectional `Node::connections` and `Tree::edges`.
- **`skills` & `supports`:** Upserts both a `Gem` (into `SkillsSection::gems`, indexed by name, base name, variant ID, and granted effect ID) and a parallel `(Skill, detail)` pair (into `SkillsSection::skills` and `SkillDetailsSection::details`). `skill_types`, `require_skill_types`, `add_skill_types`, and `exclude_skill_types` accept either canonical `SkillType` names (e.g. `"Spell"`, `"Cold"`, `"Attack"`) resolved from live `ActiveSkillType.datc64` or raw 1-based numeric IDs.
- **Indexes & Provenance:** After all overlays apply, `IndexesSection` is rebuilt deterministically, and every overlay's `name`, `version`, `author`, `game_version`, `source`, file path, lowercase SHA-256 digest, and applied entity counts are persisted in `Pack::coverage_json()` under `"overlays"` (alongside `"unique_catalog"` provenance).
