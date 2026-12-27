// Type declarations for @pob2/sdk (CAP-11 §5, §7; CAP-12 §12).
// Phase 0: hand-maintained against the specs. Once `pob2 schema` exists these are regenerated from it
// (CAP-11 §5.1) and the schema diff gate covers them.

export declare const SDK_VERSION: string;
export declare const SDK_SCHEMA: 'pob2/1';
export declare const SDK_PROTOCOL: 'pob2-rpc/1';
export declare const PARITY_SCHEMA: 'pob2-parity/1';
export declare const KNOWN_FEATURES: readonly Feature[];
export declare const METHOD_FEATURES: Readonly<Record<string, Feature>>;

/** Optional capabilities (CAP-11 §5.2); open enum. */
export type Feature =
  | 'breakdown' | 'tree_layout' | 'edit_session' | 'hover_delta' | 'heatmap'
  | 'nodepower' | 'upgrade' | 'subscribe' | 'export' | 'combo' | 'optimize' | (string & {});

/** CAP-11 §9 error codes plus SDK-side `transport` and `stale`. */
export type ErrorCode =
  | 'parse' | 'bad_args' | 'not_found' | 'no_build' | 'no_method' | 'unsupported'
  | 'unauthorized' | 'conflict' | 'version' | 'import' | 'pack' | 'cancelled' | 'engine'
  | 'transport' | 'stale' | (string & {});

export type Severity = 'error' | 'warning' | 'info';

/** The one diagnostics shape (docs/specs/README.md §5.3). */
export interface Diagnostic {
  code: string;
  severity: Severity;
  cap: string;
  subject: string;
  message: string;
  location?: string;
  data?: unknown;
}

/** Fields every result carries (CAP-11 §6.3). */
export interface ResultBase {
  schema?: string;
  pack_hash?: string;
  diagnostics?: Diagnostic[];
  [key: string]: unknown;
}

/** Fields echoed by every result derived from build state (CAP-11 §5.2 Identity). */
export interface BuildIdentity {
  build_id?: string;
  snapshot_id?: string;
  session?: string;
  revision?: number;
}

export interface Capabilities extends ResultBase {
  protocol: string;
  schemas: string[];
  methods: string[];
  features: Feature[];
  version: string;
  pack_hash: string;
  tree_versions: string[];
  platform: { os: string; arch: string; target?: string };
  transport: string;
  limits?: { max_request_bytes?: number; max_batch?: number };
  export_formats?: string[];
  load_formats?: string[];
}

export interface PingResult extends ResultBase { pong: boolean; version: string; boot_ms: number; workers: number }

export type LoadInput =
  | { xml: string; code?: never; json?: never; name?: string }
  | { code: string; xml?: never; json?: never; name?: string }
  | { json: string; xml?: never; code?: never; name?: string }
  /** GGG `.build` text; accepted only when `capabilities.load_formats` lists `build`. */
  | { build: string; xml?: never; code?: never; json?: never; name?: string };

/** `info` (CAP-11 §6.2): v0 keys plus Rust identity. */
export interface BuildInfo extends ResultBase, BuildIdentity {
  class?: string;
  ascendancy?: string;
  level?: number;
  treeVersion?: string;
  allocatedNodes?: number;
  mainSocketGroup?: number;
  source?: string;
  load_ms?: number;
  name?: string;
}

export type LoadResult = BuildInfo;

/** One item modifier line with its scope and CAP-03 parse status (Phase 1 inspect). */
export interface ItemLine {
  text: string;
  /** `local` lines modify the item itself; `global` lines feed the actor's ModDB. */
  scope?: 'local' | 'global' | (string & {});
  kind?: 'implicit' | 'explicit' | 'rune' | 'enchant' | 'corrupted' | (string & {});
  parse_status?: 'parsed' | 'partial' | 'unparsed' | (string & {});
}

/** An equipped item as `inspect` reports it; Phase 1 adds lines, computed local values and runes. */
export interface InspectItem {
  slot: string;
  name?: string;
  base?: string;
  status?: string;
  weapon_set?: 0 | 1 | 2;
  lines?: ItemLine[];
  /** Engine-computed local values (defences, Spirit, weapon damage/speed/crit), verbatim. */
  computed?: Record<string, number | null>;
  runes?: Array<{ index: number; name: string; status?: string; lines?: ItemLine[] }>;
  active?: boolean;
  [key: string]: unknown;
}

/** `inspect`: items, runes, gems, tree allocation, config with resolution status per id. Shape grows by phase. */
export interface InspectResult extends ResultBase, BuildIdentity {
  items?: InspectItem[];
  flasks?: InspectItem[];
  charms?: InspectItem[];
  runes?: unknown[];
  gems?: unknown[];
  tree?: unknown;
  config?: unknown;
}

export interface SocketGroup {
  index: number;
  label?: string;
  slot?: string;
  enabled?: boolean;
  includeInFullDPS?: boolean;
  gems?: unknown[];
  main?: boolean;
  [key: string]: unknown;
}

export interface GroupsResult extends ResultBase, BuildIdentity { groups: SocketGroup[] }

export interface BuildListEntry extends BuildIdentity { build_id: string; name?: string; [key: string]: unknown }
export interface BuildsResult extends ResultBase { builds: BuildListEntry[] }

export interface SelftestCheck { name: string; ok: boolean; detail?: unknown }
export interface SelftestResult extends ResultBase {
  passed: number;
  failed: number;
  platform: { os: string; arch: string; target?: string };
  checks: SelftestCheck[];
}

export interface CallOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
  onProgress?: (p: ProgressParams) => void;
  /** Resolve with `{id, result, ms}` instead of the bare result. */
  envelope?: boolean;
}

export interface ProgressParams { id: number; done: number; total: number; partial_rows?: unknown[] }
export interface SnapshotChanged { build_id: string; snapshot_id: string; cause?: string; session?: string | null; revision?: number; build_hash?: string }

/** In-memory WASM transport handle returned by `@pob2/sdk/wasm` `createWasmEngine` (CAP-11 §5.4). */
export interface WasmTransport {
  packHash?: string | null;
  treeVersions?: string[];
  call(req: unknown): unknown | Promise<unknown>;
  dispose?: () => void;
}

export interface ClientOptions {
  /** Server origin, e.g. `http://127.0.0.1:41234`. Default: `location.origin` in a browser. */
  url?: string;
  /** Per-launch token: sent as `Authorization: Bearer` (HTTP) or `?token=` (WebSocket). */
  token?: string | null;
  transport?: 'http' | 'ws' | 'wasm';
  /** Required when `transport === 'wasm'`: engine handle with `call(reqObj)`. */
  wasm?: WasmTransport | null;
  /** Per-request timeout; 0 disables. Default 30000. */
  timeoutMs?: number;
  /** Add `"jsonrpc": "2.0"` to every request. */
  jsonrpc?: boolean;
  /** Drop responses for superseded snapshots/revisions (`sdk.stale_response`). Default true. */
  dropStale?: boolean;
  /** Run the handshake automatically on the first call. Default true. */
  autoConnect?: boolean;
  fetch?: typeof fetch;
  WebSocket?: typeof WebSocket;
  /** Persistent store for content-addressed `tree_layout` results (e.g. a localStorage wrapper). */
  layoutStore?: LayoutStore | null;
}

/** Synchronous key/value store the SDK uses to persist `tree_layout` by `layout_hash` (CAP-11 §5.5). */
export interface LayoutStore {
  get(key: string): unknown;
  set(key: string, value: unknown): void;
}

