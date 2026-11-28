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
  | 'nodepower' | 'upgrade' | 'subscribe' | 'export' | (string & {});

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
}

export interface PingResult extends ResultBase { pong: boolean; version: string; boot_ms: number; workers: number }

export type LoadInput =
  | { xml: string; code?: never; json?: never; name?: string }
  | { code: string; xml?: never; json?: never; name?: string }
  | { json: string; xml?: never; code?: never; name?: string };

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
export interface SnapshotChanged { build_id: string; snapshot_id: string; cause?: string }

export interface ClientOptions {
  /** Server origin, e.g. `http://127.0.0.1:41234`. Default: `location.origin` in a browser. */
  url?: string;
  /** Per-launch token: sent as `Authorization: Bearer` (HTTP) or `?token=` (WebSocket). */
  token?: string | null;
  transport?: 'http' | 'ws';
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
  BlockChance?: number | null; SpellBlockChance?: number | null; EffectiveMovementSpeedMod?: number | null;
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
export interface ExportParams { format?: 'xml' | 'code'; build?: string; session?: string; revision?: number }

/** `export` result: `xml` (v0) or `code` (share code) for the requested format. */
export interface ExportResult extends ResultBase, BuildIdentity { format?: 'xml' | 'code'; xml?: string; code?: string }

/** One CAP-09 Edit as sent to `session_apply` / `hover_delta` (see `makeEdit`). */
export type Edit =
  | { kind: 'add_nodes'; ids: number[]; mode?: AllocMode }
  | { kind: 'remove_nodes'; ids: number[] }
  | { kind: 'set_attribute_choice'; node: number; choice: 'Str' | 'Dex' | 'Int' }
  | { kind: 'set_main'; group: number | string }
  | { kind: 'set_fulldps'; groups: FullDpsGroups }
  | { kind: 'set_config'; config: Record<string, unknown> }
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

export declare class Pob2Client {
  constructor(opts?: ClientOptions);
  readonly baseUrl: string;
  readonly transport: 'http' | 'ws';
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
  whatif(params: P, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  nodepower(params?: P, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  allocate(ids: number | string | Array<number | string>, params?: string | (P & { build?: string }), opts?: CallOptions): Promise<BuildInfo>;
  allocate(params: P & { ids: Array<number | string>; build?: string }, opts?: CallOptions): Promise<BuildInfo>;
  deallocate(ids: number | string | Array<number | string>, params?: string | (P & { build?: string }), opts?: CallOptions): Promise<BuildInfo>;
  deallocate(params: P & { ids: Array<number | string>; build?: string }, opts?: CallOptions): Promise<BuildInfo>;
  search(params: P, opts?: CallOptions): Promise<ResultBase>;
  export(params?: P, opts?: CallOptions): Promise<ExportResult>;
  /** XML or share code of the committed build or of a session revision (feature `export`). */
  exportBuild(params?: ExportParams, opts?: CallOptions): Promise<ExportResult>;
  breakdown(stat: string, params?: string | BreakdownParams, opts?: CallOptions): Promise<BreakdownResult>;
  breakdown(params: BreakdownParams & { stat: string }, opts?: CallOptions): Promise<BreakdownResult>;
  breakdownTree(stat: string, params?: string | BreakdownParams, opts?: CallOptions): Promise<BreakdownTreeResult>;
  breakdownTree(params: BreakdownParams & { stat: string }, opts?: CallOptions): Promise<BreakdownTreeResult>;
  configSchema(params?: P, opts?: CallOptions): Promise<ConfigSchemaResult>;
  configGet(build?: string | null | (P & { build?: string }), opts?: CallOptions): Promise<ConfigGetResult>;
  upgrade(params: P, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  cancel(id: number, opts?: CallOptions): Promise<ResultBase>;
  schema(type?: string, opts?: CallOptions): Promise<ResultBase>;
  /** Cached by `(pack_hash, tree_version)` → `layout_hash`; `refresh: true` bypasses the cache. */
  treeLayout(treeVersion: string, opts?: CallOptions & { refresh?: boolean }): Promise<TreeLayout>;
  treeState(build?: string | null, params?: TreeStateParams, opts?: CallOptions): Promise<TreeState>;
  treeState(params: TreeStateParams & { build?: string }, opts?: CallOptions): Promise<TreeState>;
  nodeDetail(node: number | string, params?: NodeDetailParams, opts?: CallOptions): Promise<NodeDetail>;
  hoverDelta(params: P & { coalesce?: string }, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  heatmap(params: P, opts?: CallOptions): Promise<ResultBase & BuildIdentity>;
  sessionOpen(build?: string | null | { build?: string }, opts?: CallOptions): Promise<SessionOpenResult>;
  /** `baseRevision` null/undefined ⇒ `latestRevision(session)`; a stale base is answered with `conflict`. */
  sessionApply(session: string, baseRevision: number | null | undefined, edits: Edit[], opts?: CallOptions): Promise<SessionApplyResult>;
  sessionApply(params: { session: string; base_revision: number; edits: Edit[]; [key: string]: unknown }, opts?: CallOptions): Promise<SessionApplyResult>;
  sessionUndo(session: string, opts?: CallOptions): Promise<SessionRevisionResult>;
  sessionRedo(session: string, opts?: CallOptions): Promise<SessionRevisionResult>;
  sessionDiff(session: string, from: number, to: number, opts?: CallOptions): Promise<SessionDiffResult>;
  sessionDiff(params: { session: string; from: number; to: number }, opts?: CallOptions): Promise<SessionDiffResult>;
  sessionCommit(session: string, opts?: CallOptions): Promise<SessionCommitResult>;
  subscribe(params: P, opts?: CallOptions): Promise<ResultBase>;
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
