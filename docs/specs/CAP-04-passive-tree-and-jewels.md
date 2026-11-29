# CAP-04 — Passive Tree Graph, Pathfinding & Jewels

## 1. Mapping to docs/DESIGN.md
Implements [DESIGN](../DESIGN.md) §3 **CAP-04**: full PoE2 tree topology (class starts, ascendancy sub-trees, normal/notable/keystone/jewel-socket nodes, attribute travel choices, Weapon Set I/II split allocations); fast deterministic reachability, shortest paths, path costs and dependency (orphan) trees; Instilled/anointed notables and passive-granting items/ascendancies; jewel sockets and tree-altering jewels (radius modifiers/transformations, sub-tree extensions, Timeless replacements). Feeds CAP-09 sweeps (path cost = Node Power denominator) and the CAP-11 SDK tree layout primitive. Bound by C2 (allocations are immutable values; path/orphan indexes are shared read-only).

## 2. Goals
1. Given a BuildDoc's passive section and the Data Pack tree version, produce the **effective allocation**: every active node with its effective stats, weapon-set binding and source (allocated, granted by item, granted by ascendancy, instilled, jewel-added).
2. Path/orphan queries over the whole tree in microseconds, reusable from immutable per-allocation indexes (CAP-09).
3. Exact parity with the oracle's `PassiveSpec` for allocation validity, path distances (`pathDist`), dependency sets and node mods (`buildModListForNode`).

## 3. Non-goals
- Rendering and sprites. Node coordinates, edges and groups come from the pack (CAP-01) and are served read-only to UIs by the CAP-11 SDK `tree_layout` primitive; this spec uses them only for radius tests.
- PoE1 mastery-effect selection UI, PoE1 cluster jewel sub-graphs (PoE1 data is excluded by CAP-01 §7; the sub-tree extension mechanism stays generic so PoE2 content can use it).
- Timeless-jewel **notable** replacement while the oracle does not model it (see §6.6).

## 4. Domain model

### 4.1 Tree (per version, from the pack)
| Element | Fields (verified on `TreeData/0_5/tree.json`) |
|---|---|
| Node | `skill` hash, `name`, `stats` (text lines → pre-compiled mods), `group`, `orbit`, `orbitIndex` → (x, y), `connections` (with orbit), type flags `isNotable` (1,193), `isKeystone` (33), `isJewelSocket` (18), `isAttribute` (293, with `options` Str/Dex/Int "+5 to …"), `ascendancyName` (431), `isAscendancyStart`, `classesStart`, `isSwitchable` (+ per-ascendancy `options`, e.g. Lich ↔ Abyssal Lich), `isMultipleChoice`/`isMultipleChoiceOption`, `isFreeAllocate`, `unlockConstraint` `{ascendancy, nodes}`, `applyToArmour` (Smith of Kitava "Body Armour grants …"), `recipe` (Instill: three Liquid Emotions; 875 notables), `containJewelSocket`, `aliasPassiveSocket`, `sinister`, `noRadius`. |
| Class | 8 classes in `0_5` with ascendancy lists (e.g. Witch: Infernalist, Blood Mage, Lich, Abyssal Lich), data-driven and extensible to 10 classes in 1.0 (Shadow, Duelist) and 12 post-1.0 (Marauder, Templar). GGG class strings encode `<Class><index>` (`Witch3` = Lich). |
| Jewel slots | ordered `jewelSlots` (31 in `0_5`) — the index GGG JSON uses. |
| Radius table | per tree version from `data.jewelRadii` (Small 1000 … Very Large 1500, variable inner/outer rings), squared distances scaled by `PassiveTreeJewelDistanceMultiplier = 1.2`. |

### 4.2 Allocation state
`Allocation = { class, ascendancy, secondary_ascendancy, nodes: {hash → {weapon_set: 0|1|2, attribute_choice?, switch_choice?}}, jewels: {socket hash → item id} }` (stored in the BuildDoc, CAP-02).

### 4.3 Effective tree (derived, immutable)
`EffectiveTree = { active_nodes, node_mods[node] (after jewel transforms), node_source[node], path_dist[node], depends[node], points_used {normal, ascendancy, secondary, ws1, ws2}, diagnostics }`.

## 5. Contracts