export interface BatchCall { method: string; params?: Record<string, unknown> }
export interface BatchOutcome { method: string; result?: unknown; error?: Pob2Error }

export interface ClientEvents {
  notification: { method: string; params: Record<string, unknown> };
  progress: ProgressParams;
  snapshot_changed: SnapshotChanged;
  diagnostic: Diagnostic;
  close: { code?: number; reason?: string };
}

export declare class Pob2Error extends Error {
  constructor(code: ErrorCode, message: string, extra?: { data?: unknown; diagnostic?: Diagnostic; status?: number; method?: string; id?: number });
  code: ErrorCode;
  data?: any;
  diagnostic?: Diagnostic;
  status?: number;
  method?: string;
  id?: number;
  readonly stale: boolean;
}

export declare function makeDiagnostic(code: string, severity: Severity, subject: string, message: string, data?: unknown): Diagnostic;
export declare function parseVersionTag(tag: unknown): { name: string; major: number } | null;
export declare function checkCompatibility(caps: unknown): Pob2Error | null;

// ---- CAP-11 §5.3 UI-ready primitives (Phase 1 / CAP-13 M1) ----

/** Alloc mode for path distances: 0 = both weapon sets, 1 = Weapon Set I, 2 = Weapon Set II. */
export type AllocMode = 0 | 1 | 2;

export interface TreeLayoutNode {
  id: number;
  name: string;
  /** Open enum: `normal` | `notable` | `keystone` | `jewel_socket` | `class_start` | `mastery` | … */
  type: string;
  x: number;
  y: number;
  group?: number;
  orbit?: number;
  orbit_index?: number;
  ascendancy?: string;
  class_start?: string | boolean;
  icon_key?: string;
  is_jewel_socket?: boolean;
  is_attribute?: boolean;
}

export interface TreeArc { cx: number; cy: number; r: number; from_angle: number; to_angle: number }
export interface TreeEdge { a: number; b: number; kind: 'line' | 'arc'; arc?: TreeArc }

export interface TreeLayout extends ResultBase {
  tree_version: string;
  /** Content address: f(pack hash, tree version). */
  layout_hash: string;
  bounds?: { min_x: number; min_y: number; max_x: number; max_y: number };
  nodes: TreeLayoutNode[];
  edges: TreeEdge[];
  groups?: Array<{ id: number; x: number; y: number; orbits: number[] }>;
  ascendancies?: Array<{ name: string; origin_offset?: unknown; bounds?: unknown }>;
  classes?: Array<{ name: string; start_node: number }>;
}

export type NodeSource = 'allocated' | 'granted' | 'instilled' | 'jewel' | 'class_start' | (string & {});

export interface TreeStateNode {
  id: number;
  allocated: boolean;
  weapon_set: 0 | 1 | 2;
  source?: NodeSource;
  attribute_choice?: string;
  reachable?: boolean;
  dist?: number | null;
  path_cost?: number | null;
}

export interface TreePoints { normal?: number; ascendancy?: number; secondary?: number; ws1?: number; ws2?: number; available?: number }

export interface TreeState extends ResultBase, BuildIdentity {
  nodes: TreeStateNode[];
  points: TreePoints;
  jewels?: Array<{ socket: number; item: unknown }>;
}

export type ParseStatus = 'parsed' | 'partial' | 'unparsed' | (string & {});

export interface NodeStatLine { line: string; parse_status: ParseStatus; mods?: unknown[] }

export interface NodeDetail extends ResultBase, BuildIdentity {
  id: number;
  name: string;
  type?: string;
  stats: NodeStatLine[];
  effective_stats?: Array<string | NodeStatLine>;
  path: number[];
  path_cost: number | null;
  orphans_if_removed: number[];
}

export interface TreeStateParams { revision?: number; mode?: AllocMode; session?: string; [key: string]: unknown }
export interface NodeDetailParams { build?: string; revision?: number; mode?: AllocMode; session?: string; [key: string]: unknown }

// ---- CAP-11 §6.4 summary ----

export interface PlayerSummary {
  TotalEHP?: number | null; Life?: number | null; LifeUnreserved?: number | null; Mana?: number | null; ManaUnreserved?: number | null;
  EnergyShield?: number | null; Armour?: number | null; Evasion?: number | null; Spirit?: number | null; PhysicalDamageReduction?: number | null;
  FireResist?: number | null; ColdResist?: number | null; LightningResist?: number | null; ChaosResist?: number | null;
  BlockChance?: number | null; SpellBlockChance?: number | null; EffectiveMovementSpeedMod?: number | null; LootRarity?: number | null;
  PhysicalMaximumHitTaken?: number | null; FireMaximumHitTaken?: number | null; ColdMaximumHitTaken?: number | null;
  LightningMaximumHitTaken?: number | null; ChaosMaximumHitTaken?: number | null;
  Str?: number | null; Dex?: number | null; Int?: number | null;
  AverageHit?: number | null; Speed?: number | null; CritChance?: number | null; CritMultiplier?: number | null; HitChance?: number | null;
  TotalDPS?: number | null; TotalDotDPS?: number | null; CombinedDPS?: number | null; FullDPS?: number | null; FullDotDPS?: number | null;
  /** Ailment DPS of the main skill, present only when the engine reports them. */
  IgniteDPS?: number | null; BleedDPS?: number | null; PoisonDPS?: number | null;
  /** Phase 3: reservation pools, regeneration recovery, charges and curse / mark limits. */
  SpiritReserved?: number | null; SpiritUnreserved?: number | null; ManaReserved?: number | null; LifeReserved?: number | null;
  LifeRegenRecovery?: number | null; ManaRegenRecovery?: number | null; EnergyShieldRegenRecovery?: number | null;
  PowerCharges?: number | null; PowerChargesMax?: number | null; FrenzyCharges?: number | null; FrenzyChargesMax?: number | null;
  EnduranceCharges?: number | null; EnduranceChargesMax?: number | null; EnemyCurseLimit?: number | null; EnemyMarkLimit?: number | null;
  [key: string]: number | null | undefined;
}

/**
 * Phase 4 minion / spectre actor summary (`summary.minion`, CAP-11 §6.4). Engine values verbatim; a key is
 * absent when the engine does not report it. `MinionType` is the minion id or spectre monster path.
 */
export interface MinionSummary {
  MinionType?: string | null; MinionName?: string | null; MinionLevel?: number | null;
  /** Legacy alias of `MinionType` (pre-Phase 4 responses). */
  type?: string | null;
  Life?: number | null; EnergyShield?: number | null; Armour?: number | null; Evasion?: number | null;
  FireResist?: number | null; ColdResist?: number | null; LightningResist?: number | null; ChaosResist?: number | null; PhysicalResist?: number | null;
  LifeInc?: number | null; LifeMore?: number | null; LifeRegenRecovery?: number | null;
  Speed?: number | null; AverageHit?: number | null; TotalDPS?: number | null; TotalDotDPS?: number | null; CombinedDPS?: number | null;
  CritChance?: number | null; CritMultiplier?: number | null; HitChance?: number | null;
  IgniteDPS?: number | null; BleedDPS?: number | null; PoisonDPS?: number | null;
  [key: string]: number | string | null | undefined;
}
/** One `summary.fullDPS` row (CAP-11 §6.4): engine values verbatim. */
export interface FullDpsRow {
  name: string;
  part?: string;
  dps: number | null;
  count?: number;
  /** Socket group / skill label; rows whose source ends with `(Infernal Legion)` feed `infernalLegionIgniteDPS`. */
  source?: string;
}

export interface SummaryParams { main?: number | string; fulldps?: string; config?: Record<string, unknown>; preset?: string; fields?: string[]; [key: string]: unknown }

export interface Summary extends ResultBase, BuildIdentity {
  build?: { source?: string; load_ms?: number; class?: string; ascendancy?: string; level?: number; treeVersion?: string; allocatedNodes?: number; mainSocketGroup?: number; mainSkill?: string };
  player: PlayerSummary;
  /** Present only for builds whose main skill summons a minion or spectre; `null`/absent ⇒ no minion section. */
  minion?: MinionSummary | null;
  fullDPS?: FullDpsRow[];
  /** Infernal Legion ignite DPS as the engine reports it; separate from (never part of) `minion.CombinedDPS`. */
  infernalLegionIgniteDPS?: number | null;
  unparsed_count?: number;
  unsupported_hooks?: unknown[];
  config?: { preset?: string; context_hash?: string; overrides?: unknown };
}

type P = Record<string, unknown>;

/** CAP-10 §6.7 named context presets (thin override bundles over `enemyIsBoss`). */
export type ContextPreset = 'mapping' | 'boss' | 'pinnacle' | 'uber';

/** `evaluate` params: summary flags plus per-query overrides; never mutates the build. */
export interface EvaluateParams extends SummaryParams {
  build?: string;
  preset?: ContextPreset | (string & {});
  /** Per-query config overrides (var → value; `null` resets to the schema default). */
  overrides?: Record<string, unknown>;
}

/** `set_main` result (v0 `{mainSocketGroup}` plus the new Snapshot identity). */
export interface SetMainResult extends ResultBase, BuildIdentity { mainSocketGroup: number }

/** One CAP-10 `ConfigOption` as listed by `config_schema`. */
export interface ConfigOption {
  var: string;
  section?: string;
  type?: 'check' | 'count' | 'countAllowZero' | 'integer' | 'float' | 'list' | (string & {});
  label?: string;
  default?: unknown;
  list?: Array<{ val: unknown; label?: string }>;
  gates?: unknown[];
  [key: string]: unknown;
}
export interface ConfigSchemaResult extends ResultBase { options: ConfigOption[]; presets?: string[] }

/** One current config value from `config_get`. */
export interface ConfigValue {
  var: string;
  value: unknown;
  default?: unknown;
  /** `input` | `placeholder` | `default` | `unknown` (CAP-10 §5). */
  status?: string;
  /** Gate status for the current build (`active` | `inactive`, CAP-10 §6.1). */
  gate?: string;
  [key: string]: unknown;
}
export interface ConfigGetResult extends ResultBase, BuildIdentity {
  values: ConfigValue[];
  preset?: string | null;
  context_hash?: string;
}

// ---- CAP-11 §5.3 / §7.2 M2 completion: Full DPS, breakdowns, export, edit sessions ----

/** `set_fulldps` selection: 1-based socket group indices, `"all"` or `"none"`. */
export type FullDpsGroups = number[] | 'all' | 'none';

/** `set_fulldps` result: the v0 groups list plus the new Snapshot identity. */
export interface SetFullDpsResult extends ResultBase, BuildIdentity { groups?: SocketGroup[] }

/** Where a breakdown entry comes from; `ref` uses the ids of `tree_layout` (node id), `inspect` (slot) and `groups`. */
export interface BreakdownSource {
  kind: 'tree_node' | 'item' | 'rune' | 'gem' | 'config' | 'base' | 'buff' | 'derived' | (string & {});
  ref?: string | number | { slot?: string; index?: number; group?: number; node?: number; var?: string; [key: string]: unknown } | null;
  label?: string;
}

/** CAP-08 multiplier buckets of one breakdown entry; each is an engine value or its contributing rows. */
export interface BreakdownBuckets {
  base?: number | BreakdownRow[] | null;
  inc?: number | BreakdownRow[] | null;
  more?: number | BreakdownRow[] | null;
  override?: number | BreakdownRow[] | null;
  flags?: unknown;
}

/** One contributing mod row (CAP-03 Tabulate): `(value, mod, source)`. */
export interface BreakdownRow { value: number | null; mod?: string | Record<string, unknown>; type?: string; source?: BreakdownSource }

/** One `breakdown_tree` entry with a stable `node_id`. */
export interface BreakdownTreeNode {
  node_id: string;
  label: string;
  value: number | null;
  /** Output key and CAP-08 formula id this entry evaluates. */
  key?: string;
  formula?: string;
  inputs?: Array<{ name: string; value: number | null }>;
  buckets?: BreakdownBuckets;
  rows?: BreakdownRow[];
  source?: BreakdownSource;
  children?: BreakdownTreeNode[];
}

/** `breakdown_tree` params besides `stat`. */
export interface BreakdownParams { actor?: 'player' | 'minion' | (string & {}); build?: string; session?: string; revision?: number; [key: string]: unknown }

/** `breakdown_tree` result: the tree for `stat` of `actor`. */
export interface BreakdownTreeResult extends ResultBase, BuildIdentity {
  stat: string;
  actor?: string;
  value?: number | null;
  root: BreakdownTreeNode;
}

/** `breakdown` result: the flat CAP-08 Breakdown of `stat`. */
export interface BreakdownResult extends ResultBase, BuildIdentity {
  stat?: string;
  actor?: string;
  value?: number | null;
  formula?: string;
  inputs?: Array<{ name: string; value: number | null }>;
  buckets?: BreakdownBuckets;
  rows?: BreakdownRow[];
}

/** `export` params: committed build, or an edit-session revision (exported without committing). */
export interface ExportParams { format?: ExportFormat; build?: string; session?: string; revision?: number }

/** Export format: `xml` / `code` always with feature `export`; `json` (GGG JSON) / `build` (GGG `.build`) only when `capabilities.export_formats` lists them. */
export type ExportFormat = 'xml' | 'code' | 'json' | 'build' | (string & {});

/** `export` result: `xml` (v0), `code` (share code), `json` (GGG JSON), or `build` (GGG `.build` JSON) for the requested format. */
export interface ExportResult extends ResultBase, BuildIdentity { format?: ExportFormat; xml?: string; code?: string; json?: string | Record<string, unknown>; build?: string }

/** One leaf of a {@link compareSummaries} result. */
export interface SummaryCompareRow { path: string; original?: unknown; reimported?: unknown; match: boolean; missing?: 'original' | 'reimported' }
/** Leaf-by-leaf comparison of two summaries (exact identity, no arithmetic). */
export interface SummaryComparison { ok: boolean; total: number; matched: number; rows: SummaryCompareRow[] }
/** `roundTrip` params: what to export and re-import. */
export interface RoundTripParams extends ExportParams { keep?: boolean; ignore?: string[]; name?: string }
/** `roundTrip` result. */
export interface RoundTripResult {
  format: ExportFormat; text: string; member: 'xml' | 'code' | 'json' | 'build'; export: ExportResult;
  original: Summary; reimported: Summary; loaded: LoadResult; comparison: SummaryComparison; ok: boolean; kept: boolean;
}
/** One corpus fixture from `GET /fixtures`; extra manifest fields (tags, gating phase, expected facts) are kept verbatim. */
export interface FixtureEntry { id: string; label?: string; format?: string; [key: string]: unknown }

export declare function exportPayload(r: unknown): string;
export declare function loadMemberFor(format: string, loadFormats?: string[]): 'xml' | 'code' | 'json' | 'build';
export declare const ROUND_TRIP_IGNORE: readonly string[];
export declare function compareSummaries(a: unknown, b: unknown, opts?: { ignore?: readonly string[] }): SummaryComparison;