| Operation | Input | Output |
|---|---|---|
| `effective_tree` | Allocation, items (for jewels/granted passives), pack | EffectiveTree |
| `path_to(target, mode)` | EffectiveTree, node, alloc mode 0/1/2 | ordered node list (shortest, deterministic tie-break by lowest hash), cost in points |
| `orphans_if_removed(node)` | EffectiveTree, node | set of nodes that lose connection to the class start (the node's dependency tree) |
| `allocate(nodes, mode)` / `deallocate(nodes)` | Allocation | new Allocation (path auto-filled when requested) + diagnostics |
| `switch_attribute(node, Str\|Dex\|Int)` | Allocation | new Allocation |
| `convert_version(to)` | Allocation | new Allocation + `tree.node_removed` diagnostics |

## 6. Behavioural rules

### 6.1 Validity & points
- A node is connected if a path of allocated nodes reaches the class start (or an alternate class start granted by a jewel) under the alloc-mode rule below; `unlockConstraint` nodes additionally require their listed nodes.
- Point accounting mirrors `CountAllocNodes`/`EstimatePlayerProgress`: class/ascendancy starts and `isFreeAllocate` nodes are free; ascendancy nodes count against 8 (secondary ascendancy: separate 8); `isMultipleChoiceOption` nodes do not count; **normal points used = allocated non-ascendancy − min(ws1, ws2)**; weapon-set points available = final-act quest points + `PassivePointsToWeaponSetPoints` (from mods "N Passive Skill Points become Weapon Set Skill Points"). Over-allocation is a warning (`tree.too_many_points`), not a rejection — the oracle allows planning over budget.

### 6.2 Weapon Set allocations
- Each allocated node has weapon set 0 (both sets), 1 or 2. Keystones, jewel sockets, `containJewelSocket` nodes and all ascendancy nodes are always 0 (`AllocNode` forces this).
- Path rule (`CanPathThroughAllocMode`): a path in mode m may traverse nodes of mode 0 or m. Pathing in mode 0 uses only mode-0 nodes.
- Node mods of a mode-n node receive a `Condition: WeaponSet<n>` tag (existing WeaponSet conditions on the node are rewritten to `WeaponSet<n>`). Jewel mods inherit the socket node's weapon set. The engine sets `Condition:WeaponSet<k>` from the evaluated env's active set (CAP-06 decides the set per socket group).
- Mismatched ws1/ws2 counts produce the oracle's warning (`tree.weapon_set_imbalance`).

### 6.3 Attribute and switchable nodes
- Attribute nodes (`+5 to any Attribute`) resolve to the chosen option's stats (`+5 to Strength|Dexterity|Intelligence`); default without a choice is the node's base stats, flagged `tree.attribute_choice_missing` (info).
- Switchable nodes take the variant for the current ascendancy (`options[ascendancyName]`).

### 6.4 Granted and instilled passives
- Item lines `Allocates <Notable>` (CAP-03 `GrantedPassive`) add the named notable as active without connectivity or point cost; on amulets this is the Instilled anoint (moonlaif: `Allocates Warlord Leader`). Name resolution uses the build's tree version; unknown names ⇒ `tree.unknown_granted_passive`.
- Instill recipes: the pack maps each notable's `recipe` (three emotions) so CAP-05 can validate or produce anoints from a recipe.
- Ascendancy-granted allocation (`AllocateFromNodeRadius`, intuitive-leap-like jewels such as From Nothing "Passives in Radius of Ritual Cadence can be Allocated without being connected") relax connectivity for nodes inside the stated radius; those nodes still cost points.
- Granted nodes never appear in `path_dist` candidate lists for sweeps (the v0 sweep excludes `granted` ids).

### 6.5 Jewels (radius & socket)
- Radius membership: node centre distance² ≤ outer² (and ≥ inner² for ring radii) after the 1.2 multiplier, using the socket's coordinates; `noRadius` nodes are never affected.
- Radius function kinds from CAP-03 jewel funcs: **Other** (modify nodes in radius, allocated or not as specified), **Self** (scale by allocated nodes/attributes in radius), **SelfUnalloc**, **Threshold** (`With at least 40 Intelligence in Radius …`). Evaluation order: Timeless transforms → Other → Self/Threshold, matching `buildModListForNodeList(finishJewels)`.
- Corrupted-jewel effects apply only to jewels in non-`sinister`, non-`containJewelSocket` sockets (`getCorruptedJewelEffect`), and never to Charms.
- Jewel limits (`Limited to N`) are enforced as warnings unless config `ignoreJewelLimits` is set.
- **PoE2 0.5 unique jewels:** **Voices** (Sapphire, Corrupted) allocates 2–4 `Sinister Jewel Sockets` that accept non-unique jewels only and are isolated from radius effects (`noRadius`); **Split Personality** (Ruby, Corrupted) grants `Can Allocate Passive Skills from the <Class>'s starting point` (enabling secondary class-start pathing, incl. Shadow & Templar starts); **Controlled Metamorphosis** (Diamond) relaxes connectivity for passives inside a variable inner/outer Ring radius.

### 6.6 Timeless (legion) jewels
Matches the fork exactly for PoE2's two Timeless Jewels — **Heroic Tragedy** (Kalguur: *Vorana*, *Medved*, *Olroth*) and **Undying Hate** (Abyssals: *Amanamu*, *Kulemak*, *Kurgal*, *Tecrod*, *Ulaman*): with a conqueror on the jewel, **keystones** in radius are replaced by the conqueror keystone (`<type>_keystone_<id>` legion node); for the **abyss** conqueror, normal attribute nodes gain `+3 to Tribute` and other normal nodes become `abyss_small_tribute`; **notables are not transformed** (the oracle's seed LUT path is commented out). The Rust engine emits `tree.timeless_notable_unmodelled` (warning) for each affected notable and CAP-12 registers it as a shared, known gap.