/** One CAP-09 Edit as sent to `session_apply` / `hover_delta` / `whatif` (see `makeEdit`). */
export type Edit =
  | { kind: 'add_nodes'; ids: number[]; mode?: AllocMode }
  | { kind: 'remove_nodes'; ids: number[] }
  | { kind: 'set_attribute_choice'; node: number; choice: 'Str' | 'Dex' | 'Int' }
  | { kind: 'set_main'; group: number | string }
  | { kind: 'set_fulldps'; groups: FullDpsGroups }
  | { kind: 'set_config'; config: Record<string, unknown> }
  | { kind: 'replace_item'; slot: string; item: string }
  | { kind: 'replace_rune'; slot: string; /** 1-based rune socket index (default 1; values < 1 are rejected with `bad_args`). */ index?: number; rune: string }
  | { kind: 'grant_passive'; notable: string }
  | { kind: 'add_support'; group?: number; gem: string }
  | { kind: 'set_gem'; group?: number; index?: number; gem?: string; level?: number; quality?: number; enabled?: boolean }
  | { kind: 'add_custom_mod'; text: string }
  | { kind: string; [key: string]: unknown };

/** `session_open` result. */
export interface SessionOpenResult extends ResultBase { session: string; revision: 0; snapshot_id: string; build_id?: string }

/** `session_apply` result; `summary_delta` is the CAP-09 DeltaResult over the default stats. */
export interface SessionApplyResult extends ResultBase {
  session?: string;
  revision: number;
  snapshot_id: string;
  summary_delta?: { delta?: Record<string, number | null>; pct?: Record<string, number | null>; [key: string]: unknown };
}

/** `session_undo` / `session_redo` result (pointer move only). */
export interface SessionRevisionResult extends ResultBase { session?: string; revision: number; snapshot_id: string }

/** `session_diff` result (deterministic edit order). */
export interface SessionDiffResult extends ResultBase {
  session?: string;
  from?: number;
  to?: number;
  edits: Edit[];
  /** BuildDoc paths changed. */
  build_diff: string[] | Array<{ path: string; [key: string]: unknown }>;
  output_deltas: Record<string, unknown>;
}

/** `session_commit` result: the build's new Snapshot. */
export interface SessionCommitResult extends ResultBase { build_id: string; snapshot_id: string; session?: string; revision?: number }

export declare function makeEdit<K extends string>(kind: K, fields?: Record<string, unknown>): { kind: K; [key: string]: unknown };

// ---- CAP-11 §5.3 / CAP-09 M3: live what-if, Node Power & Power Report, upgrade sweeps, search, subscribe ----

/** Wire params that read the committed build or an edit-session revision. */
export interface ReadTarget { build?: string; session?: string; revision?: number }

/** `whatif` params (CAP-11 §7.2; CAP-09 `whatif(snapshot, overlay, stats, opts)`). */
export interface WhatifParams extends ReadTarget {
  /** CAP-09 Edit overlay (Rust); the v0 `add` / `remove` node lists are accepted too. */
  edits?: Edit[];
  add?: number[];
  remove?: number[];
  /** CAP-09 stat selectors; default CombinedDPS, Minion.CombinedDPS, FullDPS, IL, TotalEHP, Life, EnergyShield. */
  stats?: string[];
  fulldps?: boolean;
  fast?: boolean;
  [key: string]: unknown;
}

/** One requested stat of a DeltaResult: `pct = delta / |before| × 100`, `null` when `before = 0` (CAP-09 §4). */
export interface StatDelta { before: number | null; after: number | null; delta: number | null; pct: number | null }

/** The five scorecard dimensions (README Phase 6): Damage, EHP + weakest max hit, Net Sustain, Spirit/Mana, Speed/Feel. */
export type ScorecardDimension = 'damage' | 'ehp' | 'sustain' | 'resources' | 'speed' | (string & {});

/** One engine metric of a scorecard dimension, verbatim (`weakest` marks the weakest max-hit metric). */
export interface ScorecardMetric extends StatDelta { stat: string; label?: string; weakest?: boolean }

/** One dimension of the 5-Dimension Scorecard; `verdict` is the engine's, never derived by a client. */
export interface ScorecardEntry {
  dimension: ScorecardDimension;
  label: string;
  metrics: ScorecardMetric[];
  verdict?: 'better' | 'worse' | 'same' | 'mixed' | (string & {});
}

/** 5-Dimension Scorecard attached to every what-if / hover / upgrade comparison (README Phase 6). */
export interface Scorecard { dimensions: ScorecardEntry[] }

/** Red-Flag constraint gate codes (open enum). */
export type RedFlagCode =
  | 'resist_uncapped' | 'attribute_unmet' | 'spirit_over_reserved'
  | 'resource_deficit' | 'oneshot_vulnerable' | 'es_recharge_interrupted' | 'dot_collapse'
  | (string & {});

/** One constraint the overlay breaks (uncapped resistance, unmet attribute requirement, over-reserved Spirit). */
export interface RedFlag {
  code: RedFlagCode;
  severity: Severity;
  message: string;
  /** What it concerns, e.g. `FireResist`, `Str`, `Spirit`, `item:Helmet`. */
  subject?: string;
  stat?: string;
  /** Engine value after the overlay and the limit it is compared with, verbatim. */
  value?: number | null;
  limit?: number | null;
}

/**
 * CAP-09 DeltaResult: `before` / `after` / `delta` / `pct` maps keyed by stat selector (`pct` null when `before = 0`),
 * plus the scorecard, red flags and overlay diagnostics.
 */
export interface DeltaResult extends ResultBase, BuildIdentity {
  stats?: string[];
  before?: Record<string, number | null>;
  after?: Record<string, number | null>;
  delta: Record<string, number | null>;
  pct: Record<string, number | null>;
  scorecard?: Scorecard;
  red_flags?: RedFlag[];
  /** Echo of the overlay evaluated. */
  edits?: Edit[];
}

/** `hover_delta` params: one node (path / orphan preview) or an Edit list (swap preview). */
export interface HoverDeltaParams extends ReadTarget {
  node?: number | string;
  edits?: Edit[];
  stats?: string[];
  mode?: AllocMode;
  /** Latest-wins key: a newer request with the same key cancels the older in-flight one (UI: `"hover"`). */
  coalesce?: string;
  [key: string]: unknown;
}

/** `hover_delta` result: DeltaResult + the evaluated path (unallocated) or orphan set (allocated). */
export interface HoverDeltaResult extends DeltaResult {
  node?: number;
  /** `add` for an unallocated node (its shortest path), `remove` for an allocated one (with orphans), `edits` otherwise. */
  action?: 'add' | 'remove' | 'edits' | (string & {});
  path: number[];
  path_cost: number | null;
  orphans?: number[];
}

/** Options of `whatif` / `hoverDelta` / `search`: wire params next to the call options. */
export type ParamOptions<T> = CallOptions & T;

/** CAP-09 SweepSpec subset accepted by `nodepower` / `heatmap`. */
export interface NodePowerParams extends ReadTarget {
  /** Any CAP-09 selector: `AllDPS`, `IL`, `FullDPS`, `TotalEHP`, `Life`, `EnergyShield`, `Minion.CombinedDPS`, `offence/defence` (default). */
  stat?: string;
  max_depth?: number;
  per_point?: boolean;
  allocated?: boolean;
  limit?: number;
  /** Request path values and Power Report `path_steps`. */
  path?: boolean;
  filters?: { type?: string[]; ascendancy?: 'only' | 'exclude'; keyword?: string; mode?: AllocMode; [key: string]: unknown };
  ids?: number[];
  shard?: [number, number];
  fulldps?: boolean;
  /** Set by the SDK when `onProgress` is given on the WebSocket transport. */
  stream?: boolean;
  [key: string]: unknown;
}

/** `heatmap` params (CAP-11 §5.3). */
export type HeatmapParams = NodePowerParams;

/** One step of a Power Report path: the node, its own value and the cumulative power along the path so far. */
export interface PowerReportPathStep { id: number; name?: string; value: number | null; cumulative: number | null; dist?: number }

/** One CAP-09 SweepResult row (v0 row names kept); `rank` and `path_steps` are Rust additions. */
export interface SweepRow {
  id: number;
  name: string;
  type?: string;
  alloc: boolean;
  dist: number;
  asc?: boolean | string | null;
  value: number | null;
  perPoint: number | null;
  pathValue?: number | null;
  offence?: number | null;
  defence?: number | null;
  rank?: number;
  path?: number[];
  path_steps?: PowerReportPathStep[];
  variant?: string;
}

/** CAP-09 SweepResult. */
export interface SweepResult extends ResultBase, BuildIdentity {
  rows: SweepRow[];
  candidates: number;
  evals: number;
  unique_keys?: number;
  ms?: number;
  stat: string;
  threads?: number;
  partial?: boolean;
}

/** `nodepower` result. */
export type NodePowerResult = SweepResult;

/** `heatmap.scale`: nearest-rank quantiles over the returned rows' `field` (default `value`). */
export interface HeatmapScale { min: number | null; max: number | null; p50: number | null; p95: number | null; field?: 'value' | 'perPoint' | (string & {}) }

/** `heatmap` result: SweepResult + scale (raw values only; colour mapping is the UI's job). */
export interface HeatmapResult extends SweepResult { scale: HeatmapScale }

/** One `upgrade` candidate overlay. */
export interface UpgradeCandidate { id?: string; label?: string; edits: Edit[]; [key: string]: unknown }

/** `upgrade` spec (CAP-09 §9). */
export interface UpgradeParams extends ReadTarget {
  kind?: 'anoint' | 'support' | 'item' | 'rune' | 'config';
  stat?: string;
  stats?: string[];
  slot?: string;
  /** 1-based rune socket index when `kind === 'rune'` (default 1; values < 1 are rejected with `bad_args`). */
  index?: number;
  group?: number;
  limit?: number;
  candidates?: Array<UpgradeCandidate | string>;
  stream?: boolean;
  [key: string]: unknown;
}

/** One ranked `upgrade` row: DeltaResult shape + edit echo, scorecard and red flags; requirement failures per row. */
export interface UpgradeRow extends Omit<DeltaResult, 'schema' | 'pack_hash' | 'diagnostics'> {
  id?: string;
  label: string;
  value: number | null;
  rank?: number;
  edits: Edit[];
  recipe?: string[];
  requirements_failed?: string[];
}

/** `upgrade` result. */
export interface UpgradeResult extends ResultBase, BuildIdentity {
  kind: string;
  stat: string;
  rows: UpgradeRow[];
  candidates: number;
  evals: number;
  /** Ineligible candidates (e.g. supports that fail CAP-06 eligibility), never evaluated as zero. */
  skipped?: number;
  partial?: boolean;
}

/** `search` params (CAP-11 §8). */
export interface SearchParams { query?: string; in?: 'nodes' | 'gems' | 'items' | 'uniques' | 'bases' | 'mods' | 'runes' | 'config' | (string & {}); limit?: number; build?: string; [key: string]: unknown }

/** Code-point span of a matched field. */
export interface MatchSpan { field: string; start: number; end: number }

/** One `search` hit; node hits carry v0 `{id, name, type, alloc, dist, stats}`. */
export interface SearchHit { id: number | string; name: string; type?: string; alloc?: boolean; dist?: number | null; stats?: string[]; domain?: string; match_spans?: MatchSpan[]; [key: string]: unknown }

/** `search` result. */
/** `encyclopedia` params (Phase 9): exactly one of query / topic / check_trap, or only the filters. */
export interface EncyclopediaParams {
  query?: string;
  topic?: string;
  check_trap?: string;
  status?: 'live' | 'redesigned' | 'poe1-only' | 'poe1' | 'unconfirmed' | (string & {});
  category?: string;
  /** Max search results (default 20, 0 = all). */
  limit?: number;
}
export type EncyclopediaStatus = 'Live' | 'Redesigned' | 'PoE1Only' | 'Unconfirmed';
export interface EncyclopediaHit {
  id: string; title: string; category: string; status: EncyclopediaStatus; patch: string;
  match_kind: 'Exact' | 'Prefix' | 'Keyword' | 'Text'; summary: string; engine_stats: string[];
}
/** A false statement an agent might make and its patch-stamped correction. */
export interface TrapClaim { claim: string; match_all: string[]; unless?: string[]; correction: string }
export interface EncyclopediaEntry {
  id: string; title: string; category: string; status: EncyclopediaStatus; patch: string; summary: string;
  poe2_formula?: string | null; poe1_difference?: string | null; engine_stats: string[]; aliases: string[];
  sources: string[]; traps: TrapClaim[];
}
export interface TrapWarning {
  term: string; id: string; title: string; status: EncyclopediaStatus; patch: string;
  matched: 'claim' | 'name' | 'poe1_term'; claim?: string | null; correction: string; message: string;
  engine_stats: string[];
  /** `"[PoE2 <patch>] <source>"`. */
  citations: string[];
}
export interface EncyclopediaResult extends ResultBase {
  mode: 'search' | 'topic' | 'check_trap'; patch: string; verified: string; query: string;
  results?: EncyclopediaHit[]; total?: number; entry?: EncyclopediaEntry; traps?: TrapWarning[]; ok?: boolean;
}
export declare const ENCYCLOPEDIA_STATUSES: readonly string[];
export declare const REALISM_SCENARIOS: readonly ['single-boss', 'boss-adds', 'pack-clear'];

// ---- Phase 10: PoE2 Realism (CAP-08 §6.11), Combo / APL & Optimizers ----

/** Phase 10 PoE2-Native Realism Layer target topology (`CAP-08 §6.11`). */
export type RealismScenario = 'single-boss' | 'boss-adds' | 'pack-clear';

/** `realism` RPC params (`CAP-08 §6.11`, `CAP-11 §7.2`). */
export interface RealismParams extends ReadTarget {
  main?: number | string;
  preset?: ContextPreset | (string & {});
  config?: Record<string, unknown>;
  weapon_set?: 1 | 2;
  /** Combat target topology: `"single-boss"` (default), `"boss-adds"`, or `"pack-clear"`. */
  scenario?: RealismScenario;
  /** Pack size for `"pack-clear"` scenario (default 12). */
  pack_size?: number;
  /** Pinnacle boss Red-Flash slam interval in seconds (default 4.0). */
  slam_interval?: number;
  /** Optional explicit raw Red-Flash slam damage override. */
  slam_raw?: number;
  [key: string]: unknown;
}

export interface RealismDamageTypes {
  physical: number | null;
  fire: number | null;
  cold: number | null;
  lightning: number | null;
  chaos: number | null;
}

export interface RealismDotChannel {
  effective_pool: number | null;
  active_recovery_per_sec: number;
  taken_multiplier: number;
  max_survivable_raw_dps: number | null;
  benchmark_raw_dps: number;
  benchmark_taken_dps: number;
  time_to_die_s: number | null;
}

export interface RealismPoiseCycle {
  per_hit_buildup_pct: number;
  base_duration_s: number;
  escalation_window_s: number;
  first_proc_hits: number | null;
  first_proc_time_s: number | null;
  repeat_cycle_time_s: number | null;
  steady_state_uptime: number;
}