### 6.7 Determinism
Shortest paths use a 0-1 BFS (PoB `BuildNodePathsToRootNodes`) with neighbour iteration in ascending hash order; ties resolve to the lexicographically smallest node sequence. Dependency sets are computed by connectivity on the allocation graph with the removed node excluded.

## 7. Edge cases
- Character JSON from a newer game patch than the pack: unknown node hashes ⇒ `tree.unknown_node` error per hash, the rest of the tree evaluated (moonlaif: all 128 resolve in `0_5`).
- A weapon-set node whose only path runs through the other set's nodes ⇒ disconnected in that set (`tree.disconnected_node`).
- Deallocating a node that anchors a granted-radius allocation (From Nothing keystone radius) orphans the radius nodes only if they are not otherwise connected.
- Secondary ascendancy (`secondaryAscendClassId`) nodes count against their own budget.
- Version conversion drops nodes not present in the target version and reports each.

## 8. Diagnostics
`tree.unknown_version`, `tree.unknown_node`, `tree.disconnected_node`, `tree.too_many_points`, `tree.weapon_set_imbalance`, `tree.attribute_choice_missing`, `tree.unknown_granted_passive`, `tree.jewel_socket_empty`, `tree.jewel_limit_exceeded`, `tree.timeless_notable_unmodelled`, `tree.node_removed`.

## 9. Dependencies
CAP-01 (tree, radii, legion tables, recipes), CAP-02 (Allocation), CAP-03 (node and jewel mod parsing, jewel funcs), CAP-05 (jewel items, granted-passive lines). Consumed by CAP-08 and CAP-09.

## 10. Verification & acceptance
1. **moonlaif:** effective tree equals the oracle's `spec.allocNodes` (128 non-start nodes) plus granted `Warlord Leader`; attribute choices from `skill_overrides` match; points used match `CountAllocNodes`.
2. **Node mods:** for every active moonlaif node, the effective mod list (after Megalomaniac/Heart of the Well/Prism of Belief/From Nothing/Cataclysm Essence jewel effects) equals the oracle's `buildModListForNode` output.
3. **Path parity:** for every unallocated reachable node on moonlaif, `path_dist` equals the oracle's `node.pathDist` (3,270 sweep candidates per the v0 timing table); `orphans_if_removed` equals the oracle's `depends` for every allocated node.
4. **Weapon sets:** a corpus build with ≥ 4 nodes in each weapon set reproduces per-set Condition tagging and the oracle's ws1/ws2 counts; evaluating with each set active matches oracle outputs per set.
5. **Timeless:** a corpus build with a conqueror jewel reproduces the keystone replacement and abyss tribute behaviour; notables report the registered diagnostic.
6. **Performance:** full path/dependency rebuild for a 130-node allocation < 200 µs; single `path_to` < 10 µs on the N150.