/** `realism` RPC result (`CAP-08 §6.11`, `CAP-11 §7.2`). */
export interface RealismResult extends ResultBase, BuildIdentity {
  scenario: RealismScenario;
  slam_interval_s: number;
  survival: {
    red_flash_slam: {
      guaranteed_max_hit: RealismDamageTypes;
      deflected_max_hit: RealismDamageTypes;
      weakest_type: string;
      weakest_guaranteed_max_hit: number | null;
      benchmark_slam_raw: number;
      red_flash_margin: number | null;
      one_shot_risk: number | boolean;
    };
    pack_swarm: {
      landed_hits_per_sec: number;
      dt_damaging_hit_s: number | null;
      es_recharge_active_in_swarm: boolean;
      es_recharge_effective_per_sec: number;
      ward_recovery_per_sec: number;
      swarm_incoming_dps: number;
      swarm_active_recovery: number;
      swarm_net_sustain: number;
      swarm_time_to_die_s: number | null;
      spike_1s_damage: number;
      swarm_roller_coaster_risk: number | boolean;
    };
    sustained_dot: {
      ele_ground: RealismDotChannel;
      non_poison_chaos: RealismDotChannel;
      poison: RealismDotChannel;
      bleed_standard: RealismDotChannel;
      bleed_aggravated: RealismDotChannel;
      weakest_channel: string;
      weakest_time_to_die_s: number | null;
    };
    pinnacle_boss_cycle: {
      slam_interval_s: number;
      slam_raw_damage: number;
      boss_cycle_stable: boolean;
      slam_recovery_time_s: number | null;
      survivable_slams_in_row: number;
      life_before_slam2_pct: number;
      es_before_slam2_pct: number;
      ward_before_slam2_pct: number;
      es_recharge_interrupted_by_boss: boolean;
    };
  };
  resources: {
    mana_cost_per_sec: number;
    mana_recovery_per_sec: number;
    net_mana_rate: number;
    life_cost_per_sec: number;
    life_recovery_per_sec: number;
    net_life_rate: number;
    mana_flask_sustained_per_sec: number;
    life_flask_sustained_per_sec: number;
    boss_mana_flask_reserve: number;
    boss_life_flask_reserve: number;
    time_to_oom_no_flask_s: number | null;
    time_to_oom_with_boss_flasks_s: number | null;
    mana_duty_cycle: number;
    life_duty_cycle: number;
    peak_dps: number;
    sustainable_dps: number;
    unusable_skill: boolean;
    remnants: {
      /** Names of the fields below that rest on an estimate, not on game data. Absent when none do. */
      estimates?: string[];
      pickup_efficiency: number;
      potency_multiplier: number;
      mana_remnants_active: boolean;
      mana_remnants_globes_per_sec: number;
      mana_remnants_recovery_per_sec: number;
      life_remnants_active: boolean;
      life_remnants_globes_per_sec: number;
      life_remnants_recovery_per_sec: number;
      kalguur_ward_remnants_active: boolean;
      kalguur_globes_per_sec: number;
      kalguur_ward_recovery_per_sec: number;
      meditate_es_overflow_active: boolean;
      mana_overflow_cap: number;
      life_overflow_cap: number;
      ward_overflow_cap: number;
      es_overflow_cap: number;
    };
  };
  geometry: {
    scenario: RealismScenario;
    geometry: Record<string, unknown>;
    hits_per_use_single_boss: number;
    hits_per_use_pack_clear: number;
    hits_per_use_scenario: number;
    base_combined_dps: number;
    single_boss_dps: number;
    pack_clear_dps: number;
    scenario_dps: number;
    flammability: {
      per_hit_flammability_pct: number;
      rolling_window_s: number;
      hits_in_window: number;
      steady_state_flammability_pct: number;
      expected_hits_to_ignite: number | null;
      time_to_ignite_s: number | null;
      fight_window_ignite_uptime: number;
      nonhit_ignite_time_s: number | null;
    };
    light_stun: {
      raw_chance_pct: number;
      effective_chance_pct: number;
      melee_bonus_applied: boolean;
      physical_bonus_applied: boolean;
      duration_ms: number;
    };
    freeze_cycle?: RealismPoiseCycle;
    electrocute_cycle?: RealismPoiseCycle;
    pin_cycle?: RealismPoiseCycle;
    heavy_stun_cycle?: RealismPoiseCycle;
    [key: string]: unknown;
  };
  red_flags: RedFlag[];
}

/** One APL rule (structured form); exactly one of `cast` / `swap` / `wait`. */
export interface AplRule {
  cast?: string;
  swap?: 1 | 2;
  wait?: number;
  if?: string;
  gain?: Record<string, number>;
  spend?: Record<string, number>;
}

/** `combo` params (CAP-08 §6.10). `apl`: DSL text or structured rules. */
export interface ComboParams extends ReadTarget {
  apl?: string | AplRule[];
  window?: number;
  burst_window?: number;
  prebuff?: boolean;
  ammo_switch?: boolean;
  edits?: Edit[];
  timeline?: boolean;
  scenario?: RealismScenario;
  duration_s?: number;
  [key: string]: unknown;
}

export interface ComboGraphEdge {
  from: string;
  to: string;
  kind: string;
  dps: number;
}

export interface ComboEdge {
  producer: string;
  consumer: string;
  resource: string;
  effect?: string;
  uptime_pct?: number | null;
}

export interface ComboSkillAttribution {
  skill: string;
  role?: 'producer' | 'consumer' | 'buff' | 'trigger' | (string & {});
  direct_dps: number | null;
  enabled_dps: number | null;
  total_contribution_dps?: number | null;
  action_share_pct: number | null;
  casts_per_sec?: number | null;
}

/** `combo` result: SustainedRotationDPS (`sustained_dps`), BurstWindowDPS (`burst_dps`), skills, states, graph, APL, timeline. */
export interface ComboResult extends ResultBase, BuildIdentity {
  window?: number;
  burst_window?: number;
  sustained_dps: number | null;
  burst_dps?: number | null;
  burst_start?: number;
  static_full_dps?: number;
  continuous_dps?: number;
  skills?: Array<Record<string, unknown>>;
  states?: Array<Record<string, unknown>>;
  graph?: { nodes: Array<Record<string, unknown>>; edges: ComboGraphEdge[] };
  apl_source?: 'auto' | 'custom' | (string & {});
  apl?: AplRule[] | string;
  apl_text?: string;
  timeline?: Array<{ t: number; action: string; skill?: string; duration: number }>;
  memo?: Record<string, unknown>;
  whatif?: { edits: Edit[]; after: Record<string, unknown>; delta_sustained: number; delta_burst: number; delta_static: number };
  mode?: 'auto' | 'apl' | (string & {});
  duration_s?: number | null;
  edges?: ComboEdge[];
  attribution?: ComboSkillAttribution[];
}

/** `optimize` params (CAP-09 §14). */
export interface OptimizeParams extends ReadTarget {
  kind: 'links' | 'respec' | 'five_link' | (string & {});
  stat?: string;
  group?: number;
  points?: number;
  beam?: number;
  top?: number;
  gate?: boolean;
  budget?: number;
  limit?: number;
  [key: string]: unknown;
}

export interface OptimizeRow {
  rank?: number;
  id?: string;
  label: string;
  summary?: string;
  value: number | null;
  pct?: number | null;
  points_changed?: number | null;
  edits: Edit[];
  red_flags?: RedFlag[];
}

/** `optimize` result (CAP-09 §14). */
export interface OptimizeResult extends ResultBase, BuildIdentity {
  kind: string;
  stat?: string;
  before?: number;
  after?: number;
  delta?: number;
  improved?: boolean;
  edits?: Edit[];
  red_flags?: RedFlag[];
  evaluated?: number;
  links?: Record<string, unknown>;
  respec?: Record<string, unknown>;
  budget?: number | null;
  candidates?: number;
  evals?: number;
  rows?: OptimizeRow[];
}
export interface SearchResult extends ResultBase { query: string; in?: string; results: SearchHit[]; poe1_traps?: TrapWarning[]; warning?: string }

/** `subscribe` target. */
export type SubscribeTarget = string | { build?: string; session?: string; events?: string[] } | string[];

/** `subscribe` result; `unsubscribe()` removes the local `onEvent` listener. */
export interface SubscribeResult extends ResultBase { subscribed?: boolean; build_id?: string; session?: string; events?: string[]; readonly unsubscribe: () => void }

/** `cancelled` error data: `reason` (`aborted` | `timeout` | `coalesced`) and the rows completed so far. */
export interface CancelledData { reason?: 'aborted' | 'timeout' | 'coalesced' | (string & {}); partial?: unknown[] }

export declare const UPGRADE_KINDS: readonly ['anoint', 'support', 'item', 'rune', 'config'];

export declare class Pob2Client {
  constructor(opts?: ClientOptions);
  readonly baseUrl: string;
  readonly transport: 'http' | 'ws' | 'wasm';
  token: string | null;
  caps: Capabilities | null;
  readonly connected: boolean;

  on<E extends keyof ClientEvents>(event: E, fn: (payload: ClientEvents[E]) => void): () => void;
  connect(): Promise<Capabilities>;
  close(): void;
  hasFeature(feature: Feature): boolean;
  supports(method: string): boolean;
  latestSnapshot(buildId: string): string | undefined;
  latestRevision(session: string): number | undefined;
  /** Cached `tree_layout` by `layout_hash` (memory, then `layoutStore`). */
  cachedLayout(layoutHash: string): TreeLayout | undefined;

  call<T = unknown>(method: string, params?: P, opts?: CallOptions): Promise<T>;
  batch(calls: BatchCall[], opts?: { signal?: AbortSignal; timeoutMs?: number }): Promise<BatchOutcome[]>;
  getJson<T = unknown>(path: string, opts?: { signal?: AbortSignal }): Promise<T | null>;
  getText(path: string, opts?: { signal?: AbortSignal }): Promise<string | null>;

  // Phase 0
  capabilities(opts?: CallOptions): Promise<Capabilities>;
  hello(opts?: CallOptions): Promise<Capabilities>;
  ping(opts?: CallOptions): Promise<PingResult>;
  load(input: LoadInput, opts?: CallOptions): Promise<LoadResult>;
  info(build?: string, opts?: CallOptions): Promise<BuildInfo>;
  inspect(build?: string, opts?: CallOptions): Promise<InspectResult>;
  groups(build?: string | { build?: string; session?: string; revision?: number }, opts?: CallOptions): Promise<GroupsResult>;
  builds(opts?: CallOptions): Promise<BuildsResult>;
  drop(build: string, opts?: CallOptions): Promise<ResultBase>;
  selftest(opts?: CallOptions): Promise<SelftestResult>;

  // Later phases: reject with `unsupported` unless advertised in capabilities.methods / features.
  summary(build?: string | null, params?: SummaryParams, opts?: CallOptions): Promise<Summary>;
  summary(params: SummaryParams & { build?: string }, opts?: CallOptions): Promise<Summary>;
  /** Summary with per-query overrides (`preset`, `config`, `overrides`, …); never mutates the build. */
  evaluate(params?: EvaluateParams, build?: string | null, opts?: CallOptions): Promise<Summary>;
  evaluate(params: EvaluateParams, opts?: CallOptions): Promise<Summary>;
  /** Main socket group by 1-based index or gem/label substring; publishes a new Snapshot. */
  setMain(group: number | string, build?: string | null, opts?: CallOptions): Promise<SetMainResult>;
  setMain(params: { group: number | string; build?: string }, opts?: CallOptions): Promise<SetMainResult>;
  /** Full DPS groups (1-based indices, `"all"` or `"none"`); publishes a new Snapshot. */
  setFullDps(groups: FullDpsGroups, build?: string | null, opts?: CallOptions): Promise<SetFullDpsResult>;
  setFullDps(params: { groups: FullDpsGroups; build?: string }, opts?: CallOptions): Promise<SetFullDpsResult>;
  /** Older spelling of `setFullDps` (params object). */
  setFulldps(params: { groups: FullDpsGroups; build?: string } | FullDpsGroups, opts?: CallOptions): Promise<SetFullDpsResult>;
  setConfig(params: P, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  /** DeltaResult (+ scorecard, red flags) of an Edit overlay; `opts` mixes wire params (`build`, `session`, `revision`, `stats`) and call options. */
  whatif(edits: Edit[], opts?: ParamOptions<Omit<WhatifParams, 'edits'>>): Promise<DeltaResult>;
  whatif(params: WhatifParams, opts?: CallOptions): Promise<DeltaResult>;
  /** Feature `nodepower`: SweepResult; `onProgress` streams partial rows (WebSocket). */
  nodepower(spec?: NodePowerParams, opts?: CallOptions): Promise<NodePowerResult>;
  allocate(ids: number | string | Array<number | string>, params?: string | (P & { build?: string }), opts?: CallOptions): Promise<BuildInfo>;
  allocate(params: P & { ids: Array<number | string>; build?: string }, opts?: CallOptions): Promise<BuildInfo>;
  deallocate(ids: number | string | Array<number | string>, params?: string | (P & { build?: string }), opts?: CallOptions): Promise<BuildInfo>;
  deallocate(params: P & { ids: Array<number | string>; build?: string }, opts?: CallOptions): Promise<BuildInfo>;
  /** CAP-11 §8 search; hits carry `match_spans`. */
  search(query: string, opts?: ParamOptions<Omit<SearchParams, 'query'>>): Promise<SearchResult>;
  search(params: SearchParams & { query: string }, opts?: CallOptions): Promise<SearchResult>;
  /** Offline PoE2 mechanics encyclopedia (Phase 9): a string searches; params pick query / topic / check_trap. */
  encyclopedia(query: string | EncyclopediaParams, opts?: CallOptions): Promise<EncyclopediaResult>;
  /** `encyclopedia` `check_trap`: `ok` false plus `traps` when `text` relies on PoE1 rules or a known false claim. */
  checkTrap(text: string, opts?: CallOptions): Promise<EncyclopediaResult>;
  /** Phase 10 PoE2 Realism (CAP-08 §6.11): 4-Profile Survival Matrix, TimeToOOM / Remnants, HitGeometry, Red Flags. */
  realism(build?: string | null, params?: RealismParams, opts?: CallOptions): Promise<RealismResult>;
  realism(params: RealismParams, opts?: CallOptions): Promise<RealismResult>;
  /** Feature `combo` (CAP-08 §6.10): Auto-Combo producer→consumer graph, custom APL rotation, and per-skill attribution. */
  combo(build?: string | null, params?: ComboParams, opts?: CallOptions): Promise<ComboResult>;
  combo(params: ComboParams, opts?: CallOptions): Promise<ComboResult>;
  /** Feature `optimize` (CAP-09 §14): support-gem links (`links`) or K-point passive respec (`respec`) optimizer. */
  optimize(params: OptimizeParams, opts?: CallOptions): Promise<OptimizeResult>;
  export(params?: P, opts?: CallOptions): Promise<ExportResult>;
  /** XML or share code of the committed build or of a session revision (feature `export`). */
  exportBuild(params?: ExportParams, opts?: CallOptions): Promise<ExportResult>;
  /** Advertised export formats (`capabilities.export_formats`, else xml + code with feature `export`). */
  exportFormats(): string[];
  /** Advertised `load` members (`capabilities.load_formats`, else xml / code / json). */
  loadFormats(): string[];
  /** Export → summary → load (temporary build) → summary → drop → leaf-by-leaf comparison (CAP-13 M4). */
  roundTrip(params: RoundTripParams, opts?: CallOptions): Promise<RoundTripResult>;
  /** `GET /fixtures` (corpus mounted with `--corpus`), or null. */
  fixtures(opts?: { signal?: AbortSignal }): Promise<{ entries: FixtureEntry[] } | null>;
  /** `GET /fixtures/<id>` raw text, or null. */
  fixtureText(id: string, opts?: { signal?: AbortSignal }): Promise<string | null>;
  breakdown(stat: string, params?: string | BreakdownParams, opts?: CallOptions): Promise<BreakdownResult>;
  breakdown(params: BreakdownParams & { stat: string }, opts?: CallOptions): Promise<BreakdownResult>;
  breakdownTree(stat: string, params?: string | BreakdownParams, opts?: CallOptions): Promise<BreakdownTreeResult>;
  breakdownTree(params: BreakdownParams & { stat: string }, opts?: CallOptions): Promise<BreakdownTreeResult>;
  configSchema(params?: P, opts?: CallOptions): Promise<ConfigSchemaResult>;
  configGet(build?: string | null | (P & { build?: string }), opts?: CallOptions): Promise<ConfigGetResult>;
  /** Feature `upgrade`: rank candidate overlays (item / rune / anoint / support / config); `onProgress` streams. */
  upgrade(candidates: Array<UpgradeCandidate | string> | null | undefined, spec?: Omit<UpgradeParams, 'candidates'>, opts?: CallOptions): Promise<UpgradeResult>;
  upgrade(params: UpgradeParams, opts?: CallOptions): Promise<UpgradeResult>;
  cancel(id: number, opts?: CallOptions): Promise<ResultBase>;
  schema(type?: string, opts?: CallOptions): Promise<ResultBase>;
  /** Cached by `(pack_hash, tree_version)` → `layout_hash`; `refresh: true` bypasses the cache. */
  treeLayout(treeVersion: string, opts?: CallOptions & { refresh?: boolean }): Promise<TreeLayout>;
  treeState(build?: string | null, params?: TreeStateParams, opts?: CallOptions): Promise<TreeState>;
  treeState(params: TreeStateParams & { build?: string }, opts?: CallOptions): Promise<TreeState>;
  nodeDetail(node: number | string, params?: NodeDetailParams, opts?: CallOptions): Promise<NodeDetail>;
  /**
   * Feature `hover_delta`: node path / orphan preview (node id) or swap preview (Edit list). `coalesce: "hover"` cancels the
   * older in-flight call with the same key (`cancelled`, `data.reason = "coalesced"`); older-revision answers reject `stale`.
   */
  hoverDelta(target: number | string | Edit[], opts?: ParamOptions<Omit<HoverDeltaParams, 'node' | 'edits'>>): Promise<HoverDeltaResult>;
  hoverDelta(params: HoverDeltaParams, opts?: CallOptions): Promise<HoverDeltaResult>;
  /** Feature `heatmap`: SweepResult + scale; `onProgress` streams partial rows; `signal` cancels (`data.partial`). */
  heatmap(spec?: HeatmapParams, opts?: CallOptions): Promise<HeatmapResult>;
  sessionOpen(build?: string | null | { build?: string }, opts?: CallOptions): Promise<SessionOpenResult>;
  /** `baseRevision` null/undefined ⇒ `latestRevision(session)`; a stale base is answered with `conflict`. */
  sessionApply(session: string, baseRevision: number | null | undefined, edits: Edit[], opts?: CallOptions): Promise<SessionApplyResult>;
  sessionApply(params: { session: string; base_revision: number; edits: Edit[]; [key: string]: unknown }, opts?: CallOptions): Promise<SessionApplyResult>;
  sessionUndo(session: string, opts?: CallOptions): Promise<SessionRevisionResult>;
  sessionRedo(session: string, opts?: CallOptions): Promise<SessionRevisionResult>;
  sessionDiff(session: string, from: number, to: number, opts?: CallOptions): Promise<SessionDiffResult>;
  sessionDiff(params: { session: string; from: number; to: number }, opts?: CallOptions): Promise<SessionDiffResult>;
  sessionCommit(session: string, opts?: CallOptions): Promise<SessionCommitResult>;
  /** Feature `subscribe` (WebSocket only): `snapshot_changed` for a build / session; `onEvent` gets each matching notification. */
  subscribe(target?: SubscribeTarget | null, onEvent?: (n: SnapshotChanged) => void, opts?: CallOptions): Promise<SubscribeResult>;
  subscribe(params: SubscribeTarget, opts?: CallOptions): Promise<SubscribeResult>;
  shutdown(opts?: CallOptions): Promise<ResultBase>;
}

// ---- CAP-12 §12 ParityReport (pob2-parity/1) ----

export type ToleranceClass = 'exact' | 'float' | 'iterative';
export type MetricVerdict = 'pass' | 'fail' | 'divergence' | (string & {});

export interface ParityMetric {
  path: string;
  class?: ToleranceClass;
  kind?: string;
  rust?: unknown;
  oracle?: unknown;
  abs_err?: number | null;
  rel_err?: number | null;
  verdict: MetricVerdict;
  divergence_id?: string;
  explain?: { build: string; stat: string; actor?: string };
}

export interface ParityEntry {
  corpus_id?: string;
  file_hash?: string;
  variant?: string;
  query?: unknown;
  input?: { corpus_id?: string; file_hash?: string; variant?: string; query?: unknown };
  metrics: ParityMetric[];
  rust_diagnostics?: Diagnostic[];
  oracle_diagnostics?: Diagnostic[];
}

export interface ParityPlatformRun {
  target: string;
  runner_kind?: 'native' | 'emulated' | (string & {});
  verdict?: string;
  hashes?: Record<string, string> | Array<{ entry?: string; variant?: string; query?: unknown; hash: string }>;
  first_mismatch?: { path: string; values?: Record<string, unknown> } | null;
}

export interface ParityReport {
  header: {
    schema: 'pob2-parity/1';
    harness_version?: string;
    git_sha?: string;
    pack_hash?: string;
    pack_fork_commit?: string;
    oracle_commit?: string;
    precision?: number;
    mode?: 'snapshot' | 'live';
    phase?: string | number;
    lanes?: string[];
  };
  verdict: 'green' | 'red' | {
    status: 'green' | 'red';
    counts?: { pass?: number; fail?: number; divergence?: number; oracle_error?: number };
    failing_codes?: string[];
  };
  entries: ParityEntry[];
  platforms?: ParityPlatformRun[];
  worst?: Record<string, { rel_err?: number; path?: string; entry?: string }>;
  divergences?: { used?: Array<{ id: string; kind?: string; scope?: string }>; stale?: string[] };
  coverage?: Record<string, unknown>;
  bench?: unknown[];
  timing?: unknown;
}

export declare function reportVerdict(v: unknown): string | null;
export declare function validateParityReport(r: unknown): { ok: true } | { ok: false; errors: Array<{ path: string; message: string }> };
