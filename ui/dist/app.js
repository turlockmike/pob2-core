// pob2 Reference & Testing UI — CAP-13 M0 shell + M1 views. Built only on @pob2/sdk (./sdk.js); zero game
// math: every number shown is an SDK response field, formatted for display only (CAP-13 §6.2).
// Views (CAP-13 §5/§6.7): M0 import & fixtures, info & inspect, diagnostics, parity diff, about & self-test;
// M1 passive tree canvas, pools/defences summary, items & runes inspector; M2 part 1 offence & ailment cards,
// per-query combat preset bar (evaluate), skills & socket groups with main-group selector (set_main), config
// inspector (config_schema / config_get); M2 completion: Full DPS rows and group toggles (set_fulldps as a session
// edit), EHP & max-hit card, provenance breakdown drill-down (breakdown_tree), edit-session history with canvas click
// allocate/deallocate, undo/redo/diff/commit, and XML / share-code export; M3 live what-if, Node Power heatmap and
// swap tester; M4 corpus browser (archetype / phase-gate filters, one-click load), export round-trip check (export →
// load → compare summaries via the SDK; GGG JSON / .build when advertised), PoE2 Ctrl+C / Ctrl+Alt+C clipboard item
// paste with slot detection in the swap tester, and transport / WASM readiness in the connection bar;
// unavailable(…) cards for everything the server does not advertise.

import {
  KNOWN_FEATURES, Pob2Client, SDK_PROTOCOL, SDK_SCHEMA, SDK_VERSION, exportPayload, makeEdit, reportVerdict, validateParityReport,
} from './sdk.js';

// ---------------------------------------------------------------------------
// Pure helpers (exported for node --test; no DOM access)
// ---------------------------------------------------------------------------

/** Split a URL fragment into the launch token and the remaining params. */
// @spec CAP-13#6.6
export function parseFragment(hash) {
  const params = new URLSearchParams(String(hash ?? '').replace(/^#/, ''));
  const token = params.get('token');
  params.delete('token');
  return { token, params, rest: params.toString() };
}

/** Round a plain decimal string half-even to `prec` fractional digits (presentation only). */
// @spec CAP-13#6.2
export function roundHalfEven(str, prec) {
  let s = String(str);
  const neg = s.startsWith('-');
  if (neg) s = s.slice(1);
  const [ip, fp = ''] = s.split('.');
  let out;
  if (fp.length <= prec) {
    out = prec ? `${ip}.${fp.padEnd(prec, '0')}` : ip;
  } else {
    const keep = fp.slice(0, prec);
    const first = fp[prec];
    const tail = fp.slice(prec + 1);
    const last = prec ? keep[keep.length - 1] : ip[ip.length - 1];
    const up = first > '5' || (first === '5' && (/[1-9]/.test(tail) || Number(last) % 2 === 1));
    let digits = ip + keep;
    if (up) {
      const arr = digits.split('');
      let i = arr.length - 1;
      while (i >= 0) {
        if (arr[i] === '9') { arr[i] = '0'; i--; } else { arr[i] = String(Number(arr[i]) + 1); break; }
      }
      if (i < 0) arr.unshift('1');
      digits = arr.join('');
    }
    const cut = digits.length - prec;
    out = prec ? `${digits.slice(0, cut)}.${digits.slice(cut)}` : digits;
  }
  return neg && /[1-9]/.test(out) ? `-${out}` : out;
}

/**
 * CAP-13 §6.2 display rule: integers as given; floats rounded half-even to `prec`;
 * null / non-finite → "—". Never changes the underlying value.
 */
// @spec CAP-13#6.2
export function fmtNum(v, prec = 2) {
  if (v === null || v === undefined) return '—';
  if (typeof v !== 'number') return String(v);
  if (!Number.isFinite(v)) return '—';
  if (Number.isInteger(v)) return String(v);
  const s = String(v);
  if (/e-/i.test(s)) return prec > 6 ? v.toFixed(prec) : `0.${'0'.repeat(prec)}`.replace(/\.$/, '');
  return roundHalfEven(s, prec);
}

/** Full-precision rendering for tooltips/copy (17 significant digits). */
// @spec CAP-13#6.2
export function fullNum(v) {
  return typeof v === 'number' && Number.isFinite(v) && !Number.isInteger(v) ? v.toPrecision(17) : String(v);
}

/** Exact shortest round-trip rendering (parity viewer: precision is the point). */
// @spec CAP-13#6.2
export function exactNum(v) {
  if (v === null || v === undefined) return '—';
  return typeof v === 'number' ? String(v) : JSON.stringify(v);
}

/** CAP-02 sniffing, mirrored for the paste box: `<` ⇒ xml, JSON object/array ⇒ json, else share code. */
// @spec CAP-13#5
export function sniffFormat(text) {
  const t = String(text ?? '').replace(/^﻿/, '').trimStart();
  if (t.startsWith('<')) return 'xml';
  if (t.startsWith('{') || t.startsWith('[')) return 'json';
  return 'code';
}

export const SEVERITIES = ['error', 'warning', 'info'];

/** Filter diagnostics by `{severities: Set, code, cap, text}`; never aggregates. */
// @spec CAP-13#6.5
export function filterDiagnostics(list, f = {}) {
  const code = (f.code ?? '').toLowerCase();
  const text = (f.text ?? '').toLowerCase();
  return list.filter((d) => (!f.severities || f.severities.has(d.severity))
    && (!code || String(d.code).toLowerCase().includes(code))
    && (!f.cap || d.cap === f.cap)
    && (!text || `${d.subject} ${d.message} ${d.location ?? ''}`.toLowerCase().includes(text)));
}

/** Subjects that carry at least one error-severity diagnostic (CAP-13 §6.5 "untrustworthy"). */
// @spec CAP-13#6.5
export function untrustworthySubjects(list) {
  return new Set(list.filter((d) => d.severity === 'error').map((d) => String(d.subject)));
}

/** True when a table row refers to one of `subjects` (`item:Weapon 1` matches slot `Weapon 1`). */
// @spec CAP-13#6.5
export function rowIsUntrustworthy(row, subjects) {
  if (!subjects.size || !row || typeof row !== 'object') return false;
  const bare = new Set([...subjects].map((s) => (s.includes(':') ? s.slice(s.indexOf(':') + 1) : s)));
  for (const k of ['id', 'slot', 'name', 'var', 'node', 'subject']) {
    const v = row[k];
    if (v === undefined || v === null) continue;
    if (subjects.has(String(v)) || bare.has(String(v))) return true;
  }
  return false;
}

/** Group diagnostics by code → [[code, [diag…]]] in first-seen order. */
// @spec CAP-13#6.5
export function groupByCode(list) {
  const m = new Map();
  for (const d of list) { if (!m.has(d.code)) m.set(d.code, []); m.get(d.code).push(d); }
  return [...m.entries()];
}

// @spec CAP-13#5, CAP-12#12
export function entryRef(e, i) {
  const input = e.input ?? e;
  const query = input.query ?? e.query;
  return {
    entry: String(input.corpus_id ?? input.id ?? e.corpus_id ?? `entry ${i}`),
    variant: String(input.variant ?? e.variant ?? ''),
    query: typeof query === 'string' ? query : query === undefined ? '' : JSON.stringify(query),
  };
}

/** One row per (entry, variant, query, metric) of a validated ParityReport. */
// @spec CAP-13#5, CAP-12#12
export function flattenParity(report) {
  const rows = [];
  (report.entries ?? []).forEach((e, i) => {
    const ref = entryRef(e, i);
    for (const m of e.metrics ?? []) {
      rows.push({
        ...ref, path: m.path, class: m.class ?? '', kind: m.kind ?? m.comparison ?? '', rust: m.rust, oracle: m.oracle,
        abs_err: m.abs_err, rel_err: m.rel_err, verdict: m.verdict, divergence_id: m.divergence_id ?? '', explain: m.explain,
      });
    }
  });
  return rows;
}

/** Filter parity rows by `{verdict, class, entry, path}` (exact match except path substring). */
// @spec CAP-13#5
export function filterParityRows(rows, f = {}) {
  const path = (f.path ?? '').toLowerCase();
  return rows.filter((r) => (!f.verdict || r.verdict === f.verdict)
    && (!f.class || r.class === f.class)
    && (!f.entry || r.entry === f.entry)
    && (!path || String(r.path).toLowerCase().includes(path)));
}

/** Count-like coverage value: a number as given, an array's length, or an object's `count`. */
// @spec CAP-13#5, CAP-12#12
export function coverageCount(v) {
  if (typeof v === 'number') return v;
  if (Array.isArray(v)) return v.length;
  if (v && typeof v === 'object' && typeof v.count === 'number') return v.count;
  return null;
}

/**
 * Panels and what enables them (CAP-13 §6.7): `feature` must be in capabilities.features and every
 * `methods` entry in capabilities.methods. `feature: null` and no methods = always on (M0).
 */
/** Edit-session methods the History panel and canvas click editing need (CAP-11 §5.3). */
export const SESSION_METHODS = ['session_open', 'session_apply', 'session_undo', 'session_redo', 'session_diff', 'session_commit'];

export const PANELS = [
  { id: 'import', title: 'Build import & fixtures', feature: null, needsServer: true },
  { id: 'corpus', title: 'Corpus browser', feature: null, milestone: 'M4', needsServer: true,
    blurb: 'Corpus entries across archetypes with gating phase, expected facts and phase-gate status from the loaded ParityReport; one-click load into a tab.' },
  { id: 'info', title: 'Info & inspect', feature: null, needsServer: true },
  { id: 'tree', title: 'Passive tree canvas', feature: 'tree_layout', methods: ['tree_layout', 'tree_state', 'node_detail'], milestone: 'M1', needsServer: true,
    blurb: 'Nodes and edges at layout coordinates, allocation, Weapon Set I/II highlighting, node tooltips with parse status.' },
  { id: 'summary', title: 'DPS & defence summary', feature: null, methods: ['summary'], milestone: 'M1', needsServer: true,
    blurb: 'Offence (Combined/Total/DoT DPS, hit, speed, crit, ailments), attributes, pools, defences and resistances as the engine reports them; per-query presets via evaluate.' },
  { id: 'items', title: 'Items & runes', feature: null, methods: ['inspect'], milestone: 'M1', needsServer: true,
    blurb: 'Equipped items with local vs global lines, computed local values, runes, flasks and charms, per-line parse status.' },
  { id: 'skills', title: 'Skills & socket groups', feature: null, methods: ['groups'], milestone: 'M2', needsServer: true,
    blurb: 'Socket groups with enabled/main/Full DPS badges, weapon set, gems with level/quality/support, unsupported hooks; main-group selector via set_main.' },
  { id: 'config', title: 'Config inspector', feature: null, methods: ['config_schema', 'config_get'], milestone: 'M2', needsServer: true,
    blurb: 'Current config values with input/default status and gate status, next to the ConfigSchema option definitions.' },
  { id: 'diagnostics', title: 'Diagnostics', feature: null },
  { id: 'parity', title: 'Parity diff', feature: null },
  { id: 'about', title: 'About & self-test', feature: null },
  { id: 'heatmap', title: 'Node Power heatmap', feature: 'heatmap', milestone: 'M3', needsServer: true,
    anyOf: [{ feature: 'heatmap', methods: ['heatmap'] }, { feature: 'nodepower', methods: ['nodepower'] }],
    blurb: 'Per-node raw values coloured from the SDK scale on the tree canvas, stat / depth / per-point / allocated controls, streaming progress with cancel, and a ranked Power Report with path steps.' },
  { id: 'upgrade', title: 'Swap tester & upgrades', feature: 'upgrade', milestone: 'M3', needsServer: true,
    anyOf: [{ feature: 'upgrade', methods: ['upgrade'] }, { feature: 'hover_delta', methods: ['hover_delta'] }],
    blurb: 'Preview a rare / unique item, rune, anoint or support swap (hover_delta) or rank candidates (upgrade) with the 5-Dimension Scorecard and Red Flags; apply one to the edit session.' },
  { id: 'breakdown', title: 'Provenance breakdown', feature: 'breakdown', methods: ['breakdown_tree'], milestone: 'M2', needsServer: true,
    blurb: 'Expandable breakdown_tree with formula inputs, BASE/INC/MORE/override buckets and sources linked to the tree, items and gems.' },
  { id: 'history', title: 'Edit history', feature: 'edit_session', methods: SESSION_METHODS, milestone: 'M2', needsServer: true,
    blurb: 'Revision list, undo/redo (Ctrl+Z / Ctrl+Y), diff and commit through CAP-11 edit sessions; canvas clicks allocate/deallocate as session edits.' },
  { id: 'export', title: 'Export & round-trip', feature: 'export', methods: ['export'], milestone: 'M2', needsServer: true,
    blurb: 'PoB2 XML, share code or (when advertised) GGG JSON / .build of the committed build or any edit-session revision, with copy, download and an M4 round-trip check (re-import via load, compare summaries).' },
  { id: 'realism', title: 'PoE2 Realism', feature: null, methods: ['realism'], milestone: 'P10', needsServer: true,
    blurb: '4-Profile Survival Matrix (Red-Flash Slam, Pack Swarm, Sustained DoT, Pinnacle Boss Cycle), TimeToOOM / SustainableDPS / 0.5.5 Remnants, HitGeometry / Flammability / Light Stun, and Realism Red Flags.' },
  { id: 'encyclopedia', title: 'PoE2 Encyclopedia', feature: null, methods: ['encyclopedia'], milestone: 'P10', needsServer: true,
    blurb: 'Offline PoE2 0.5.5 mechanics search, status / category filters (live, redesigned, 1.0, poe1-only), and PoE1 Trap Checker with [PoE2 0.5.5] citations and engine stat links.' },
  { id: 'authoring', title: 'Build authoring', feature: 'edit_session', methods: SESSION_METHODS, milestone: 'P10', needsServer: true,
    blurb: 'Interactive CAP-11 edit-session authoring: add / replace items (clipboard auto-detect), manage gems & supports, add custom modifiers, set config options, undo / redo / commit, and export .build / share code.' },
  { id: 'combo', title: 'Combo / APL & Optimizer', feature: null, milestone: 'P10', needsServer: true,
    anyOf: [{ methods: ['combo'] }, { methods: ['optimize'] }],
    blurb: 'Auto-Combo Producer → Consumer graph, custom APL evaluator with per-skill Direct vs Enabled DPS attribution, and 5-Link / K-Point Respec Optimizers (gracefully capability-gated).' },
];

/**
 * Panel state from capabilities: `ready`, `unavailable` with the missing `feature`, or `unavailable`
 * with the missing `method` (checked only when the server lists methods, as the SDK does). A panel with
 * `anyOf` gates is ready when any gate is; otherwise it reports the first gate's missing feature / method.
 */
// @spec CAP-13#6.7, CAP-13#7
export function panelState(panel, caps) {
  if (Array.isArray(panel.anyOf) && panel.anyOf.length) {
    const states = panel.anyOf.map((g) => panelState({ id: panel.id, feature: g.feature ?? null, methods: g.methods }, caps));
    return states.find((st) => st.state === 'ready') ?? states[0];
  }
  if (panel.feature && !(caps && Array.isArray(caps.features) && caps.features.includes(panel.feature))) {
    return { state: 'unavailable', feature: panel.feature };
  }
  for (const m of panel.methods ?? []) {
    if (!caps || (Array.isArray(caps.methods) && !caps.methods.includes(m))) return { state: 'unavailable', method: m };
  }
  return { state: 'ready' };
}

/** `unavailable(<feature or method>)` label for a panel state. */
// @spec CAP-13#6.7
export function unavailableLabel(st) {
  return st.state === 'unavailable' ? `unavailable(${st.feature ?? st.method})` : st.state;
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M1 · passive tree: geometry and styling (presentation only — no game math)
// ---------------------------------------------------------------------------

export const WEAPON_FILTERS = ['both', 'I', 'II'];
/** Weapon-set filter → CAP-11 alloc mode for tree_state / node_detail path distances (CAP-11 §5.3). */
export const FILTER_MODE = Object.freeze({ both: 0, I: 1, II: 2 });
/** Node draw radius in pack units by shape kind. */
export const NODE_RADIUS = Object.freeze({ normal: 26, notable: 40, keystone: 56, jewel_socket: 38, class_start: 72, ascendancy: 30 });
export const MIN_SCALE = 0.004;
export const MAX_SCALE = 4;
export const MIN_NODE_PX = 2.5;
/** `tree_state.source` values marked with a ring (allocated nodes carry no mark). */
export const SOURCE_MARKS = ['granted', 'instilled', 'jewel', 'class_start'];

/** Shape kind of a layout node: class_start | jewel_socket | keystone | ascendancy | notable | normal. */
// @spec CAP-13#5
export function nodeKind(n) {
  const t = String(n?.type ?? '').toLowerCase();
  if (n?.class_start || t === 'class_start' || t === 'classstart') return 'class_start';
  if (n?.is_jewel_socket || t === 'jewel_socket' || t === 'jewel' || t === 'socket') return 'jewel_socket';
  if (t === 'keystone') return 'keystone';
  if (n?.ascendancy || t === 'ascendancy' || t === 'ascendancy_start') return 'ascendancy';
  if (t === 'notable') return 'notable';
  return 'normal';
}

/** Draw radius in pack units (ascendancy notables use the notable size). */
// @spec CAP-13#5
export function nodeRadius(n) {
  const k = nodeKind(n);
  return k === 'ascendancy' && String(n?.type ?? '').toLowerCase() === 'notable' ? NODE_RADIUS.notable : NODE_RADIUS[k];
}

/** Bounding box `{min_x, min_y, max_x, max_y}` of nodes with finite coordinates, or null. */
// @spec CAP-13#5
export function boundsOf(nodes) {
  let b = null;
  for (const n of nodes ?? []) {
    if (!n || !Number.isFinite(n.x) || !Number.isFinite(n.y)) continue;
    if (!b) b = { min_x: n.x, min_y: n.y, max_x: n.x, max_y: n.y };
    else {
      if (n.x < b.min_x) b.min_x = n.x;
      if (n.y < b.min_y) b.min_y = n.y;
      if (n.x > b.max_x) b.max_x = n.x;
      if (n.y > b.max_y) b.max_y = n.y;
    }
  }
  return b;
}

/** Layout bounds: `layout.bounds` when complete, else computed from the nodes. */
// @spec CAP-13#5
export function layoutBounds(layout) {
  const b = layout?.bounds;
  if (b && ['min_x', 'min_y', 'max_x', 'max_y'].every((k) => Number.isFinite(b[k]))) {
    return { min_x: b.min_x, min_y: b.min_y, max_x: b.max_x, max_y: b.max_y };
  }
  return boundsOf(layout?.nodes) ?? { min_x: 0, min_y: 0, max_x: 0, max_y: 0 };
}

/** Grow a bounding box by `m` pack units on every side. */
// @spec CAP-13#5
export function expandBounds(b, m) {
  return { min_x: b.min_x - m, min_y: b.min_y - m, max_x: b.max_x + m, max_y: b.max_y + m };
}

// @spec CAP-13#5
export function clampScale(s) { return Math.min(MAX_SCALE, Math.max(MIN_SCALE, s)); }

/** Viewport `{cx, cy, scale, width, height}` (CSS px) that fits `bounds` with `pad` px margins. */
// @spec CAP-13#5
export function fitView(bounds, width, height, pad = 32) {
  const w = Math.max(bounds.max_x - bounds.min_x, 1);
  const hh = Math.max(bounds.max_y - bounds.min_y, 1);
  const scale = clampScale(Math.min(Math.max(width - 2 * pad, 1) / w, Math.max(height - 2 * pad, 1) / hh));
  return { cx: (bounds.min_x + bounds.max_x) / 2, cy: (bounds.min_y + bounds.max_y) / 2, scale, width, height };
}

/** Pack coordinates → canvas CSS pixels. */
// @spec CAP-13#5
export function project(view, x, y) {
  return { x: (x - view.cx) * view.scale + view.width / 2, y: (y - view.cy) * view.scale + view.height / 2 };
}

/** Canvas CSS pixels → pack coordinates. */
// @spec CAP-13#5
export function unproject(view, sx, sy) {
  return { x: (sx - view.width / 2) / view.scale + view.cx, y: (sy - view.height / 2) / view.scale + view.cy };
}

/** Zoom by `factor` keeping the pack point under `(sx, sy)` fixed on screen. */
// @spec CAP-13#5
export function zoomAt(view, sx, sy, factor) {
  const p = unproject(view, sx, sy);
  const scale = clampScale(view.scale * factor);
  return { ...view, scale, cx: p.x - (sx - view.width / 2) / scale, cy: p.y - (sy - view.height / 2) / scale };
}

/** Pan by a screen-pixel drag `(dx, dy)`. */
// @spec CAP-13#5
export function panBy(view, dx, dy) {
  return { ...view, cx: view.cx - dx / view.scale, cy: view.cy - dy / view.scale };
}

// @spec CAP-13#5
export function screenRadius(n, view) { return Math.max(nodeRadius(n) * view.scale, MIN_NODE_PX); }

/** Topmost-nearest node whose drawn disc (plus `slop` px) contains the screen point, or null. */
// @spec CAP-13#5
export function hitTest(nodes, view, sx, sy, slop = 4) {
  let best = null;
  let bestD = Infinity;
  for (const n of nodes ?? []) {
    if (!n || !Number.isFinite(n.x) || !Number.isFinite(n.y)) continue;
    const p = project(view, n.x, n.y);
    const dx = p.x - sx;
    const dy = p.y - sy;
    const r = screenRadius(n, view) + slop;
    const d = dx * dx + dy * dy;
    if (d <= r * r && d < bestD) { best = n; bestD = d; }
  }
  return best;
}

/**
 * Canvas sweep for an arc edge: angles taken from the endpoint nodes around `arc.{cx,cy}` (falling back
 * to `from_angle`/`to_angle` when a node lacks coordinates), drawn the short way round.
 */
// @spec CAP-13#5
export function arcSweep(arc, a, b) {
  const has = (p) => !!p && Number.isFinite(p.x) && Number.isFinite(p.y);
  let start;
  let end;
  if (has(a) && has(b)) {
    start = Math.atan2(a.y - arc.cy, a.x - arc.cx);
    end = Math.atan2(b.y - arc.cy, b.x - arc.cx);
  } else {
    start = arc.from_angle;
    end = arc.to_angle;
  }
  let d = end - start;
  while (d > Math.PI) d -= 2 * Math.PI;
  while (d <= -Math.PI) d += 2 * Math.PI;
  return { start, end: start + d, anticlockwise: d < 0 };
}

/** True when the weapon-set filter de-emphasises a node/edge of weapon set `ws` (highlighting only). */
// @spec CAP-13#5, CAP-13#7
export function weaponSetDimmed(ws, filter) {
  return (filter === 'I' && ws === 2) || (filter === 'II' && ws === 1);
}

/** Visual class of a node from its `tree_state` entry: fill (unalloc|alloc|ws1|ws2), source mark, dim. */
// @spec CAP-13#5
export function nodeVisual(st, filter = 'both') {
  if (!st || !st.allocated) return { fill: 'unalloc', mark: null, dim: false, unreachable: st?.reachable === false };
  const fill = st.weapon_set === 1 ? 'ws1' : st.weapon_set === 2 ? 'ws2' : 'alloc';
  const mark = SOURCE_MARKS.includes(st.source) ? st.source : null;
  return { fill, mark, dim: weaponSetDimmed(st.weapon_set, filter), unreachable: false };
}

/** Visual class of an edge: allocated when both ends are; a weapon-set end colours it. */
// @spec CAP-13#5
export function edgeVisual(sa, sb, filter = 'both') {
  if (!sa?.allocated || !sb?.allocated) return { stroke: 'unalloc', dim: false };
  const ws = sa.weapon_set || sb.weapon_set || 0;
  return { stroke: ws === 1 ? 'ws1' : ws === 2 ? 'ws2' : 'alloc', dim: weaponSetDimmed(ws, filter) };
}

/** `tree_state.nodes` → Map(id → entry). */
// @spec CAP-13#5
export function indexState(state) {
  return new Map((state?.nodes ?? []).map((n) => [n.id, n]));
}

/** Allocated node ids absent from the layout (not drawn; `tree.unknown_node`, CAP-13 §7). */
// @spec CAP-13#5, CAP-13#7
export function missingCoordinates(layoutIdx, state) {
  return (state?.nodes ?? []).filter((n) => n.allocated && !layoutIdx.has(n.id)).map((n) => n.id);
}

/** Bounds of the allocated nodes that have coordinates (fit-to-build), or null. */
// @spec CAP-13#5
export function allocatedBounds(layoutIdx, state) {
  return boundsOf((state?.nodes ?? []).filter((n) => n.allocated).map((n) => layoutIdx.get(n.id)).filter(Boolean));
}

/** Node id from a number, `"59"` or a version-scoped `"0_5:59"` (README §5.1). */
// @spec CAP-13#5
export function normNodeId(x) {
  if (typeof x === 'number') return x;
  const s = String(x ?? '');
  const n = Number(s.includes(':') ? s.slice(s.lastIndexOf(':') + 1) : s);
  return Number.isFinite(n) && s !== '' ? n : null;
}

/** Ids of SDK `search` node results (`results` / `nodes` / `hits` / bare array). */
// @spec CAP-13#5
export function searchResultIds(result) {
  const list = Array.isArray(result) ? result : result?.results ?? result?.nodes ?? result?.hits ?? [];
  const ids = list.map((r) => normNodeId(r !== null && typeof r === 'object' ? r.id ?? r.node : r)).filter((x) => x !== null);
  return new Set(ids);
}

/** Case-insensitive name match over layout nodes (used when the server has no `search` method). */
// @spec CAP-13#5
export function localSearch(nodes, query) {
  const q = String(query ?? '').trim().toLowerCase();
  if (!q) return new Set();
  return new Set((nodes ?? []).filter((n) => String(n.name ?? '').toLowerCase().includes(q)).map((n) => n.id));
}

export const POINT_ROWS = [['normal', 'Passive'], ['ascendancy', 'Ascendancy'], ['secondary', 'Secondary'],
  ['ws1', 'Weapon Set I'], ['ws2', 'Weapon Set II'], ['available', 'Available']];

/** Points bar rows from `tree_state.points`, values verbatim. */
// @spec CAP-13#5, CAP-13#6.2
export function pointsRows(points) {
  return POINT_ROWS.filter(([k]) => points && points[k] !== undefined)
    .map(([key, label]) => ({ key, label, value: points[key], text: fmtNum(points[key]) }));
}

/** Badge class for a CAP-03 parse status (CAP-13 §6.5 inline highlighting). */
// @spec CAP-13#6.5
export function parseStatusClass(status) {
  return status === 'parsed' ? 'ok' : status === 'partial' ? 'warn' : status === 'unparsed' ? 'bad' : 'info';
}

/** Fetch what the canvas needs through the SDK; the layout is cached by `layout_hash` (CAP-13 §6.3). */
// @spec CAP-13#5, CAP-13#6.3, CAP-11#5.3
/** `read` adds `{session, revision}` to read an edit-session revision (CAP-11 §7.3). */
export async function fetchTreeData(client, buildId, treeVersion, mode = 0, read = {}) {
  const [layout, state] = await Promise.all([client.treeLayout(treeVersion), client.treeState(buildId, { mode, ...read })]);
  const index = new Map((layout.nodes ?? []).map((n) => [n.id, n]));
  return { layout, state, index, stateIdx: indexState(state), missing: missingCoordinates(index, state), mode };
}

/** SDK `layoutStore` over a Web Storage object; swallows quota/blocked errors (CAP-13 §6.3, §6.8). */
// @spec CAP-13#6.3, CAP-11#5.5
export function makeLayoutStore(storage, prefix = 'pob2.ui.layout.') {
  if (!storage) return null;
  // @spec CAP-13#6.3
  function clearOurs() {
    const keys = [];
    for (let i = 0; i < storage.length; i++) { const k = storage.key(i); if (k && k.startsWith(prefix)) keys.push(k); }
    for (const k of keys) storage.removeItem(k);
  }
  return {
    get(k) {
      try { const v = storage.getItem(prefix + k); return v === null ? undefined : JSON.parse(v); } catch { return undefined; }
    },
    set(k, v) {
      const text = JSON.stringify(v);
      try { storage.setItem(prefix + k, text); } catch {
        try { clearOurs(); storage.setItem(prefix + k, text); } catch { /* storage unavailable: memory cache serves */ }
      }
    },
  };
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M1 · summary bindings (every displayed number is one SDK field, CAP-13 §6.2 / §10.2)
// ---------------------------------------------------------------------------

/** Summary cards: `[key, label, unit, precision]` rows over `summary[actor]` (CAP-11 §6.4 keys). */
export const SUMMARY_CARDS = [
  { title: 'Offence', actor: 'player', rows: [['CombinedDPS', 'Combined DPS', '', 1], ['TotalDPS', 'Total DPS (hit)', '', 1],
    ['TotalDotDPS', 'Total DoT DPS', '', 1], ['FullDPS', 'Full DPS', '', 1], ['FullDotDPS', 'Full DoT DPS', '', 1],
    ['AverageHit', 'Average hit', '', 1], ['Speed', 'Uses per second', '/s', 2], ['HitChance', 'Hit chance', '%', 2],
    ['CritChance', 'Crit chance', '%', 2], ['CritMultiplier', 'Crit multiplier', '×', 2]] },
  { title: 'Ailments', actor: 'player', rows: [['IgniteDPS', 'Ignite DPS', '', 1], ['BleedDPS', 'Bleed DPS', '', 1], ['PoisonDPS', 'Poison DPS', '', 1]] },
  { title: 'Attributes', actor: 'player', rows: [['Str', 'Strength', '', 2], ['Dex', 'Dexterity', '', 2], ['Int', 'Intelligence', '', 2]] },
  { title: 'Pools', actor: 'player', rows: [['Life', 'Life', '', 2], ['LifeUnreserved', 'Life unreserved', '', 2], ['Mana', 'Mana', '', 2],
    ['ManaUnreserved', 'Mana unreserved', '', 2], ['EnergyShield', 'Energy Shield', '', 2], ['Spirit', 'Spirit', '', 2],
    ['SpiritReserved', 'Spirit reserved', '', 2], ['SpiritUnreserved', 'Spirit unreserved', '', 2],
    ['LifeRegenRecovery', 'Life regen recovery', '/s', 1], ['ManaRegenRecovery', 'Mana regen recovery', '/s', 1],
    ['EnergyShieldRegenRecovery', 'Energy Shield regen recovery', '/s', 1]] },
  { title: 'Defences', actor: 'player', rows: [['Armour', 'Armour', '', 2], ['Evasion', 'Evasion', '', 2], ['BlockChance', 'Block chance', '%', 2],
    ['SpellBlockChance', 'Spell block chance', '%', 2]] },
  { title: 'Resistances', actor: 'player', rows: [['FireResist', 'Fire', '%', 2], ['ColdResist', 'Cold', '%', 2],
    ['LightningResist', 'Lightning', '%', 2], ['ChaosResist', 'Chaos', '%', 2]] },
  { title: 'EHP & max hit', actor: 'player', rows: [['TotalEHP', 'Total EHP', '', 2], ['PhysicalMaximumHitTaken', 'Physical max hit', '', 2],
    ['FireMaximumHitTaken', 'Fire max hit', '', 2], ['ColdMaximumHitTaken', 'Cold max hit', '', 2],
    ['LightningMaximumHitTaken', 'Lightning max hit', '', 2], ['ChaosMaximumHitTaken', 'Chaos max hit', '', 2],
    ['PhysicalDamageReduction', 'Physical damage reduction', '%', 2], ['EffectiveMovementSpeedMod', 'Movement speed modifier', '×', 2]] },
  { title: 'Minion pools & defences', actor: 'minion', rows: [['Life', 'Life', '', 2], ['EnergyShield', 'Energy Shield', '', 2],
    ['Armour', 'Armour', '', 2], ['Evasion', 'Evasion', '', 2], ['LifeRegenRecovery', 'Life regen recovery', '/s', 1],
    ['FireResist', 'Fire resistance', '%', 2], ['ColdResist', 'Cold resistance', '%', 2],
    ['LightningResist', 'Lightning resistance', '%', 2], ['ChaosResist', 'Chaos resistance', '%', 2]] },
  { title: 'Minion offence', actor: 'minion', rows: [['CombinedDPS', 'Combined DPS', '', 1], ['TotalDPS', 'Total DPS (hit)', '', 1],
    ['TotalDotDPS', 'Total DoT DPS', '', 1], ['AverageHit', 'Average hit', '', 1], ['Speed', 'Uses per second', '/s', 2],
    ['CritChance', 'Crit chance', '%', 2], ['CritMultiplier', 'Crit multiplier', '×', 2], ['HitChance', 'Hit chance', '%', 2],
    ['IgniteDPS', 'Ignite DPS', '', 1], ['BleedDPS', 'Bleed DPS', '', 1], ['PoisonDPS', 'Poison DPS', '', 1]] },
];

/** Value at a dotted path (`player.Life`). */
// @spec CAP-13#10.2
export function getPath(obj, path) {
  return String(path).split('.').reduce((o, k) => (o === null || o === undefined ? undefined : o[k]), obj);
}

/**
 * One binding per displayed summary number: `{card, field, label, unit, prec, raw, text, title}` where
 * `raw` is the SDK field verbatim, `text = fmtNum(raw, prec)` and `title` the 17-digit value.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-11#6.4
export function summaryBindings(summary) {
  const out = [];
  for (const card of SUMMARY_CARDS) {
    const src = summary?.[card.actor];
    if (!src || typeof src !== 'object') continue;
    for (const [key, label, unit, prec] of card.rows) {
      if (!(key in src)) continue;
      const raw = src[key];
      out.push({ card: card.title, field: `${card.actor}.${key}`, label, unit, prec, raw, text: fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' });
    }
  }
  return out;
}

/** True when the response carries a minion / spectre actor (`summary.minion` is a non-null object). */
// @spec CAP-13#5, CAP-13#6.7
export function hasMinion(summary) {
  return !!summary && typeof summary.minion === 'object' && summary.minion !== null && !Array.isArray(summary.minion);
}

/**
 * Minion section header, verbatim: `name` = `MinionName`, `type` = `MinionType` (legacy `type`), `level` =
 * `{raw, text, title}` over `MinionLevel`. Null when there is no minion.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
export function minionHeader(summary) {
  if (!hasMinion(summary)) return null;
  const m = summary.minion;
  const str = (v) => (typeof v === 'string' && v !== '' ? v : null);
  const type = str(m.MinionType) ?? str(m.type);
  const raw = m.MinionLevel;
  const level = raw === undefined ? null : { field: 'minion.MinionLevel', raw, text: fmtNum(raw), title: typeof raw === 'number' ? fullNum(raw) : '' };
  return { name: str(m.MinionName), type, typeField: str(m.MinionType) ? 'minion.MinionType' : type ? 'minion.type' : null, level };
}

/** Title line of the minion section built only from the verbatim header strings (no numbers derived). */
// @spec CAP-13#5, CAP-13#6.7
export function minionTitle(hd) {
  if (!hd) return '';
  const who = hd.name && hd.type && hd.name !== hd.type ? `${hd.name} (${hd.type})` : hd.name ?? hd.type ?? 'minion';
  return hd.level ? `${who} · level ${hd.level.text}` : who;
}

/**
 * The Infernal Legion ignite binding: `{field, label, raw, text, title}` over `summary.infernalLegionIgniteDPS`
 * verbatim, or null when the field is absent or null. It is a separate engine number, never combined with
 * `minion.CombinedDPS` (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
export function infernalLegionBinding(summary) {
  if (!summary || typeof summary !== 'object' || !('infernalLegionIgniteDPS' in summary)) return null;
  const raw = summary.infernalLegionIgniteDPS;
  if (raw === undefined || raw === null) return null;
  return { field: 'infernalLegionIgniteDPS', label: 'Infernal Legion Ignite DPS', raw, text: fmtNum(raw, 1), title: typeof raw === 'number' ? fullNum(raw) : '' };
}

/** Error-severity diagnostics of a response (CAP-13 §6.5: any marks the panel untrustworthy). */
// @spec CAP-13#6.5
export function errorDiagnostics(result) {
  return (Array.isArray(result?.diagnostics) ? result.diagnostics : []).filter((d) => d?.severity === 'error');
}

// ---------------------------------------------------------------------------
// M2 · offence presets, skills & socket groups, config (values verbatim; zero game math)
// ---------------------------------------------------------------------------

/** Per-query combat preset bar: `saved` = the build's own config (`summary`); the rest are CAP-10 §6.7 presets (`evaluate`). */
export const PRESET_BAR = [['saved', 'Saved'], ['mapping', 'Mapping'], ['boss', 'Boss'], ['pinnacle', 'Pinnacle'], ['uber', 'Uber']];

/** Rows of the side-by-side preset comparison: `[field, label, unit, precision]` (CAP-11 §6.4 keys). */
export const COMPARE_FIELDS = [
  ['player.CombinedDPS', 'Combined DPS', '', 1], ['player.TotalDPS', 'Total DPS (hit)', '', 1], ['player.TotalDotDPS', 'Total DoT DPS', '', 1],
  ['player.FullDPS', 'Full DPS', '', 1], ['player.AverageHit', 'Average hit', '', 1], ['player.HitChance', 'Hit chance', '%', 2],
  ['player.CritChance', 'Crit chance', '%', 2], ['player.CritMultiplier', 'Crit multiplier', '×', 2],
  ['player.IgniteDPS', 'Ignite DPS', '', 1], ['player.BleedDPS', 'Bleed DPS', '', 1], ['player.PoisonDPS', 'Poison DPS', '', 1],
  ['player.TotalEHP', 'Total EHP', '', 2], ['minion.CombinedDPS', 'Minion Combined DPS', '', 1], ['infernalLegionIgniteDPS', 'Infernal Legion Ignite DPS', '', 1],
];

/** `ready` or `unavailable(method)` for one SDK method from capabilities.methods (gates M2 controls). */
// @spec CAP-13#6.7, CAP-13#7, CAP-11#7.2
export function methodState(caps, method) {
  return panelState({ id: method, feature: null, methods: [method] }, caps);
}

/** True when `result` belongs to `snapshot` (CAP-13 §4: a response older than the current Snapshot is never shown). */
// @spec CAP-13#4, CAP-13#6.3, CAP-11#5.5
export function isCurrentResult(result, snapshot) {
  if (!result || typeof result !== 'object') return false;
  if (snapshot === undefined || snapshot === null || result.snapshot_id === undefined || result.snapshot_id === null) return true;
  return result.snapshot_id === snapshot;
}

/** The summary shown for `preset`: the saved `summary`, or the `evaluate` result cached for the current Snapshot. */
// @spec CAP-13#4, CAP-13#5, CAP-10#6.7
export function presetSummary(saved, evals, preset, snapshot) {
  const r = preset === 'saved' ? saved : evals?.[preset];
  return isCurrentResult(r, snapshot) ? r : undefined;
}

/**
 * Side-by-side preset table: one row per COMPARE_FIELDS entry present in any result, one cell per preset in
 * PRESET_BAR order that has a result. Each cell is `{preset, raw, text, title}` with `raw` the SDK field
 * verbatim; the UI computes no deltas (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-10#6.7
export function presetCompare(results, fields = COMPARE_FIELDS) {
  const presets = PRESET_BAR.map(([id]) => id).filter((id) => results?.[id] && typeof results[id] === 'object');
  const rows = [];
  for (const [field, label, unit, prec] of fields) {
    if (!presets.some((id) => getPath(results[id], field) !== undefined)) continue;
    rows.push({
      field, label, unit, prec,
      cells: presets.map((id) => {
        const raw = getPath(results[id], field);
        return { preset: id, raw, text: raw === undefined ? '' : fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' };
      }),
    });
  }
  return { presets, rows };
}

/** A socket-group gem from `groups` (string or object) → `{name, level, quality, support, status}`. */
// @spec CAP-13#5
export function normalizeGem(g) {
  if (typeof g === 'string') return { name: g, level: undefined, quality: undefined, support: undefined, status: undefined };
  return { name: String(g?.name ?? g?.nameSpec ?? g?.id ?? ''), level: g?.level, quality: g?.quality, support: g?.support, status: g?.status };
}

/** Diagnostics naming socket group `index` (`group:<index>` subjects or `data.group`). */
// @spec CAP-13#6.5
export function groupDiagnostics(list, index) {
  return (Array.isArray(list) ? list : []).filter((d) => d && (String(d.subject) === `group:${index}` || d.data?.group === index));
}

/**
 * Skills panel rows: `groups` joined with `inspect.gems` (level/quality/support by group + name), weapon set
 * from the group or its item slot, and unsupported-hook warnings (`summary.unsupported_hooks` plus any
 * `*.unsupported_hook` diagnostic) for the group (CAP-13 §6.5).
 */
// @spec CAP-13#5, CAP-13#6.5, CAP-11#6.2
export function skillGroupRows(groups, inspect, diags = []) {
  const gems = Array.isArray(inspect?.gems) ? inspect.gems : [];
  const items = Array.isArray(inspect?.items) ? inspect.items : [];
  const hooks = (Array.isArray(diags) ? diags : []).filter((d) => /(^|\.)unsupported_hook$/.test(String(d?.code ?? '')));
  return (Array.isArray(groups) ? groups : []).map((g) => {
    const own = gems.filter((x) => x && x.group === g.index);
    const list = (Array.isArray(g.gems) ? g.gems : []).map((x) => {
      const n = normalizeGem(x);
      const d = own.find((y) => y.name === n.name);
      return d ? { name: n.name, level: n.level ?? d.level, quality: n.quality ?? d.quality, support: n.support ?? d.support, status: n.status ?? d.status } : n;
    });
    const item = items.find((it) => it && it.slot === g.slot && g.slot);
    const seen = new Set();
    const hk = groupDiagnostics(hooks, g.index).filter((d) => { const k = `${d.code}|${d.message}`; if (seen.has(k)) return false; seen.add(k); return true; });
    return {
      index: g.index, label: String(g.label ?? ''), slot: String(g.slot ?? ''), enabled: g.enabled !== false, main: !!g.main,
      fullDPS: !!g.includeInFullDPS, weaponSet: g.weapon_set ?? item?.weapon_set ?? 0, gems: list, hooks: hk,
    };
  });
}

/** `config_get.values` as a list of `{var, value, …}` (accepts a list or a var → value map). */
// @spec CAP-13#5
export function configValues(cur) {
  const v = cur?.values ?? cur?.config;
  if (Array.isArray(v)) return v.filter((x) => x && typeof x === 'object');
  if (v && typeof v === 'object') return Object.entries(v).map(([k, value]) => ({ var: k, value }));
  return [];
}

/**
 * Config inspector rows: every ConfigSchema option joined with its current value (schema order), then any
 * current value whose var the schema does not know. Values, defaults, status and gate are verbatim.
 */
// @spec CAP-13#5, CAP-13#6.5
export function configRows(schema, cur) {
  const opts = Array.isArray(schema?.options) ? schema.options : [];
  const vals = new Map(configValues(cur).map((v) => [v.var, v]));
  const rows = opts.map((o) => {
    const v = vals.get(o.var);
    return { var: o.var, label: o.label ?? '', section: o.section ?? '', type: o.type ?? '', value: v ? v.value : undefined,
      default: v && 'default' in v ? v.default : o.default, status: v?.status ?? (v ? 'input' : 'default'), gate: v?.gate ?? '',
      choices: Array.isArray(o.list) ? o.list.map((c) => (c && typeof c === 'object' ? c.label ?? String(c.val) : String(c))) : [], known: true };
  });
  for (const [k, v] of vals) {
    if (opts.some((o) => o.var === k)) continue;
    rows.push({ var: k, label: '', section: v.section ?? '', type: '', value: v.value, default: v.default, status: v.status ?? 'unknown', gate: v.gate ?? '', choices: [], known: false });
  }
  return rows;
}

// ---------------------------------------------------------------------------
// M1 · items & runes (inspect shapes normalised; values verbatim)
// ---------------------------------------------------------------------------

/** One item line → `{text, scope, kind, parse_status}`; `scope` from the line or the containing list. */
// @spec CAP-13#5, CAP-13#6.5
export function normalizeLine(l, scope = '') {
  if (typeof l === 'string') return { text: l, scope: scope || 'global', kind: '', parse_status: '' };
  const sc = l?.scope ?? (l?.local === true ? 'local' : l?.local === false ? 'global' : scope || 'global');
  return { text: String(l?.text ?? l?.line ?? ''), scope: sc, kind: l?.kind ?? '', parse_status: l?.parse_status ?? l?.status ?? '' };
}

/** All lines of an item (`lines`, `local_lines`, `global_lines`), normalised, in that order. */
// @spec CAP-13#5, CAP-13#6.5
export function itemLines(item) {
  const out = [];
  for (const l of Array.isArray(item?.lines) ? item.lines : []) out.push(normalizeLine(l));
  for (const l of Array.isArray(item?.local_lines) ? item.local_lines : []) out.push(normalizeLine(l, 'local'));
  for (const l of Array.isArray(item?.global_lines) ? item.global_lines : []) out.push(normalizeLine(l, 'global'));
  return out;
}

/** Split `inspect` into equipment, flasks and charms (separate arrays or `Flask N` / `Charm N` slots). */
// @spec CAP-13#5
export function inspectSections(ins) {
  const items = Array.isArray(ins?.items) ? ins.items : [];
  const isFlask = (i) => /^flask/i.test(String(i?.slot ?? ''));
  const isCharm = (i) => /^charm/i.test(String(i?.slot ?? ''));
  return {
    equipment: items.filter((i) => !isFlask(i) && !isCharm(i)),
    flasks: [...(Array.isArray(ins?.flasks) ? ins.flasks : []), ...items.filter(isFlask)],
    charms: [...(Array.isArray(ins?.charms) ? ins.charms : []), ...items.filter(isCharm)],
  };
}

/** Runes/augments of an item: its own `runes`, else `inspect.runes` for the same slot. */
// @spec CAP-13#5
export function runesFor(item, ins) {
  if (Array.isArray(item?.runes)) return item.runes;
  return (Array.isArray(ins?.runes) ? ins.runes : []).filter((r) => r && r.slot === item?.slot);
}

// ---------------------------------------------------------------------------
// M2 completion · Full DPS, EHP & max hit, provenance breakdown, edit sessions, export (pure; zero game math)
// ---------------------------------------------------------------------------

/** `{field, raw, text, title}` for one engine number: `raw` verbatim, `text = fmtNum(raw, prec)`, 17-digit `title`. */
// @spec CAP-13#6.2, CAP-13#10.2
export function bindValue(field, raw, prec = 2) {
  return { field, raw, text: fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' };
}

/** Full DPS totals bound from `summary.player`: `[key, label, unit, precision]` (CAP-11 §6.4). */
export const FULL_DPS_TOTALS = [['FullDPS', 'Full DPS', '', 1], ['FullDotDPS', 'Full DoT DPS', '', 1]];

/**
 * Full DPS panel model: `totals` (`player.FullDPS` / `player.FullDotDPS`, present keys only) and one row per
 * `summary.fullDPS` entry (`name`, `part`, `source` strings; `dps`, `count` bindings). Every number is the SDK
 * field verbatim; the UI never sums rows (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
export function fullDpsView(summary) {
  const p = summary?.player && typeof summary.player === 'object' ? summary.player : {};
  const totals = FULL_DPS_TOTALS.filter(([k]) => k in p).map(([k, label, unit, prec]) => ({ ...bindValue(`player.${k}`, p[k], prec), label, unit, prec }));
  const list = Array.isArray(summary?.fullDPS) ? summary.fullDPS : [];
  const rows = list.map((r, i) => ({
    name: String(r?.name ?? ''), part: String(r?.part ?? ''), source: String(r?.source ?? ''),
    dps: bindValue(`fullDPS.${i}.dps`, r?.dps, 1), count: bindValue(`fullDPS.${i}.count`, r?.count, 2),
  }));
  return { totals, rows, hasPart: rows.some((r) => r.part !== '') };
}

/** Group indices counted in Full DPS after setting `index` to `on` (set membership only; `rows` order). */
// @spec CAP-13#5, CAP-11#7.2
export function fullDpsSelection(rows, index, on) {
  return (Array.isArray(rows) ? rows : []).filter((r) => (r.index === index ? on : r.fullDPS)).map((r) => r.index);
}

/** `ready` when every edit-session method and the `edit_session` feature are advertised, else `unavailable(…)`. */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-11#5.3
export function editSessionState(caps) {
  return panelState({ id: 'edit_session', feature: 'edit_session', methods: SESSION_METHODS }, caps);
}

/**
 * How a Full DPS change is sent: as a `set_fulldps` session edit when edit sessions are advertised (CAP-13 §6.4),
 * else through the direct `set_fulldps` method, else `{via: null, state: 'unavailable', method: 'set_fulldps'}`.
 */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-11#7.2
export function fullDpsRoute(caps) {
  if (editSessionState(caps).state === 'ready') return { via: 'session' };
  const st = methodState(caps, 'set_fulldps');
  return st.state === 'ready' ? { via: 'set_fulldps' } : { via: null, ...st };
}

/** Title of the EHP & max-hit card and the `summary.player` keys it binds, in display order. */
export const EHP_CARD = 'EHP & max hit';
export const EHP_KEYS = ['TotalEHP', 'PhysicalMaximumHitTaken', 'FireMaximumHitTaken', 'ColdMaximumHitTaken', 'LightningMaximumHitTaken',
  'ChaosMaximumHitTaken', 'PhysicalDamageReduction', 'EffectiveMovementSpeedMod'];

/** Bindings of the EHP & max-hit card (present keys only, verbatim via fmtNum). */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
export function ehpBindings(summary) {
  return summaryBindings(summary).filter((b) => b.card === EHP_CARD);
}

/** Stats offered by the breakdown picker; `Minion.<key>` selects the minion actor (CAP-09 selector spelling). */
export const BREAKDOWN_STATS = ['Life', 'Mana', 'EnergyShield', 'Spirit', 'Armour', 'Evasion', 'TotalEHP', 'CombinedDPS', 'TotalDPS',
  'TotalDotDPS', 'FullDPS', 'IgniteDPS', 'BleedDPS', 'PoisonDPS', 'Minion.Life', 'Minion.EnergyShield', 'Minion.CombinedDPS'];
export const BREAKDOWN_ACTORS = ['player', 'minion'];
/** CAP-08 breakdown buckets in display order: response key → label. */
export const BREAKDOWN_BUCKETS = [['base', 'BASE'], ['inc', 'INC'], ['more', 'MORE'], ['override', 'override']];

/** Picker value → `{stat, actor}`: `Minion.Life` → `{stat: 'Life', actor: 'minion'}`; otherwise `actor` as chosen. */
// @spec CAP-13#5, CAP-11#5.3
export function parseStatChoice(choice, actor = 'player') {
  const s = String(choice ?? '').trim();
  const m = /^minion\.(.+)$/i.exec(s);
  return m ? { stat: m[1], actor: 'minion' } : { stat: s, actor: BREAKDOWN_ACTORS.includes(actor) ? actor : 'player' };
}

/** Display precision for a stat (CAP-13 §6.2): DPS and hits 1 decimal, everything else 2. */
// @spec CAP-13#6.2
export function statPrec(stat) {
  return /(DPS|AverageHit)$/.test(String(stat ?? '')) ? 1 : 2;
}

/**
 * Where a breakdown `source` points (CAP-13 §5: click a source to select the node, item or gem):
 * `{panel: 'tree', node}` | `{panel: 'items', slot}` | `{panel: 'skills', group, index}` | `{panel: 'config', var}` | null.
 */
// @spec CAP-13#5
export function sourceTarget(kind, ref) {
  if (ref === null || ref === undefined || ref === '') return null;
  const k = String(kind ?? '').toLowerCase();
  if (['tree_node', 'node', 'passive', 'keystone', 'notable'].includes(k)) {
    const node = normNodeId(typeof ref === 'object' ? ref.id ?? ref.node : ref);
    return node === null ? null : { panel: 'tree', node };
  }
  if (['item', 'rune', 'flask', 'charm', 'jewel'].includes(k)) {
    const slot = typeof ref === 'object' ? ref.slot : ref;
    return slot === undefined || slot === null ? null : { panel: 'items', slot: String(slot) };
  }
  if (['gem', 'skill', 'support'].includes(k)) {
    const group = typeof ref === 'object' ? ref.group : ref;
    return group === undefined || group === null ? null : { panel: 'skills', group: Number(group), index: typeof ref === 'object' ? ref.index : undefined };
  }
  if (k === 'config') return { panel: 'config', var: String(typeof ref === 'object' ? ref.var : ref) };
  return null;
}

/** A breakdown `source: {kind, ref}` → `{kind, ref, refText, target}`; null when absent. */
// @spec CAP-13#5
export function sourceInfo(src) {
  if (!src || typeof src !== 'object') return null;
  const kind = String(src.kind ?? '');
  const ref = src.ref;
  let refText = '';
  if (ref !== null && ref !== undefined) {
    if (typeof ref !== 'object') refText = String(ref);
    else if (ref.group !== undefined && ref.index !== undefined) refText = `group ${ref.group} · gem ${ref.index}`;
    else refText = JSON.stringify(ref);
  }
  return { kind, ref, refText, target: sourceTarget(kind, ref) };
}

/** `inputs` as `[{name, value}]` from a list or a name → value map. */
// @spec CAP-13#5
function breakdownInputs(inputs) {
  if (Array.isArray(inputs)) return inputs.map((x) => (x && typeof x === 'object' ? { name: String(x.name ?? x.key ?? ''), value: x.value } : { name: '', value: x }));
  if (inputs && typeof inputs === 'object') return Object.entries(inputs).map(([name, value]) => ({ name, value }));
  return [];
}

/**
 * One `breakdown_tree` node for display: `{node_id, label, depth, formula, value, inputs, buckets, rows, source,
 * children}`. Values are bindings over the response fields verbatim; buckets keep CAP-08 BASE/INC/MORE/override.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function breakdownNode(n, prec = 2, depth = 0) {
  const id = String(n?.node_id ?? n?.id ?? n?.label ?? '');
  const b = n?.buckets && typeof n.buckets === 'object' ? n.buckets : null;
  const bucketKey = (k) => (b && k in b ? k : b && k.toUpperCase() in b ? k.toUpperCase() : null);
  return {
    node_id: id, label: String(n?.label ?? n?.key ?? id), key: n?.key ?? '', depth, formula: n?.formula ?? '',
    value: bindValue(`${id}:value`, n?.value, prec),
    inputs: breakdownInputs(n?.inputs).map((x) => ({ name: x.name, ...bindValue(`${id}:input:${x.name}`, x.value, prec) })),
    buckets: BREAKDOWN_BUCKETS.filter(([k]) => bucketKey(k)).map(([k, label]) => ({ bucket: label, ...bindValue(`${id}:${k}`, b[bucketKey(k)], prec) })),
    rows: (Array.isArray(n?.rows) ? n.rows : []).map((r, i) => ({ mod: String(r?.mod ?? r?.label ?? r?.text ?? ''), ...bindValue(`${id}:row:${i}`, r?.value, prec), source: sourceInfo(r?.source) })),
    source: sourceInfo(n?.source),
    children: (Array.isArray(n?.children) ? n.children : []).map((c) => breakdownNode(c, prec, depth + 1)),
  };
}

/** `breakdown_tree` response → `{stat, actor, value, root}` with the root converted by {@link breakdownNode}. */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function breakdownView(result) {
  if (!result || typeof result !== 'object') return null;
  const root = result.root ?? result.tree ?? (result.node_id !== undefined ? result : null);
  const stat = String(result.stat ?? root?.key ?? '');
  const prec = statPrec(stat);
  return { stat, actor: String(result.actor ?? 'player'), value: bindValue('value', result.value ?? root?.value, prec), root: root ? breakdownNode(root, prec) : null };
}

/** Every node of a converted breakdown tree, depth first (for search / expand-all / tests). */
// @spec CAP-13#5
export function breakdownFlat(node) {
  return node ? [node, ...node.children.flatMap(breakdownFlat)] : [];
}

/**
 * The CAP-09 edit a canvas click makes (CAP-13 §5): an unallocated reachable node → `add_nodes` with its
 * `node_detail.path` in alloc `mode`; an allocated node the user allocated → `remove_nodes` of the node and its
 * `orphans_if_removed`. Granted / instilled / jewel / class-start nodes, unreachable nodes and nodes without a
 * detail give null.
 */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export function clickEdit(id, st, detail, mode = 0) {
  if (!st || !detail || detail.error) return null;
  if (st.allocated) {
    if (st.source && st.source !== 'allocated') return null;
    const orphans = Array.isArray(detail.orphans_if_removed) ? detail.orphans_if_removed : [];
    return makeEdit('remove_nodes', { ids: [...new Set([id, ...orphans])] });
  }
  if (st.reachable === false) return null;
  const path = Array.isArray(detail.path) ? detail.path : [];
  return makeEdit('add_nodes', { ids: [...new Set([...path, id])], mode });
}

/** Read params for the build or the session's current revision (`{build}` / `{build, session, revision}`). */
// @spec CAP-13#6.4, CAP-11#7.3
export function sessionReadParams(build, sess) {
  return sess ? { build, session: sess.id, revision: sess.revision } : { build };
}

/** Open an edit session → `{id, build, revision, snapshot_id, committed, history: [{revision, snapshot_id, edits, summary_delta}]}`. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function openEditSession(client, build) {
  const r = await client.sessionOpen(build);
  return { id: r.session, build: r.build_id ?? build, revision: r.revision, snapshot_id: r.snapshot_id, committed: null,
    history: [{ revision: r.revision, snapshot_id: r.snapshot_id, edits: [], summary_delta: null, diagnostics: [] }] };
}

// @spec CAP-13#6.4
function historyIndex(sess) { return sess ? sess.history.findIndex((x) => x.revision === sess.revision) : -1; }

/** True when the session pointer can move back (a revision before the current one is in the history). */
// @spec CAP-13#6.4, CAP-11#5.3
export function canUndo(sess) { return historyIndex(sess) > 0; }

/** True when the session pointer can move forward (an undone revision is still in the redo tail). */
// @spec CAP-13#6.4, CAP-11#5.3
export function canRedo(sess) {
  const i = historyIndex(sess);
  return i >= 0 && i < sess.history.length - 1;
}

/** `session_apply` of `edits` on the current revision; applying after an undo drops the redo tail (CAP-11 §5.3). */
// @spec CAP-13#6.4, CAP-11#5.3, CAP-11#5.5
export async function applySessionEdits(client, sess, edits) {
  const r = await client.sessionApply(sess.id, sess.revision, edits);
  sess.history.splice(historyIndex(sess) + 1);
  sess.history.push({ revision: r.revision, snapshot_id: r.snapshot_id, edits: structuredClone(edits), summary_delta: r.summary_delta ?? null, diagnostics: r.diagnostics ?? [] });
  sess.revision = r.revision;
  sess.snapshot_id = r.snapshot_id;
  return r;
}

/** `session_undo` / `session_redo` (`dir`): pointer move only; the history list is kept. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function stepSession(client, sess, dir) {
  const r = dir === 'redo' ? await client.sessionRedo(sess.id) : await client.sessionUndo(sess.id);
  sess.revision = r.revision;
  sess.snapshot_id = r.snapshot_id;
  return r;
}

/** `session_commit`: publish the current revision as the build's Snapshot; remembers what was committed. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function commitEditSession(client, sess) {
  const r = await client.sessionCommit(sess.id);
  sess.committed = { revision: r.revision ?? sess.revision, snapshot_id: r.snapshot_id };
  return r;
}

/**
 * Send a Full DPS group choice along {@link fullDpsRoute}: a `set_fulldps` session edit on `sess` (opened on
 * demand) or the direct `set_fulldps` method → `{via, session, result}`.
 */
// @spec CAP-13#6.4, CAP-11#7.2, CAP-11#5.3
export async function sendFullDps(client, build, sess, groups) {
  const route = fullDpsRoute(client.caps);
  if (route.via === 'session') {
    const s = sess ?? await openEditSession(client, build);
    return { via: 'session', session: s, result: await applySessionEdits(client, s, [makeEdit('set_fulldps', { groups: [...groups] })]) };
  }
  if (route.via === 'set_fulldps') return { via: 'set_fulldps', session: sess ?? null, result: await client.setFullDps([...groups], build) };
  throw Object.assign(new Error(`Full DPS selection is ${unavailableLabel(route)}`), { code: 'unsupported' });
}

/** Ctrl/Cmd+Z → `undo`; Ctrl/Cmd+Y and Ctrl/Cmd+Shift+Z → `redo`; anything else → null. */
// @spec CAP-13#5, CAP-13#6.4
export function historyShortcut(ev) {
  if (!ev || !(ev.ctrlKey || ev.metaKey) || ev.altKey) return null;
  const k = String(ev.key ?? '').toLowerCase();
  if (k === 'z') return ev.shiftKey ? 'redo' : 'undo';
  if (k === 'y' && !ev.shiftKey) return 'redo';
  return null;
}

/** One CAP-09 edit as text: `add_nodes ids=13,14 mode=0`. */
// @spec CAP-13#5
export function editSummary(e) {
  if (!e || typeof e !== 'object') return String(e ?? '');
  const { kind, ...rest } = e;
  const parts = Object.entries(rest).map(([k, v]) => `${k}=${Array.isArray(v) ? v.join(',') : v !== null && typeof v === 'object' ? JSON.stringify(v) : String(v)}`);
  return [String(kind ?? '?'), ...parts].join(' ');
}

/** `DeltaResult` (`{delta, pct}`) → `[{stat, delta, pct}]` bindings in response order; `pct = null` shows "—" (CAP-13 §6.2). */
// @spec CAP-13#6.2, CAP-09#5
export function deltaCells(dr) {
  const d = dr?.delta && typeof dr.delta === 'object' ? dr.delta : {};
  const p = dr?.pct && typeof dr.pct === 'object' ? dr.pct : {};
  return Object.keys(d).map((stat) => ({ stat, delta: bindValue(`delta.${stat}`, d[stat], statPrec(stat)), pct: bindValue(`pct.${stat}`, p[stat] ?? null, 2) }));
}

/** History table rows: revision, current / committed flags, edit summaries and the engine's `summary_delta`. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4
export function historyRows(sess) {
  if (!sess) return [];
  return sess.history.map((x) => ({
    revision: x.revision, snapshot_id: x.snapshot_id, current: x.revision === sess.revision, committed: sess.committed?.revision === x.revision,
    edits: x.edits.map(editSummary), deltas: deltaCells(x.summary_delta),
  }));
}

/** `session_diff` → `{edits, paths, rows: [{stat, from, to, delta, pct}]}` with every number verbatim. */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function diffView(diff) {
  const od = diff?.output_deltas && typeof diff.output_deltas === 'object' ? diff.output_deltas : {};
  return {
    edits: (Array.isArray(diff?.edits) ? diff.edits : []).map(editSummary),
    paths: (Array.isArray(diff?.build_diff) ? diff.build_diff : []).map((x) => (typeof x === 'string' ? x : JSON.stringify(x))),
    rows: Object.entries(od).map(([stat, d]) => {
      const prec = statPrec(stat);
      return { stat, from: bindValue(`${stat}.from`, d?.from, prec), to: bindValue(`${stat}.to`, d?.to, prec),
        delta: bindValue(`${stat}.delta`, d?.delta, prec), pct: bindValue(`${stat}.pct`, d?.pct ?? null, 2) };
    }),
  };
}

/** Export formats with labels; GGG JSON / `.build` only when the server advertises them (`capabilities.export_formats`). */
export const EXPORT_FORMATS = [['xml', 'PoB2 XML'], ['code', 'Share code'], ['json', 'GGG JSON'], ['build', 'GGG .build']];

/** `export` params for the committed build (`revision` null) or a session revision (CAP-13 §6.4: no commit needed); unknown formats fall back to xml. */
// @spec CAP-13#6.4, CAP-11#7.2
export function exportParams(format, build, sess, revision) {
  const p = { format: EXPORT_FORMATS.some(([f]) => f === format) ? format : 'xml', build };
  if (sess && revision !== null && revision !== undefined) { p.session = sess.id; p.revision = revision; }
  return p;
}

/** The exported text of an `export` response (`xml`, `code`, or GGG `json` / `build` when advertised). */
// @spec CAP-13#5, CAP-11#7.2
export function exportText(r) {
  return exportPayload(r);
}

/** Download file name: `<label>[-rN].xml`, `.txt` (share code), `.json` (GGG JSON) or `.build`, filesystem-safe. */
// @spec CAP-13#5
export function exportFileName(label, format, revision) {
  const base = String(label ?? 'build').replace(/\.(xml|txt|json|pob)$/i, '').replace(/[^\w.-]+/g, '_').replace(/^_+|_+$/g, '') || 'build';
  const rev = revision === null || revision === undefined ? '' : `-r${revision}`;
  return `${base}${rev}.${format === 'code' ? 'txt' : format === 'json' ? 'json' : format === 'build' ? 'build' : 'xml'}`;
}

/** Run `export` through the SDK → `{format, text, revision, result}`. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
export async function runExport(client, format, build, sess, revision) {
  const r = await client.exportBuild(exportParams(format, build, sess, revision));
  return { format: r?.format ?? format, text: exportText(r), revision: r?.revision ?? null, session: r?.session ?? null, result: r };
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M3 · live what-if, Node Power heatmap, swap tester / upgrade ranking, snapshot_changed (pure; zero game math)
// ---------------------------------------------------------------------------

/** CAP-09 §5 Red Flag codes the UI names (any other code is still shown verbatim). */
export const RED_FLAG_CODES = ['resist_uncapped', 'attribute_unmet', 'spirit_over_reserved'];
export const RED_FLAG_LABELS = Object.freeze({ resist_uncapped: 'resist uncapped', attribute_unmet: 'attribute unmet', spirit_over_reserved: 'Spirit over-reserved' });

/** `ready` / `unavailable(feature | method)` for one M3 capability: `feature` advertised and every `methods` entry listed. */
// @spec CAP-13#6.7, CAP-13#7, CAP-11#5.3
export function featureState(caps, feature, methods = [feature]) {
  return panelState({ id: feature, feature, methods }, caps);
}

/** Live hover delta gate (`hover_delta` feature + method). */
// @spec CAP-13#6.3, CAP-13#6.7
export function hoverDeltaState(caps) { return featureState(caps, 'hover_delta'); }

/** "Build changed elsewhere" gate (`subscribe` feature + method). */
// @spec CAP-13#6.4, CAP-13#6.7
export function subscribeState(caps) { return featureState(caps, 'subscribe'); }

/**
 * Whether hovering a node asks the engine for a live delta (CAP-13 §7): `{call: true, action: 'add' | 'remove'}` for a
 * reachable unallocated node or a user-allocated one; `{call: false, reason}` for class-start, granted / instilled /
 * jewel nodes, unreachable nodes and nodes without a tree_state entry (their status is shown, no hover_delta is sent).
 */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#7
export function hoverPlan(st, layoutNode) {
  if (layoutNode && nodeKind(layoutNode) === 'class_start') return { call: false, reason: 'class_start' };
  if (!st) return { call: false, reason: 'not_in_state' };
  if (st.allocated) {
    if (st.source && st.source !== 'allocated') return { call: false, reason: String(st.source) };
    return { call: true, action: 'remove' };
  }
  if (st.reachable === false) return { call: false, reason: 'unreachable' };
  return { call: true, action: 'add' };
}

/** Wire params of a canvas hover: `{coalesce: 'hover', build, mode}` plus `{session, revision}` of an open session. */
// @spec CAP-13#6.3, CAP-13#6.4, CAP-11#5.3
export function hoverDeltaParams(build, sess, mode = 0) {
  return { coalesce: 'hover', ...sessionReadParams(build, sess), mode };
}

/**
 * The 5-Dimension Scorecard verbatim: one entry per `scorecard.dimensions[]` (`dimension`, `label`, engine `verdict`,
 * `weakest` tag) with metric bindings (`before`, `after`, `delta`, `pct`) at `<base>.dimensions.i.metrics.j.*`.
 */
// @spec CAP-13#6.2, CAP-13#10.2, CAP-09#5
export function scorecardView(sc, base = 'scorecard') {
  const dims = Array.isArray(sc?.dimensions) ? sc.dimensions : [];
  return dims.map((d, i) => ({
    dimension: String(d?.dimension ?? ''), label: String(d?.label ?? d?.dimension ?? ''), verdict: String(d?.verdict ?? ''), weakest: d?.weakest === true,
    metrics: (Array.isArray(d?.metrics) ? d.metrics : []).map((m, j) => {
      const f = `${base}.dimensions.${i}.metrics.${j}`;
      const prec = statPrec(m?.stat);
      return { stat: String(m?.stat ?? ''), weakest: m?.weakest === true, before: bindValue(`${f}.before`, m?.before ?? null, prec),
        after: bindValue(`${f}.after`, m?.after ?? null, prec), delta: bindValue(`${f}.delta`, m?.delta ?? null, prec), pct: bindValue(`${f}.pct`, m?.pct ?? null, 2) };
    }),
  }));
}

/** Red Flags verbatim: `{code, known, severity, subject, message, value, limit}` with bindings at `<base>.i.value` / `.limit`. */
// @spec CAP-13#6.2, CAP-13#6.5, CAP-09#5
export function redFlagView(flags, base = 'red_flags') {
  return (Array.isArray(flags) ? flags : []).map((f, i) => ({
    code: String(f?.code ?? ''), known: RED_FLAG_CODES.includes(f?.code), severity: String(f?.severity ?? 'warning'),
    subject: String(f?.subject ?? f?.stat ?? ''), message: String(f?.message ?? ''),
    value: bindValue(`${base}.${i}.value`, f?.value ?? null, 2), limit: bindValue(`${base}.${i}.limit`, f?.limit ?? null, 2),
  }));
}

/** Badge class of a Red Flag: `error` severity → bad, anything else → warn. */
// @spec CAP-13#6.5
export function redFlagClass(f) { return f?.severity === 'error' ? 'bad' : 'warn'; }

/**
 * A `hover_delta` / `whatif` answer for display: `{node, action, path, orphans, path_cost, deltas, scorecard, flags,
 * edits}`; every number is a binding over the response (deltas via {@link deltaCells}).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-09#5
export function hoverDeltaView(r) {
  if (!r || typeof r !== 'object') return null;
  return {
    node: r.node ?? null, action: String(r.action ?? ''), path: Array.isArray(r.path) ? r.path : [], orphans: Array.isArray(r.orphans) ? r.orphans : [],
    path_cost: bindValue('path_cost', r.path_cost ?? null, 2), deltas: deltaCells(r), scorecard: scorecardView(r.scorecard), flags: redFlagView(r.red_flags),
    edits: Array.isArray(r.edits) ? r.edits : [],
  };
}

/** Canvas sets from a hover answer: the path preview (allocate) or the orphan set (remove). */
// @spec CAP-13#5, CAP-13#7
export function hoverHighlightSets(v) {
  if (!v) return { preview: new Set(), orphans: new Set() };
  return v.action === 'remove' ? { preview: new Set(), orphans: new Set(v.orphans) } : { preview: new Set(v.path), orphans: new Set() };
}

/** `superseded` outcome for a coalesced / aborted / stale M3 answer (never displayed, CAP-13 §6.3); other errors rethrow. */
// @spec CAP-13#6.3, CAP-11#5.5
function supersededOr(e) {
  if (e?.stale) return { status: 'superseded', reason: 'stale' };
  if (e?.code === 'cancelled') return { status: 'superseded', reason: String(e.data?.reason ?? 'cancelled') };
  throw e;
}

/**
 * One canvas hover through the SDK: `{status: 'skipped', reason}` without a request when {@link hoverPlan} says so, else
 * `hoverDelta(id, {coalesce: 'hover', build, session, revision, mode})` → `{status: 'ok', result, view}`; a newer hover
 * (coalesced) or a newer revision (stale) gives `{status: 'superseded', reason}`.
 */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#7, CAP-11#5.3
export async function fetchHoverDelta(client, ctx, id, plan) {
  if (!plan?.call) return { status: 'skipped', reason: plan?.reason ?? 'not_in_state' };
  try {
    const result = await client.hoverDelta(id, hoverDeltaParams(ctx.build, ctx.session, ctx.mode ?? 0));
    return { status: 'ok', result, view: hoverDeltaView(result) };
  } catch (e) { return supersededOr(e); }
}

/** Node Power stat selectors offered by the heatmap panel (CAP-09 selectors; `Minion.<key>` selects the minion actor). */
export const HEAT_STATS = ['AllDPS', 'IL', 'FullDPS', 'TotalEHP', 'Life', 'EnergyShield', 'offence/defence', 'Minion.CombinedDPS'];
/** Number of steps of the monotone heatmap colour ramp (`--heat-0` … `--heat-7`). */
export const HEAT_STEPS = 8;

/** Default heatmap controls (CAP-13 §4 `ViewState.heatmap`). */
// @spec CAP-13#4, CAP-13#5
export function defaultHeat() {
  return { stat: 'AllDPS', max_depth: 3, per_point: false, allocated: false, clampP95: false, overlay: true };
}

/** Which sweep feeds the heatmap panel: `heatmap` (rows + colour scale) when advertised, else `nodepower` (rows only), else null. */
// @spec CAP-13#5, CAP-13#6.7
export function sweepMethod(caps) {
  if (featureState(caps, 'heatmap').state === 'ready') return 'heatmap';
  if (featureState(caps, 'nodepower').state === 'ready') return 'nodepower';
  return null;
}

/** CAP-09 sweep spec from the controls and the tab's read params; `max_depth` null / non-integer is omitted; `path: true` asks for path_steps. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export function sweepSpec(ctl, build, sess) {
  const spec = { stat: String(ctl?.stat || 'AllDPS'), per_point: !!ctl?.per_point, allocated: !!ctl?.allocated, path: true, ...sessionReadParams(build, sess) };
  if (Number.isInteger(ctl?.max_depth) && ctl.max_depth >= 0) spec.max_depth = ctl.max_depth;
  return spec;
}

/** Row field the colour binds to: the SDK's `scale.field` (`value` | `perPoint`), else the per-point toggle's field. */
// @spec CAP-13#6.2
export function heatField(scale, perPoint = false) {
  if (scale?.field === 'value' || scale?.field === 'perPoint') return scale.field;
  return perPoint ? 'perPoint' : 'value';
}

/**
 * Monotone colour step (0 … HEAT_STEPS − 1) of `x` on `[scale.min, scale.max]` — or `[scale.min, scale.p95]` with the
 * p95 clamp — from the SDK response (CAP-13 §6.2); −1 (grey) for null / non-finite values or a missing scale. Presentation
 * only: nothing is re-ranked, normalised per point or summed.
 */
// @spec CAP-13#6.2
export function heatRampIndex(x, scale, clampP95 = false) {
  if (typeof x !== 'number' || !Number.isFinite(x) || !scale || typeof scale !== 'object') return -1;
  const lo = scale.min;
  const hi = clampP95 && typeof scale.p95 === 'number' ? scale.p95 : scale.max;
  if (typeof lo !== 'number' || typeof hi !== 'number') return -1;
  if (x <= lo) return 0;
  if (x >= hi) return HEAT_STEPS - 1;
  const step = Math.floor(((x - lo) / (hi - lo)) * HEAT_STEPS);
  return step >= HEAT_STEPS ? HEAT_STEPS - 1 : step;
}

/** Node id → colour step for every row, bound to `row[heatField(scale)]`; response order kept, nothing re-ranked. */
// @spec CAP-13#5, CAP-13#6.2
export function heatColorMap(rows, scale, perPoint = false, clampP95 = false) {
  const field = heatField(scale, perPoint);
  const out = new Map();
  for (const r of Array.isArray(rows) ? rows : []) {
    const id = normNodeId(r?.id ?? r?.node);
    if (id !== null) out.set(id, heatRampIndex(r?.[field], scale, clampP95));
  }
  return out;
}

/** Legend stops of the SDK `scale` (`min`, `p50`, `p95`, `max`), each a binding at `scale.<key>`. */
// @spec CAP-13#5, CAP-13#6.2
export function heatLegend(scale, stat) {
  if (!scale || typeof scale !== 'object') return [];
  const prec = statPrec(stat);
  return ['min', 'p50', 'p95', 'max'].filter((k) => k in scale).map((k) => ({ key: k, ...bindValue(`scale.${k}`, scale[k], prec) }));
}

/** Streamed `progress.partial_rows` appended in arrival order (a repeated id replaces its row); never sorted or ranked. */
// @spec CAP-13#6.3, CAP-11#5.3
export function mergePartialRows(rows, progress) {
  const add = Array.isArray(progress?.partial_rows) ? progress.partial_rows : [];
  if (!add.length) return Array.isArray(rows) ? rows : [];
  const ids = new Set(add.map((r) => r?.id));
  return [...(Array.isArray(rows) ? rows : []).filter((r) => !ids.has(r?.id)), ...add];
}

/** `progress {done, total}` → `{done, total, text}` (text via fmtNum; the bar is a native `<progress max=total value=done>`). */
// @spec CAP-13#6.2, CAP-13#6.3
export function progressView(p) {
  if (!p || typeof p !== 'object') return null;
  return { done: p.done ?? null, total: p.total ?? null, text: `${fmtNum(p.done)} / ${fmtNum(p.total)}` };
}

/**
 * Power Report rows verbatim in the given (engine) order: `{id, name, type, alloc, rank, dist, value, perPoint, pathValue,
 * offence, defence, path, steps}` with bindings at `<base>.i.*` and `path_steps` at `<base>.i.path_steps.j.{value, cumulative}`.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-09#5
export function powerRowsView(rows, stat, base = 'rows') {
  const prec = statPrec(stat);
  return (Array.isArray(rows) ? rows : []).map((r, i) => {
    const f = `${base}.${i}`;
    const opt = (k, p) => (r && typeof r === 'object' && k in r ? bindValue(`${f}.${k}`, r[k], p) : null);
    return {
      id: normNodeId(r?.id ?? r?.node), name: String(r?.name ?? ''), type: String(r?.type ?? ''), alloc: r?.alloc === true,
      rank: bindValue(`${f}.rank`, r?.rank ?? null, 0), dist: bindValue(`${f}.dist`, r?.dist ?? null, 0),
      value: bindValue(`${f}.value`, r?.value ?? null, prec), perPoint: bindValue(`${f}.perPoint`, r?.perPoint ?? null, prec),
      pathValue: bindValue(`${f}.pathValue`, r?.pathValue ?? null, prec), offence: opt('offence', 2), defence: opt('defence', 2),
      path: (Array.isArray(r?.path) ? r.path : []).map(normNodeId).filter((x) => x !== null),
      steps: (Array.isArray(r?.path_steps) ? r.path_steps : []).map((s, j) => ({
        id: normNodeId(s?.id), name: String(s?.name ?? ''), dist: bindValue(`${f}.path_steps.${j}.dist`, s?.dist ?? null, 0),
        value: bindValue(`${f}.path_steps.${j}.value`, s?.value ?? null, prec), cumulative: bindValue(`${f}.path_steps.${j}.cumulative`, s?.cumulative ?? null, prec),
      })),
    };
  });
}

/** Power Report of a `heatmap` / `nodepower` result (rows in the engine's rank order). */
// @spec CAP-13#5, CAP-13#6.2
export function powerReportRows(result) { return powerRowsView(result?.rows, result?.stat); }

/** Node ids a Power Report row highlights on the canvas: its `path` (the node and the steps to it), else the node alone. */
// @spec CAP-13#5
export function powerPathIds(row) {
  if (row?.path?.length) return [...row.path];
  return row?.id !== null && row?.id !== undefined ? [row.id] : [];
}

/**
 * Run a streamed M3 call: `start(onProgress)` returns the SDK promise. Partial rows accumulate in arrival order and are
 * reported through `onUpdate({rows, progress})`; the final answer replaces them. → `{status: 'done', result, rows}`, or
 * `{status: 'cancelled' | 'stale', rows}` keeping the partial rows (CAP-13 §6.3, §7).
 */
// @spec CAP-13#6.3, CAP-13#7, CAP-11#5.3
export async function runStreamed(start, onUpdate) {
  let rows = [];
  let progress = null;
  try {
    const result = await start((p) => {
      rows = mergePartialRows(rows, p);
      progress = progressView(p);
      if (onUpdate) onUpdate({ rows, progress });
    });
    return { status: 'done', result, rows: Array.isArray(result?.rows) ? result.rows : [], progress };
  } catch (e) {
    if (e?.stale) return { status: 'stale', rows, progress };
    if (e?.code === 'cancelled') return { status: 'cancelled', rows, progress, reason: String(e.data?.reason ?? 'cancelled') };
    throw e;
  }
}

/** `heatmap` / `nodepower` through {@link runStreamed} with an AbortSignal (Cancel button) and streamed progress. */
// @spec CAP-13#5, CAP-13#6.3, CAP-11#5.3
export function runSweep(client, method, spec, { signal, onUpdate } = {}) {
  return runStreamed((onProgress) => (method === 'nodepower' ? client.nodepower(spec, { signal, onProgress }) : client.heatmap(spec, { signal, onProgress })), onUpdate);
}

/** Swap tester kinds: `[kind, label]` (CAP-09 §9 upgrade kinds the panel drives). */
export const SWAP_KINDS = [['item', 'Item (paste rare / unique text)'], ['rune', 'Rune / soul core'], ['anoint', 'Anoint'], ['support', 'Support gem']];
/** Stats the upgrade ranker can rank by (CAP-09 selectors). */
export const UPGRADE_STATS = ['CombinedDPS', 'FullDPS', 'TotalEHP', 'Life', 'EnergyShield', 'IL', 'AllDPS'];

/** Candidates from the paste box: item texts split on PoE2 `Item Class:` headers or blank lines; other kinds one name per line. */
// @spec CAP-13#5
export function parseCandidates(kind, text) {
  const t = String(text ?? '').replace(/\r\n?/g, '\n');
  return kind === 'item' ? splitItemCandidates(t) : t.split('\n').map((x) => x.trim()).filter(Boolean);
}

/** CAP-09 edits that swap in one candidate: `replace_item` / `replace_rune` / `grant_passive` / `add_support`. */
// @spec CAP-13#5, CAP-09#4
export function swapEdits(kind, cand, o = {}) {
  if (kind === 'item') return [makeEdit('replace_item', { slot: o.slot || 'Helmet', item: cand })];
  if (kind === 'rune') return [makeEdit('replace_rune', { slot: o.slot || 'Helmet', index: Number.isInteger(o.index) ? o.index : 1, rune: cand })];
  if (kind === 'anoint') return [makeEdit('grant_passive', { notable: cand })];
  if (kind === 'support') return [makeEdit('add_support', { group: o.group, gem: cand })];
  return [];
}

/** `upgrade` candidates: item / rune texts as given; anoint / support overlays `{label, edits}`, or undefined (server-enumerated). */
// @spec CAP-13#5, CAP-09#9
export function upgradeCandidates(kind, list, o = {}) {
  const l = Array.isArray(list) ? list : [];
  if (kind === 'item' || kind === 'rune') return [...l];
  return l.length ? l.map((c) => ({ label: c, edits: swapEdits(kind, c, o) })) : undefined;
}

/** `upgrade` spec: `{kind, stat, slot?, index?, group?}` plus the tab's read params. */
// @spec CAP-13#5, CAP-13#6.4, CAP-09#9
export function upgradeSpec(kind, o, build, sess) {
  const s = { kind, stat: String(o?.stat || 'CombinedDPS'), ...sessionReadParams(build, sess) };
  if (kind === 'item' || kind === 'rune') s.slot = o?.slot || 'Helmet';
  if (kind === 'rune') s.index = Number.isInteger(o?.index) ? o.index : 1;
  if (kind === 'support' && o?.group !== undefined && o?.group !== null) s.group = o.group;
  return s;
}

/**
 * Upgrade ranking rows verbatim in the engine's order: `{id, label, rank, value, deltas, scorecard, flags, edits,
 * requirementsFailed}`; `value` / `rank` / scorecard / flag bindings resolve against the result at `<base>.i.*`.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-09#9
export function upgradeRowsView(rows, stat, base = 'rows') {
  return (Array.isArray(rows) ? rows : []).map((r, i) => {
    const f = `${base}.${i}`;
    return {
      id: String(r?.id ?? i), label: String(r?.label ?? ''), rank: bindValue(`${f}.rank`, r?.rank ?? null, 0),
      value: bindValue(`${f}.value`, r?.value ?? null, statPrec(stat)), deltas: deltaCells(r),
      scorecard: scorecardView(r?.scorecard, `${f}.scorecard`), flags: redFlagView(r?.red_flags, `${f}.red_flags`),
      edits: Array.isArray(r?.edits) ? r.edits : [], requirementsFailed: Array.isArray(r?.requirements_failed) ? r.requirements_failed.map(String) : [],
    };
  });
}

/** `upgrade` through {@link runStreamed} with an AbortSignal and streamed progress. */
// @spec CAP-13#5, CAP-13#6.3, CAP-09#9
export function runUpgrade(client, candidates, spec, { signal, onUpdate } = {}) {
  return runStreamed((onProgress) => client.upgrade(candidates, spec, { signal, onProgress }), onUpdate);
}

/** Swap preview: `hoverDelta(edits, {coalesce: 'swap', …read params})` → `{status: 'ok', result, view}` or `superseded`. */
// @spec CAP-13#5, CAP-13#6.3, CAP-11#5.3
export async function previewSwap(client, ctx, edits) {
  try {
    const result = await client.hoverDelta(edits, { coalesce: 'swap', ...sessionReadParams(ctx.build, ctx.session) });
    return { status: 'ok', result, view: hoverDeltaView(result) };
  } catch (e) { return supersededOr(e); }
}

/** True when the UI can subscribe to `snapshot_changed`: `subscribe` advertised and the WebSocket transport in use. */
// @spec CAP-13#6.4, CAP-13#6.7
export function shouldSubscribe(client) {
  return !!client && client.transport === 'ws' && subscribeState(client.caps).state === 'ready';
}

/** Subscribe to `snapshot_changed` for every build (`onChange(notification)`); null when not available. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function subscribeChanges(client, onChange) {
  if (!shouldSubscribe(client)) return null;
  return client.subscribe({ events: ['snapshot_changed'] }, onChange);
}

/**
 * True when a `snapshot_changed` notification is another client's committed change to this tab's build: same
 * `build_id`, not an uncommitted edit-session notification (`n.session == null`), a Snapshot this UI did not publish
 * itself (`own`), and not the tab's own session commit (CAP-13 §6.4).
 */
// @spec CAP-13#6.4
export function foreignChange(n, tab, own) {
  if (!n || !tab || n.build_id !== tab.build_id || n.snapshot_id === undefined || n.snapshot_id === null) return false;
  if (n.session != null) return false;
  if (own?.has?.(n.snapshot_id)) return false;
  return tab.session?.committed?.snapshot_id !== n.snapshot_id;
}

/** Banner model for a tab whose build changed elsewhere: offers a new session on the latest Snapshot; never merges. */
// @spec CAP-13#6.4
export function elsewhereBanner(tab) {
  const e = tab?.elsewhere;
  if (!e) return null;
  const sess = tab.session ? { id: tab.session.id, revision: tab.session.revision } : null;
  return { snapshot_id: e.snapshot_id, cause: String(e.cause ?? ''), session: sess,
    action: sess ? 'Open new session on latest snapshot' : 'Reload latest snapshot' };
}

// ---------------------------------------------------------------------------
// M4 · corpus browser, export round-trip, PoE2 clipboard items, transport / WASM status (pure; zero game math)
// ---------------------------------------------------------------------------

/** CAP-12 §6.1 corpus manifest schema the browser accepts. */
export const CORPUS_SCHEMA = 'pob2-corpus/1';

/** Validate a picked `corpus.json`: `{ok, errors}`; only the schema major and an `entries` array are required. */
// @spec CAP-13#5, CAP-12#6.1
export function validateManifest(m) {
  const errors = [];
  if (!m || typeof m !== 'object' || Array.isArray(m)) errors.push({ path: '$', message: 'manifest must be a JSON object' });
  else {
    if (!/^pob2-corpus\/1(\.\d+)*$/.test(String(m.schema ?? ''))) {
      errors.push({ path: '$.schema', message: `expected ${CORPUS_SCHEMA}, got ${JSON.stringify(m.schema ?? null)}` });
    }
    if (!Array.isArray(m.entries)) errors.push({ path: '$.entries', message: 'missing entries array' });
  }
  return { ok: errors.length === 0, errors };
}

/**
 * Corpus rows: server fixtures (`GET /fixtures`, loadable) merged by id with a picked manifest's entries (archetype tags,
 * gating phase, expected facts, coverage reason). Manifest-only entries are listed but not loadable. Order: server
 * order, then manifest-only entries in manifest order.
 */
// @spec CAP-13#5, CAP-13#6.7, CAP-12#6.1
export function mergeCorpus(fixtures, manifest) {
  const man = new Map((Array.isArray(manifest?.entries) ? manifest.entries : []).filter((e) => e && typeof e.id === 'string').map((e) => [e.id, e]));
  const row = (f, m) => {
    const src = { ...(m ?? {}), ...(f ?? {}) };
    const id = String(src.id ?? src.path ?? '');
    const tags = Array.isArray(src.archetype_tags) ? src.archetype_tags.map(String) : [];
    const gp = src.gating_phase ?? m?.gating_phase;
    return {
      id, label: String(f?.label ?? m?.label ?? id), format: String(f?.format ?? m?.format ?? m?.input?.format ?? ''),
      gating_phase: Number.isInteger(gp) ? gp : null, archetype_tags: tags, expected: src.expected && typeof src.expected === 'object' ? src.expected : null,
      coverage_reason: typeof src.coverage_reason === 'string' ? src.coverage_reason : '', tree_version: String(src.tree_version ?? src.expected?.tree_version ?? ''),
      loadable: !!f, entry: f ?? null,
    };
  };
  const out = (Array.isArray(fixtures) ? fixtures : []).filter((f) => f && typeof f === 'object').map((f) => row(f, man.get(f.id)));
  const seen = new Set(out.map((r) => r.id));
  for (const [id, m] of man) if (!seen.has(id)) out.push(row(null, m));
  return out;
}

/** Sorted unique archetype tags across corpus rows (for the archetype filter). */
// @spec CAP-13#6.7
export function corpusArchetypes(rows) {
  return [...new Set((rows ?? []).flatMap((r) => r.archetype_tags ?? []))].sort();
}

/** Filter corpus rows by `{tag, phase, text, gate}`: archetype tag, gating phase, id/label substring, gate state. */
// @spec CAP-13#6.7
export function filterCorpus(rows, f = {}, report = null) {
  const text = String(f.text ?? '').toLowerCase();
  return (rows ?? []).filter((r) => (!f.tag || r.archetype_tags.includes(f.tag))
    && (f.phase === undefined || f.phase === null || f.phase === '' || String(r.gating_phase) === String(f.phase))
    && (!text || r.id.toLowerCase().includes(text) || r.label.toLowerCase().includes(text))
    && (!f.gate || corpusGateStatus(report, r.id).state === f.gate));
}

/**
 * Phase-gate status of corpus entry `id` from a loaded ParityReport: `no_report`, `not_in_report`, `pass` (every metric
 * verdict passes) or `fail`, with verdict counts, the report phase and the failing metric paths. Counting only.
 */
// @spec CAP-13#5, CAP-13#6.7, CAP-12#12
export function corpusGateStatus(report, id) {
  if (!report || !Array.isArray(report.entries)) return { state: 'no_report', pass: 0, fail: 0, total: 0, phase: null, failing: [] };
  const phase = report.header?.phase ?? null;
  const entries = report.entries.filter((e, i) => entryRef(e, i).entry === id);
  if (!entries.length) return { state: 'not_in_report', pass: 0, fail: 0, total: 0, phase, failing: [] };
  const metrics = entries.flatMap((e) => (Array.isArray(e.metrics) ? e.metrics : []));
  const failing = metrics.filter((m) => !PASS_VERDICTS.has(String(m.verdict))).map((m) => String(m.path));
  const passing = metrics.filter((m) => PASS_VERDICTS.has(String(m.verdict))).length;
  return { state: failing.length ? 'fail' : 'pass', pass: passing, fail: failing.length, total: metrics.length, phase, failing };
}

/** Metric verdicts that count as passing in a ParityReport (anything else fails the gate, CAP-12 §8). */
export const PASS_VERDICTS = new Set(['pass', 'ok', 'green', 'registered', 'known_divergence']);

/** Gate-status badge model: `{text, kind}`. */
// @spec CAP-13#6.7
export function gateBadge(st) {
  if (st.state === 'pass') return { text: `gate pass · ${st.pass}/${st.total} metrics`, kind: 'ok' };
  if (st.state === 'fail') return { text: `gate FAIL · ${st.fail} of ${st.total} metrics`, kind: 'bad' };
  if (st.state === 'not_in_report') return { text: 'not in report', kind: 'warn' };
  return { text: 'no parity report', kind: 'info' };
}

/** Export formats advertised by `caps` (mirrors `Pob2Client#exportFormats`): `export_formats`, else xml + code with feature `export`. */
// @spec CAP-13#6.7, CAP-11#5.2
export function advertisedExportFormats(caps) {
  const f = caps?.export_formats;
  if (Array.isArray(f) && f.length) return f.filter((x) => typeof x === 'string');
  return Array.isArray(caps?.features) && caps.features.includes('export') ? ['xml', 'code'] : [];
}

/** Format selector rows `{format, label, available}`: every known format, unadvertised ones shown disabled. */
// @spec CAP-13#6.7
export function exportFormatOptions(caps) {
  const adv = advertisedExportFormats(caps);
  const known = EXPORT_FORMATS.map(([format, label]) => ({ format, label, available: adv.includes(format) }));
  for (const f of adv) if (!known.some((k) => k.format === f)) known.push({ format: f, label: f, available: true });
  return known;
}

/**
 * Round-trip result view: verdict, counts and the comparison rows (mismatches first, then matches in engine order);
 * each value is the raw SDK field, formatted by fmtNum only (no differences are computed).
 */
// @spec CAP-13#6.2, CAP-13#6.7, CAP-13#10.4
export function roundTripView(rt) {
  const cmp = rt?.comparison ?? { ok: false, total: 0, matched: 0, rows: [] };
  const cellOf = (v) => (v === undefined ? { text: 'absent', title: '' } : typeof v === 'number' ? { text: fmtNum(v, 2), title: fullNum(v) } : { text: v === null ? '—' : String(v), title: '' });
  const rows = cmp.rows.map((r) => ({ path: r.path, match: r.match, missing: r.missing ?? '', original: cellOf(r.original), reimported: cellOf(r.reimported), rawOriginal: r.original, rawReimported: r.reimported }));
  return {
    ok: !!cmp.ok, total: cmp.total, matched: cmp.matched, mismatched: rows.filter((r) => !r.match),
    rows: [...rows.filter((r) => !r.match), ...rows.filter((r) => r.match)],
    format: rt?.format ?? '', member: rt?.member ?? '', loaded: rt?.loaded?.build_id ?? '', kept: !!rt?.kept,
  };
}

/** `roundTrip` through the SDK for the committed build (`revision` null) or a session revision. */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-13#10.4
export function runRoundTrip(client, format, build, sess, revision, o = {}) {
  const p = { format, build, keep: !!o.keep };
  if (sess && revision !== null && revision !== undefined) { p.session = sess.id; p.revision = revision; }
  return client.roundTrip(p);
}

/** PoE2 `Item Class:` → equipment slot hint for `replace_item` (the user can always override it). */
export const CLIPBOARD_SLOTS = Object.freeze({
  helmets: 'Helmet', 'body armours': 'Body Armour', gloves: 'Gloves', boots: 'Boots', belts: 'Belt', amulets: 'Amulet', rings: 'Ring 1',
  shields: 'Weapon 2', foci: 'Weapon 2', quivers: 'Weapon 2', bucklers: 'Weapon 2',
  wands: 'Weapon 1', staves: 'Weapon 1', 'quarterstaves': 'Weapon 1', sceptres: 'Weapon 1', bows: 'Weapon 1', crossbows: 'Weapon 1',
  'one hand maces': 'Weapon 1', 'two hand maces': 'Weapon 1', spears: 'Weapon 1', flails: 'Weapon 1', daggers: 'Weapon 1', claws: 'Weapon 1',
  'one hand swords': 'Weapon 1', 'two hand swords': 'Weapon 1', 'one hand axes': 'Weapon 1', 'two hand axes': 'Weapon 1', talismans: 'Weapon 1',
  'life flasks': 'Flask 1', 'mana flasks': 'Flask 2', charms: 'Charm 1',
});

/**
 * Read the header of a pasted PoE2 in-game item (Ctrl+C or Ctrl+Alt+C): `{clipboard, advanced, itemClass, rarity, name,
 * base, slot, lines}`. `slot` is a hint from `Item Class:` (null when unknown). The text itself is sent to the engine
 * unchanged; this only labels it.
 */
// @spec CAP-13#5, CAP-02#7
export function parseClipboardItem(text) {
  const lines = String(text ?? '').replace(/\r\n?/g, '\n').split('\n').map((l) => l.trim());
  const cls = /^Item Class:\s*(.+)$/i.exec(lines[0] ?? '');
  const ri = lines.findIndex((l) => /^Rarity:\s*/i.test(l));
  const rarity = ri >= 0 ? lines[ri].replace(/^Rarity:\s*/i, '') : null;
  const head = ri >= 0 ? lines.slice(ri + 1) : lines;
  const block = head.slice(0, head.indexOf('--------') >= 0 ? head.indexOf('--------') : head.length).filter(Boolean);
  const itemClass = cls ? cls[1].trim() : null;
  return {
    clipboard: !!cls || ri >= 0, advanced: lines.some((l) => /^\{.*\}$/.test(l)), itemClass, rarity,
    name: block[0] ?? null, base: block.length > 1 ? block[block.length - 1] : (block[0] ?? null),
    slot: itemClass ? CLIPBOARD_SLOTS[itemClass.toLowerCase()] ?? null : null, lines: lines.filter(Boolean).length,
  };
}

/**
 * Split pasted item text into candidates: on each `Item Class:` header when the paste holds PoE2 clipboard items (they
 * contain no blank lines), else on blank lines as before. Each candidate text is kept verbatim (trimmed).
 */
// @spec CAP-13#5, CAP-02#7
export function splitItemCandidates(text) {
  const t = String(text ?? '').replace(/\r\n?/g, '\n');
  const heads = [...t.matchAll(/^Item Class:/gim)].map((m) => m.index);
  if (heads.length > 1 || (heads.length === 1 && heads[0] === t.search(/\S/))) {
    return heads.map((s, i) => t.slice(s, heads[i + 1] ?? t.length).trim()).filter(Boolean);
  }
  return t.split(/\n[ \t]*\n/).map((x) => x.trim()).filter(Boolean);
}

/** Display label of a pasted item: its name line (after `Rarity:` for clipboard text, else the second line). */
// @spec CAP-13#5
export function itemCandidateLabel(text) {
  const info = parseClipboardItem(text);
  if (info.clipboard && info.name) return info.name;
  const lines = String(text ?? '').split('\n').map((l) => l.trim()).filter(Boolean);
  return lines[1] ?? lines[0] ?? '';
}

/** Launch transport from fragment params: `transport=ws` / `transport=wasm`, else `http`. */
// @spec CAP-13#5, CAP-13#6.6
export function launchTransport(params) {
  const t = params?.get?.('transport');
  return t === 'ws' || t === 'wasm' ? t : 'http';
}

/**
 * Connection-bar transport model: active transport, the server-reported transport, pack hash and tree versions from
 * `capabilities`, and WASM readiness `{state: 'ready' | 'unavailable', reason, threads}` from the environment
 * (`hasWasm`: WebAssembly present, `engine`: an in-page engine handle with `call()`, `isolated`: crossOriginIsolated).
 */
// @spec CAP-13#4, CAP-13#6.6, CAP-11#5.4
export function transportStatus(caps, transport, env = {}) {
  const wasm = !env.hasWasm ? { state: 'unavailable', reason: 'WebAssembly is not available in this browser' }
    : !(env.engine && typeof env.engine.call === 'function') ? { state: 'unavailable', reason: 'no in-page engine loaded (start with `pob2 ui --wasm`)' }
      : { state: 'ready', reason: '' };
  wasm.threads = env.isolated ? 'multi-threaded (cross-origin isolated)' : 'single-threaded (page is not cross-origin isolated)';
  return {
    transport: transport ?? 'http', server: caps?.transport ?? '', pack_hash: caps?.pack_hash ?? '',
    tree_versions: Array.isArray(caps?.tree_versions) ? caps.tree_versions.map(String) : [], wasm,
    label: transport === 'wasm' ? 'wasm · in-page engine' : transport === 'ws' ? 'loopback-ws' : 'loopback-http',
  };
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Phase 10 · pure helpers (PoE2 Realism, Encyclopedia, Build Authoring, Combo/APL & Optimizer; zero game math)
// ---------------------------------------------------------------------------

export const REALISM_SCENARIOS_UI = Object.freeze([
  ['single-boss', 'Single Boss'],
  ['boss-adds', 'Boss + Adds'],
  ['pack-clear', 'Pack Clear'],
]);
export const REALISM_SLAM_INTERVALS = Object.freeze([4, 6]);
export const REALISM_RED_FLAG_LABELS = Object.freeze({
  resource_deficit: 'resource deficit',
  oneshot_vulnerable: 'one-shot vulnerable',
  es_recharge_interrupted: 'ES recharge interrupted',
  dot_collapse: 'DoT collapse',
});
export const ENCYCLOPEDIA_STATUS_FILTERS = Object.freeze([
  ['', 'all'],
  ['live', 'live'],
  ['redesigned', 'redesigned'],
  ['1.0', '1.0'],
  ['poe1-only', 'poe1-only'],
]);
export const ENCYCLOPEDIA_CATEGORIES = Object.freeze(['', 'defences', 'ailments', 'resources', 'items', 'skills', 'damage', 'mechanics']);
export const AUTHORING_SLOTS = Object.freeze([
  'Weapon 1', 'Weapon 2', 'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Belt', 'Amulet', 'Ring 1', 'Ring 2', 'Flask 1', 'Flask 2', 'Charm 1',
]);
export const OPTIMIZER_STATS = Object.freeze(['CombinedDPS', 'FullDPS', 'TotalEHP', 'Life', 'EnergyShield']);

/** Wire params for `client.realism(...)` from panel controls and active build / edit session. */
// @spec CAP-13#5, CAP-08#6.11
export function realismParams(ctl, build, sess) {
  const scenario = REALISM_SCENARIOS_UI.some(([k]) => k === ctl?.scenario) ? ctl.scenario : 'single-boss';
  const slam = REALISM_SLAM_INTERVALS.includes(ctl?.slam_interval) ? ctl.slam_interval : 4;
  return { ...sessionReadParams(build, sess), scenario, slam_interval: slam };
}

/** Format a single Realism engine field verbatim with `bindValue` (zero arithmetic). */
// @spec CAP-13#6.2, CAP-08#6.11
function bindRealism(field, v, prec = 2) {
  return bindValue(field, v === undefined ? null : v, prec);
}

/**
 * Presentation model for the 4-Profile Survival Matrix (CAP-08 §6.11).
 * Every displayed number is an SDK response leaf bound verbatim via `bindValue`.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismSurvivalView(res) {
  const sv = res?.survival ?? {};
  const rf = sv.red_flash_slam ?? {};
  const ps = sv.pack_swarm ?? {};
  const sd = sv.sustained_dot ?? {};
  const pb = sv.pinnacle_boss_cycle ?? {};
  const dmgTypes = ['physical', 'fire', 'cold', 'lightning', 'chaos'];
  const dotChannels = [
    ['ele_ground', 'Ele Ground (1x)'],
    ['non_poison_chaos', 'Non-Poison Chaos (2x ES)'],
    ['poison', 'Poison (100% ES Bypass)'],
    ['bleed_standard', 'Bleed Standard (1x)'],
    ['bleed_aggravated', 'Bleed Aggravated (2x)'],
  ];
  const hasWard = typeof ps.ward_recovery_per_sec === 'number' && ps.ward_recovery_per_sec > 0;
  const oneShotRisk = typeof rf.one_shot_risk === 'number'
    ? rf.one_shot_risk > 0
    : Boolean(rf.one_shot_risk) && rf.one_shot_risk !== 0;
  const rollerCoasterRisk = typeof ps.swarm_roller_coaster_risk === 'number'
    ? ps.swarm_roller_coaster_risk >= 1.0
    : ps.swarm_roller_coaster_risk === true;
  return {
    redFlashSlam: {
      oneShotRisk,
      oneShotRiskProb: bindRealism('survival.red_flash_slam.one_shot_risk', typeof rf.one_shot_risk === 'number' ? rf.one_shot_risk : null, 2),
      weakestType: String(rf.weakest_type ?? ''),
      weakestGuaranteed: bindRealism('survival.red_flash_slam.weakest_guaranteed_max_hit', rf.weakest_guaranteed_max_hit, 1),
      benchmarkSlam: bindRealism('survival.red_flash_slam.benchmark_slam_raw', rf.benchmark_slam_raw, 1),
      margin: bindRealism('survival.red_flash_slam.red_flash_margin', rf.red_flash_margin, 2),
      types: dmgTypes.map((t) => ({
        type: t,
        weakest: String(rf.weakest_type ?? '').toLowerCase() === t,
        guaranteed: bindRealism(`survival.red_flash_slam.guaranteed_max_hit.${t}`, rf.guaranteed_max_hit?.[t], 1),
        deflected: bindRealism(`survival.red_flash_slam.deflected_max_hit.${t}`, rf.deflected_max_hit?.[t], 1),
      })),
    },
    packSwarm: {
      esRechargeActive: ps.es_recharge_active_in_swarm === true,
      esStatus: ps.es_recharge_active_in_swarm === true
        ? { text: 'ES Recharge Active', kind: 'ok' }
        : { text: 'ES Recharge Interrupted', kind: 'warn' },
      wardBadge: hasWard
        ? { text: 'Runic Ward Active', kind: 'ok' }
        : { text: 'No Runic Ward', kind: 'info' },
      rollerCoasterRisk,
      rollerCoasterRatio: bindRealism('survival.pack_swarm.swarm_roller_coaster_risk', typeof ps.swarm_roller_coaster_risk === 'number' ? ps.swarm_roller_coaster_risk : null, 2),
      landedHitsPerSec: bindRealism('survival.pack_swarm.landed_hits_per_sec', ps.landed_hits_per_sec, 2),
      dtDamagingHit: bindRealism('survival.pack_swarm.dt_damaging_hit_s', ps.dt_damaging_hit_s, 2),
      esRechargeEffective: bindRealism('survival.pack_swarm.es_recharge_effective_per_sec', ps.es_recharge_effective_per_sec, 1),
      wardRecovery: bindRealism('survival.pack_swarm.ward_recovery_per_sec', ps.ward_recovery_per_sec, 1),
      incomingDps: bindRealism('survival.pack_swarm.swarm_incoming_dps', ps.swarm_incoming_dps, 1),
      activeRecovery: bindRealism('survival.pack_swarm.swarm_active_recovery', ps.swarm_active_recovery, 1),
      netSustain: bindRealism('survival.pack_swarm.swarm_net_sustain', ps.swarm_net_sustain, 1),
      timeToDie: bindRealism('survival.pack_swarm.swarm_time_to_die_s', ps.swarm_time_to_die_s, 2),
      spike1s: bindRealism('survival.pack_swarm.spike_1s_damage', ps.spike_1s_damage, 1),
    },
    sustainedDot: {
      weakestChannel: String(sd.weakest_channel ?? ''),
      weakestTimeToDie: bindRealism('survival.sustained_dot.weakest_time_to_die_s', sd.weakest_time_to_die_s, 2),
      channels: dotChannels.map(([key, label]) => {
        const ch = sd[key] ?? {};
        return {
          key, label, weakest: String(sd.weakest_channel ?? '') === key,
          effectivePool: bindRealism(`survival.sustained_dot.${key}.effective_pool`, ch.effective_pool, 1),
          activeRecovery: bindRealism(`survival.sustained_dot.${key}.active_recovery_per_sec`, ch.active_recovery_per_sec, 1),
          takenMultiplier: bindRealism(`survival.sustained_dot.${key}.taken_multiplier`, ch.taken_multiplier, 2),
          maxSurvivableRaw: bindRealism(`survival.sustained_dot.${key}.max_survivable_raw_dps`, ch.max_survivable_raw_dps, 1),
          benchmarkTaken: bindRealism(`survival.sustained_dot.${key}.benchmark_taken_dps`, ch.benchmark_taken_dps, 1),
          timeToDie: bindRealism(`survival.sustained_dot.${key}.time_to_die_s`, ch.time_to_die_s, 2),
        };
      }),
    },
    pinnacleBossCycle: {
      stable: pb.boss_cycle_stable === true,
      esInterrupted: pb.es_recharge_interrupted_by_boss === true,
      slamInterval: bindRealism('survival.pinnacle_boss_cycle.slam_interval_s', pb.slam_interval_s, 1),
      slamRaw: bindRealism('survival.pinnacle_boss_cycle.slam_raw_damage', pb.slam_raw_damage, 1),
      recoveryTime: bindRealism('survival.pinnacle_boss_cycle.slam_recovery_time_s', pb.slam_recovery_time_s, 2),
      survivableSlams: bindRealism('survival.pinnacle_boss_cycle.survivable_slams_in_row', pb.survivable_slams_in_row, 0),
      lifeBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.life_before_slam2_pct', pb.life_before_slam2_pct, 1),
      esBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.es_before_slam2_pct', pb.es_before_slam2_pct, 1),
      wardBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.ward_before_slam2_pct', pb.ward_before_slam2_pct, 1),
    },
  };
}

/** Presentation model for TimeToOOM, SustainableDPS, and PoE2 0.5.5 Remnants (zero game math). */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismResourcesView(res) {
  const r = res?.resources ?? {};
  const rem = r.remnants ?? {};
  const noFlask = bindRealism('resources.time_to_oom_no_flask_s', r.time_to_oom_no_flask_s, 2);
  const withFlask = bindRealism('resources.time_to_oom_with_boss_flasks_s', r.time_to_oom_with_boss_flasks_s, 2);
  const oomBadge = r.unusable_skill === true
    ? { text: 'Skill unusable (cost > pool)', kind: 'bad' }
    : r.time_to_oom_no_flask_s === null || r.time_to_oom_no_flask_s === undefined
      ? { text: 'Sustainable (no OOM)', kind: 'ok' }
      : { text: `OOM in ${noFlask.text}s (no flask)`, kind: 'warn' };
  return {
    unusableSkill: r.unusable_skill === true,
    oomBadge,
    timeToOomNoFlask: noFlask,
    timeToOomWithFlasks: withFlask,
    peakDps: bindRealism('resources.peak_dps', r.peak_dps, 1),
    sustainableDps: bindRealism('resources.sustainable_dps', r.sustainable_dps, 1),
    manaDutyCycle: bindRealism('resources.mana_duty_cycle', r.mana_duty_cycle, 2),
    lifeDutyCycle: bindRealism('resources.life_duty_cycle', r.life_duty_cycle, 2),
    manaCost: bindRealism('resources.mana_cost_per_sec', r.mana_cost_per_sec, 2),
    manaRecovery: bindRealism('resources.mana_recovery_per_sec', r.mana_recovery_per_sec, 2),
    netManaRate: bindRealism('resources.net_mana_rate', r.net_mana_rate, 2),
    lifeCost: bindRealism('resources.life_cost_per_sec', r.life_cost_per_sec, 2),
    lifeRecovery: bindRealism('resources.life_recovery_per_sec', r.life_recovery_per_sec, 2),
    netLifeRate: bindRealism('resources.net_life_rate', r.net_life_rate, 2),
    manaFlaskSustained: bindRealism('resources.mana_flask_sustained_per_sec', r.mana_flask_sustained_per_sec, 1),
    lifeFlaskSustained: bindRealism('resources.life_flask_sustained_per_sec', r.life_flask_sustained_per_sec, 1),
    bossManaReserve: bindRealism('resources.boss_mana_flask_reserve', r.boss_mana_flask_reserve, 1),
    bossLifeReserve: bindRealism('resources.boss_life_flask_reserve', r.boss_life_flask_reserve, 1),
    remnants: {
      pickupEfficiency: bindRealism('resources.remnants.pickup_efficiency', rem.pickup_efficiency, 2),
      potencyMultiplier: bindRealism('resources.remnants.potency_multiplier', rem.potency_multiplier, 2),
      manaActive: rem.mana_remnants_active === true,
      manaGlobes: bindRealism('resources.remnants.mana_remnants_globes_per_sec', rem.mana_remnants_globes_per_sec, 2),
      manaRecovery: bindRealism('resources.remnants.mana_remnants_recovery_per_sec', rem.mana_remnants_recovery_per_sec, 1),
      lifeActive: rem.life_remnants_active === true,
      lifeGlobes: bindRealism('resources.remnants.life_remnants_globes_per_sec', rem.life_remnants_globes_per_sec, 2),
      lifeRecovery: bindRealism('resources.remnants.life_remnants_recovery_per_sec', rem.life_remnants_recovery_per_sec, 1),
      wardActive: rem.kalguur_ward_remnants_active === true,
      wardGlobes: bindRealism('resources.remnants.kalguur_globes_per_sec', rem.kalguur_globes_per_sec, 2),
      wardRecovery: bindRealism('resources.remnants.kalguur_ward_recovery_per_sec', rem.kalguur_ward_recovery_per_sec, 1),
      meditateActive: rem.meditate_es_overflow_active === true,
      manaOverflow: bindRealism('resources.remnants.mana_overflow_cap', rem.mana_overflow_cap, 1),
      lifeOverflow: bindRealism('resources.remnants.life_overflow_cap', rem.life_overflow_cap, 1),
      wardOverflow: bindRealism('resources.remnants.ward_overflow_cap', rem.ward_overflow_cap, 1),
      esOverflow: bindRealism('resources.remnants.es_overflow_cap', rem.es_overflow_cap, 1),
    },
  };
}

/** Presentation model for HitGeometry, Flammability, Light Stun & Poise Escalation (zero game math). */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismGeometryView(res) {
  const g = res?.geometry ?? {};
  const desc = g.geometry ?? {};
  const fl = g.flammability ?? {};
  const ls = g.light_stun ?? {};
  const shotgunMode = typeof desc.shotgun_mode === 'object' && desc.shotgun_mode
    ? String(desc.shotgun_mode.mode ?? JSON.stringify(desc.shotgun_mode))
    : String(desc.shotgun_mode ?? '');
  const poiseCycles = [
    ['freeze_cycle', 'Freeze'],
    ['electrocute_cycle', 'Electrocute'],
    ['pin_cycle', 'Pin'],
    ['heavy_stun_cycle', 'Heavy Stun'],
  ].map(([key, label]) => {
    const cyc = g[key] ?? {};
    return {
      key,
      label,
      perHit: bindRealism(`geometry.${key}.per_hit_buildup_pct`, cyc.per_hit_buildup_pct, 1),
      firstProcHits: bindRealism(`geometry.${key}.first_proc_hits`, cyc.first_proc_hits, 0),
      firstProcTime: bindRealism(`geometry.${key}.first_proc_time_s`, cyc.first_proc_time_s, 2),
      repeatCycleTime: bindRealism(`geometry.${key}.repeat_cycle_time_s`, cyc.repeat_cycle_time_s, 2),
      uptime: bindRealism(`geometry.${key}.steady_state_uptime`, cyc.steady_state_uptime, 2),
    };
  });
  return {
    scenario: typeof g.scenario === 'object' && g.scenario ? String(g.scenario.kind ?? res?.scenario ?? '') : String(g.scenario ?? res?.scenario ?? ''),
    shotgunMode,
    projCount: bindRealism('geometry.geometry.proj_count', desc.proj_count, 0),
    splitCount: bindRealism('geometry.geometry.split_count', desc.split_count, 0),
    forkCount: bindRealism('geometry.geometry.fork_count', desc.fork_count, 0),
    chainCount: bindRealism('geometry.geometry.chain_count', desc.chain_count, 0),
    aoeRadius: bindRealism('geometry.geometry.aoe_radius_m', desc.aoe_radius_m, 2),
    flameWallPassThrough: desc.flame_wall_pass_through === true,
    bellEchoActive: desc.bell_echo_active === true,
    hitsSingleBoss: bindRealism('geometry.hits_per_use_single_boss', g.hits_per_use_single_boss, 2),
    hitsPackClear: bindRealism('geometry.hits_per_use_pack_clear', g.hits_per_use_pack_clear, 2),
    hitsScenario: bindRealism('geometry.hits_per_use_scenario', g.hits_per_use_scenario, 2),
    baseCombinedDps: bindRealism('geometry.base_combined_dps', g.base_combined_dps, 1),
    singleBossDps: bindRealism('geometry.single_boss_dps', g.single_boss_dps, 1),
    packClearDps: bindRealism('geometry.pack_clear_dps', g.pack_clear_dps, 1),
    scenarioDps: bindRealism('geometry.scenario_dps', g.scenario_dps, 1),
    flammability: {
      perHit: bindRealism('geometry.flammability.per_hit_flammability_pct', fl.per_hit_flammability_pct, 2),
      window: bindRealism('geometry.flammability.rolling_window_s', fl.rolling_window_s, 1),
      hitsInWindow: bindRealism('geometry.flammability.hits_in_window', fl.hits_in_window, 1),
      steadyState: bindRealism('geometry.flammability.steady_state_flammability_pct', fl.steady_state_flammability_pct, 2),
      expectedHits: bindRealism('geometry.flammability.expected_hits_to_ignite', fl.expected_hits_to_ignite, 2),
      timeToIgnite: bindRealism('geometry.flammability.time_to_ignite_s', fl.time_to_ignite_s, 2),
      uptime: bindRealism('geometry.flammability.fight_window_ignite_uptime', fl.fight_window_ignite_uptime, 2),
      nonhitTime: bindRealism('geometry.flammability.nonhit_ignite_time_s', fl.nonhit_ignite_time_s, 2),
    },
    lightStun: {
      rawChance: bindRealism('geometry.light_stun.raw_chance_pct', ls.raw_chance_pct, 2),
      effectiveChance: bindRealism('geometry.light_stun.effective_chance_pct', ls.effective_chance_pct, 2),
      meleeBonus: ls.melee_bonus_applied === true,
      physicalBonus: ls.physical_bonus_applied === true,
      durationMs: bindRealism('geometry.light_stun.duration_ms', ls.duration_ms, 0),
    },
    poiseCycles,
    chillSlow: bindRealism('geometry.applied_chill_slow_pct', g.applied_chill_slow_pct, 1),
    shockMag: bindRealism('geometry.shock_magnitude_pct', g.shock_magnitude_pct, 1),
    shockUptime: bindRealism('geometry.shock_steady_uptime', g.shock_steady_uptime, 2),
    poisonTimeToMax: bindRealism('geometry.poison_time_to_max_stacks_s', g.poison_time_to_max_stacks_s, 2),
    bleedStripEs: bindRealism('geometry.bleed_time_to_strip_es_s', g.bleed_time_to_strip_es_s, 2),
  };
}

/** Realism Red Flags view reusing CAP-09 `redFlagsView` with Phase 10 labels. */
// @spec CAP-13#6.2, CAP-13#6.5, CAP-08#6.11
export function realismRedFlagsView(res) {
  return redFlagView(res?.red_flags).map((f) => ({
    ...f,
    label: REALISM_RED_FLAG_LABELS[f.code] ?? RED_FLAG_LABELS[f.code] ?? f.code,
  }));
}

/** Build params for `client.encyclopedia(...)` from the Encyclopedia panel filters. */
// @spec CAP-13#5, CAP-11#7.2
export function encyclopediaQueryParams(f = {}) {
  const p = {};
  const q = String(f.query ?? '').trim();
  const status = String(f.status ?? '').trim();
  const category = String(f.category ?? '').trim();
  if (q) p.query = q;
  if (status) p.status = status;
  if (category) p.category = category;
  if (!q && !status && !category) p.status = 'live';
  if (Number.isInteger(f.limit) && f.limit >= 0) p.limit = f.limit;
  return p;
}

/** Badge styling for PoE2 Encyclopedia entry status (`Live`, `Redesigned`, `Coming1_0`, `PoE1Only`, `Unconfirmed`). */
// @spec CAP-13#5
export function encyclopediaStatusBadge(status) {
  const s = String(status ?? '');
  if (s === 'Live') return { text: 'Live', kind: 'ok' };
  if (s === 'Redesigned') return { text: 'Redesigned', kind: 'info' };
  if (s === 'Coming1_0') return { text: '1.0', kind: 'warn' };
  if (s === 'PoE1Only') return { text: 'PoE1-Only', kind: 'bad' };
  return { text: s || 'Unconfirmed', kind: 'warn' };
}

/** Normalize an `encyclopedia` search response for rendering (verbatim fields & citations). */
// @spec CAP-13#5, CAP-11#7.2
export function encyclopediaHitsView(res) {
  const hits = Array.isArray(res?.results) ? res.results : [];
  return {
    patch: String(res?.patch ?? '0.5.5'),
    total: typeof res?.total === 'number' ? res.total : hits.length,
    rows: hits.map((e) => ({
      id: String(e?.id ?? ''),
      title: String(e?.title ?? e?.id ?? ''),
      category: String(e?.category ?? ''),
      status: String(e?.status ?? ''),
      badge: encyclopediaStatusBadge(e?.status),
      patch: String(e?.patch ?? res?.patch ?? '0.5.5'),
      matchKind: String(e?.match_kind ?? ''),
      summary: String(e?.summary ?? ''),
      engineStats: Array.isArray(e?.engine_stats) ? e.engine_stats.map(String) : [],
      citations: Array.isArray(e?.citations) ? e.citations.map(String) : [`[PoE2 ${String(e?.patch ?? res?.patch ?? '0.5.5')}]`],
    })),
  };
}

/** Normalize a `checkTrap` response for rendering (verbatim warnings, corrections, `[PoE2 0.5.5]` citations). */
// @spec CAP-13#5, CAP-11#7.2
export function trapCheckView(res) {
  const traps = Array.isArray(res?.traps) ? res.traps : [];
  return {
    ok: res?.ok === true && traps.length === 0,
    patch: String(res?.patch ?? '0.5.5'),
    query: String(res?.query ?? ''),
    traps: traps.map((t) => ({
      id: String(t?.id ?? ''),
      title: String(t?.title ?? t?.term ?? ''),
      term: String(t?.term ?? ''),
      status: String(t?.status ?? ''),
      badge: encyclopediaStatusBadge(t?.status),
      matched: String(t?.matched ?? ''),
      claim: t?.claim ? String(t.claim) : '',
      correction: String(t?.correction ?? t?.message ?? ''),
      engineStats: Array.isArray(t?.engine_stats) ? t.engine_stats.map(String) : [],
      citations: Array.isArray(t?.citations) && t.citations.length ? t.citations.map(String) : [`[PoE2 ${String(t?.patch ?? res?.patch ?? '0.5.5')}]`],
    })),
  };
}

/** Parse a config value string typed in the Build Authoring panel (`true`/`false`, finite number, or string). */
// @spec CAP-13#5
export function parseAuthoringConfigValue(raw) {
  if (typeof raw !== 'string') return raw;
  const s = raw.trim();
  if (s === 'true') return true;
  if (s === 'false') return false;
  if (/^-?\d+(?:\.\d+)?$/.test(s)) return Number(s);
  return s;
}

/**
 * Build one CAP-09 `Edit` object for the interactive Build Authoring panel.
 * Returns null when required input is empty or invalid.
 */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export function buildAuthoringEdit(kind, input = {}) {
  if (kind === 'item') {
    const item = String(input.item ?? '').trim();
    if (!item) return null;
    const detected = parseClipboardItem(item).slot;
    const slot = String((input.slotManual ? input.slot : detected || input.slot) ?? 'Helmet').trim() || 'Helmet';
    return makeEdit('replace_item', { slot, item });
  }
  if (kind === 'add_support') {
    const gem = String(input.gem ?? '').trim();
    if (!gem) return null;
    const group = Number(input.group);
    return makeEdit('add_support', Number.isInteger(group) && group >= 1 ? { group, gem } : { gem });
  }
  if (kind === 'set_gem') {
    const group = Number(input.group);
    if (!Number.isInteger(group) || group < 1) return null;
    const fields = { group };
    if (input.index !== undefined && input.index !== '' && Number.isInteger(Number(input.index)) && Number(input.index) >= 1) fields.index = Number(input.index);
    if (typeof input.gem === 'string' && input.gem.trim()) fields.gem = input.gem.trim();
    if (input.level !== undefined && input.level !== '' && Number.isInteger(Number(input.level))) fields.level = Number(input.level);
    if (input.quality !== undefined && input.quality !== '' && Number.isInteger(Number(input.quality))) fields.quality = Number(input.quality);
    if (typeof input.enabled === 'boolean') fields.enabled = input.enabled;
    return makeEdit('set_gem', fields);
  }
  if (kind === 'set_main') {
    const group = Number(input.group);
    if (!Number.isInteger(group) || group < 1) return null;
    return makeEdit('set_main', { group });
  }
  if (kind === 'custom_mod') {
    const text = String(input.text ?? '').trim();
    if (!text) return null;
    return makeEdit('add_custom_mod', { text });
  }
  if (kind === 'config') {
    const key = String(input.key ?? '').trim();
    if (!key) return null;
    return makeEdit('set_config', { [key]: parseAuthoringConfigValue(input.value) });
  }
  return null;
}

/** One-click export formats offered in the Build Authoring panel (`build`, `code`, `xml`) filtered by capabilities. */
// @spec CAP-13#6.4, CAP-13#6.7
export function authoringExportFormats(caps) {
  const adv = advertisedExportFormats(caps);
  const preferred = ['build', 'code', 'xml'];
  return preferred.filter((f) => adv.includes(f));
}

/** Sub-capability gates for the Combo / APL & Optimizer panel (`combo` and `optimize` independently). */
// @spec CAP-13#6.7
export function comboMethodState(caps) { return panelState({ id: 'combo', feature: null, methods: ['combo'] }, caps); }
// @spec CAP-13#6.7
export function optimizeMethodState(caps) { return panelState({ id: 'optimize', feature: null, methods: ['optimize'] }, caps); }

/** Presentation model for `combo` results: Producer → Consumer graph & per-skill attribution verbatim (zero math). */
// @spec CAP-13#5, CAP-13#6.2
export function comboView(res) {
  if (!res || typeof res !== 'object') return null;
  const nodeLabels = new Map(
    (Array.isArray(res.graph?.nodes) ? res.graph.nodes : []).map((n) => [String(n?.id ?? ''), String(n?.label ?? n?.id ?? '')]),
  );
  const stateByNode = new Map(
    (Array.isArray(res.states) ? res.states : []).map((s, idx) => [`state:${String(s?.id ?? '')}`, { s, idx }]),
  );
  const edges = Array.isArray(res.edges)
    ? res.edges.map((e, i) => ({
      producer: String(e?.producer ?? ''),
      consumer: String(e?.consumer ?? ''),
      resource: String(e?.resource ?? ''),
      effect: String(e?.effect ?? ''),
      uptime: bindRealism(`edges.${i}.uptime_pct`, e?.uptime_pct, 1),
      uptimeSuffix: '%',
    }))
    : (Array.isArray(res.graph?.edges) ? res.graph.edges : []).map((e, i) => {
      const fromId = String(e?.from ?? '');
      const toId = String(e?.to ?? '');
      const st = stateByNode.get(toId) ?? stateByNode.get(fromId);
      return {
        producer: nodeLabels.get(fromId) ?? fromId,
        consumer: nodeLabels.get(toId) ?? toId,
        resource: String(e?.kind ?? ''),
        effect: typeof e?.dps === 'number' && Number.isFinite(e.dps) ? `${fmtNum(e.dps, 1)} DPS` : '',
        uptime: st ? bindRealism(`states.${st.idx}.uptime`, st.s?.uptime, 2) : bindRealism(`graph.edges.${i}.dps`, null, 1),
        uptimeSuffix: '',
      };
    });
  const attribution = Array.isArray(res.attribution)
    ? res.attribution.map((a, i) => ({
      skill: String(a?.skill ?? ''),
      role: String(a?.role ?? ''),
      directDps: bindRealism(`attribution.${i}.direct_dps`, a?.direct_dps, 1),
      enabledDps: bindRealism(`attribution.${i}.enabled_dps`, a?.enabled_dps, 1),
      totalContribution: bindRealism(`attribution.${i}.total_contribution_dps`, a?.total_contribution_dps, 1),
      actionShare: bindRealism(`attribution.${i}.action_share_pct`, a?.action_share_pct, 1),
      actionShareSuffix: '%',
      castsPerSec: bindRealism(`attribution.${i}.casts_per_sec`, a?.casts_per_sec, 2),
    }))
    : (Array.isArray(res.skills) ? res.skills : []).map((s, i) => ({
      skill: String(s?.name ?? ''),
      role: Array.isArray(s?.roles) ? s.roles.join(', ') : '',
      directDps: bindRealism(`skills.${i}.direct_dps`, s?.direct_dps, 1),
      enabledDps: bindRealism(`skills.${i}.enabled_dps`, s?.enabled_dps, 1),
      totalContribution: bindRealism(`skills.${i}.actor_dps`, s?.actor_dps, 1),
      actionShare: bindRealism(`skills.${i}.action_share`, s?.action_share, 2),
      actionShareSuffix: '',
      castsPerSec: bindRealism(`skills.${i}.casts`, s?.casts, 0),
    }));
  const aplText = typeof res.apl_text === 'string' ? res.apl_text : (typeof res.apl === 'string' ? res.apl : '');
  const duration = res.duration_s !== undefined
    ? bindRealism('duration_s', res.duration_s, 1)
    : bindRealism('window', res.window, 1);
  return {
    mode: String(res.mode ?? res.apl_source ?? 'auto'),
    apl: aplText,
    sustainedDps: bindRealism('sustained_dps', res.sustained_dps, 1),
    burstDps: bindRealism('burst_dps', res.burst_dps, 1),
    duration,
    edges,
    attribution,
  };
}

/** Presentation model for `optimize` (`links` / `respec`) ranked rows verbatim (zero game math). */
// @spec CAP-13#5, CAP-13#6.2
export function optimizerView(res) {
  if (!res || typeof res !== 'object') return null;
  let rows;
  if (Array.isArray(res.rows)) {
    rows = res.rows.map((r, i) => ({
      rank: bindRealism(`rows.${i}.rank`, r?.rank ?? null, 0),
      id: String(r?.id ?? `opt-${i}`),
      label: String(r?.label ?? ''),
      summary: String(r?.summary ?? ''),
      value: bindRealism(`rows.${i}.value`, r?.value, 2),
      pct: bindRealism(`rows.${i}.pct`, r?.pct, 2),
      pointsChanged: bindRealism(`rows.${i}.points_changed`, r?.points_changed, 0),
      edits: Array.isArray(r?.edits) ? r.edits : [],
      flags: redFlagView(r?.red_flags),
    }));
  } else if (res.links || res.respec) {
    const isLinks = Boolean(res.links);
    const label = isLinks
      ? `${String(res.links.skill ?? 'Group')}: ${(Array.isArray(res.links.best) ? res.links.best : []).join(' + ') || '(no changes)'}`
      : (res.improved
        ? `Respec ${(Array.isArray(res.respec.removed) ? res.respec.removed : []).map((n) => n?.name || String(n?.id ?? '')).join(', ')} → ${(Array.isArray(res.respec.added) ? res.respec.added : []).map((n) => n?.name || String(n?.id ?? '')).join(', ')}`
        : 'Current tree is optimal for budget');
    const summary = isLinks
      ? `Group #${String(res.links.group ?? '')}${res.improved ? '' : ' (already optimal)'}`
      : (res.respec.connected ? 'connected tree' : 'disconnected');
    rows = [{
      rank: bindRealism('rank', 1, 0),
      id: isLinks ? `links-${String(res.links.group ?? 0)}` : `respec-${String(res.respec.points ?? 0)}`,
      label,
      summary,
      value: bindRealism('delta', res.delta, 2),
      pct: bindRealism('pct', null, 2),
      pointsChanged: isLinks
        ? bindRealism('links.slots.length', Array.isArray(res.links.slots) ? res.links.slots.length : null, 0)
        : bindRealism('respec.points', res.respec.points, 0),
      edits: Array.isArray(res.edits) ? res.edits : [],
      flags: redFlagView(res.red_flags),
    }];
  } else {
    rows = [];
  }
  const budget = res.budget !== undefined
    ? bindRealism('budget', res.budget, 0)
    : bindRealism('respec.points', res.respec?.points ?? null, 0);
  const candidates = res.candidates !== undefined
    ? bindRealism('candidates', res.candidates, 0)
    : bindRealism('links.candidates.length', Array.isArray(res.links?.candidates) ? res.links.candidates.length : res.evaluated, 0);
  const evals = res.evals !== undefined
    ? bindRealism('evals', res.evals, 0)
    : bindRealism('evaluated', res.evaluated, 0);
  return {
    kind: String(res.kind ?? ''),
    stat: String(res.stat ?? ''),
    budget,
    candidates,
    evals,
    rows,
  };
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// DOM helpers
// ---------------------------------------------------------------------------

// @spec CAP-13#6.1
function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs ?? {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className = v;
    else if (k === 'value') el.value = v;
    else if (k === 'checked') el.checked = !!v;
    else el.setAttribute(k, v === true ? '' : String(v));
  }
  append(el, children);
  return el;
}

// @spec CAP-13#6.1
function append(el, children) {
  for (const c of children.flat(Infinity)) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

// @spec CAP-13#6.1
const badge = (text, kind) => h('span', { class: `badge ${kind ?? ''}` }, text);
// @spec CAP-13#6.1, CAP-13#6.2
const num = (v, prec = 2) => h('span', { class: 'num', title: typeof v === 'number' ? fullNum(v) : null }, fmtNum(v, prec));

// @spec CAP-13#6.1, CAP-13#6.2
function cell(v, key) {
  if (key && /^(status|resolution)$/.test(key) && typeof v === 'string') {
    return badge(v, /^(resolved|ok|parsed)$/.test(v) ? 'ok' : /unresolved|unknown|missing|unparsed|error/.test(v) ? 'bad' : 'warn');
  }
  if (key === 'resolved' && typeof v === 'boolean') return badge(v ? 'resolved' : 'unresolved', v ? 'ok' : 'bad');
  if (typeof v === 'number') return num(v);
  if (v === null || v === undefined) return '—';
  if (typeof v === 'boolean') return v ? 'yes' : 'no';
  if (Array.isArray(v) && v.every((x) => typeof x !== 'object' || x === null)) return v.join(', ');
  if (typeof v === 'object') return h('code', { class: 'json' }, JSON.stringify(v));
  return String(v);
}

// @spec CAP-13#6.1
function kvTable(obj, keys) {
  const ks = keys ?? Object.keys(obj);
  return h('table', { class: 'kv' }, h('tbody', null, ks.filter((k) => obj[k] !== undefined).map((k) => h('tr', null, h('th', null, k), h('td', null, cell(obj[k], k))))));
}

// @spec CAP-13#6.1, CAP-13#6.5
function rowsTable(rows, opts = {}) {
  const cols = opts.columns ?? [...new Set(rows.flatMap((r) => (r && typeof r === 'object' ? Object.keys(r) : ['value'])))];
  return h('table', { class: 'grid' },
    h('thead', null, h('tr', null, cols.map((c) => h('th', null, c)), opts.subjects ? h('th', null, 'trust') : null)),
    h('tbody', null, rows.map((r) => {
      const row = r && typeof r === 'object' ? r : { value: r };
      const bad = opts.subjects ? rowIsUntrustworthy(row, opts.subjects) : false;
      return h('tr', { class: bad ? 'untrusted' : null }, cols.map((c) => h('td', null, cell(row[c], c))),
        opts.subjects ? h('td', null, bad ? badge('untrustworthy', 'bad') : '') : null);
    })));
}

// @spec CAP-13#6.1
function section(title, ...body) {
  return h('section', { class: 'card' }, h('h2', null, title), ...body);
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

/** Late-bound UI hooks registered by higher modules so module imports stay strictly acyclic. */
const UI = {};

const S = {
  client: null,
  caps: null,
  conn: 'connecting', // connecting | ready | incompatible | unauthorized | lost | offline
  connDetail: '',
  rejectedCaps: null,
  tabs: [],
  active: -1,
  panel: 'import',
  uiDiags: [],
  lastImport: null,
  fixtures: null,
  serverBuilds: [],
  selftest: null,
  configSchema: undefined,
  parity: { report: null, errors: null, source: '', f: { verdict: '', class: '', entry: '', path: '', lane: '', code: '' } },
  diagF: { severities: new Set(SEVERITIES), code: '', cap: '', text: '', scope: 'all' },
  busy: '',
  own: new Set(), // Snapshots this UI published itself (never a "changed elsewhere" banner)
  subscription: null,
  corpus: null,
  transport: 'http',
  token: '',
};

/** Remember a Snapshot this UI published (commit, set_main, set_fulldps) so its own snapshot_changed is not "elsewhere". */
// @spec CAP-13#6.4
function ownSnapshot(r) {
  if (r && r.snapshot_id !== undefined && r.snapshot_id !== null) S.own.add(r.snapshot_id);
}

// @spec CAP-13#6.5
function uiDiag(code, severity, subject, message, data) {
  const d = { code, severity, cap: 'CAP-13', subject, message, origin: 'ui' };
  if (data !== undefined) d.data = data;
  const key = `${code}|${subject}|${message}`;
  if (!S.uiDiags.some((x) => `${x.code}|${x.subject}|${x.message}` === key)) S.uiDiags.push(d);
  (severity === 'error' ? console.error : console.info)(`[${code}] ${subject}: ${message}`);
}

// @spec CAP-13#5
function tabLabel(t) {
  const i = t.info ?? {};
  const who = [i.class, i.ascendancy].filter(Boolean).join('/');
  return `${t.label}${who ? ` · ${who}` : ''}${i.level !== undefined ? ` ${i.level}` : ''}`;
}

// @spec CAP-13#6.5
function tabDiags(t) {
  return Object.entries(t.diagsBy).flatMap(([method, list]) => list.map((d) => ({ ...d, origin: `${t.label} · ${method}` })));
}

// @spec CAP-13#6.5
function allDiags() {
  const tabs = S.diagF.scope === 'active' && S.tabs[S.active] ? [S.tabs[S.active]] : S.tabs;
  return [...S.uiDiags, ...tabs.flatMap(tabDiags)];
}

// @spec CAP-13#6.5
function record(tab, method, result) {
  tab.diagsBy[method] = Array.isArray(result?.diagnostics) ? result.diagnostics : [];
}

// ---------------------------------------------------------------------------
// SDK interactions
// ---------------------------------------------------------------------------

// @spec CAP-13#6.5, CAP-11#5.5
async function guarded(label, fn) {
  S.busy = label; UI.render();
  try { return await fn(); } catch (e) {
    if (e?.stale) return undefined; // SDK already logged sdk.stale_response
    if (e?.code === 'transport') onLost(e.message);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', label, e?.message ?? String(e), e?.data);
    return undefined;
  } finally { S.busy = ''; UI.render(); }
}

// @spec CAP-13#5
async function refreshTab(tab) {
  const c = S.client;
  tab.summary = undefined;
  tab.evals = null;
  tab.configCur = undefined;
  delete tab.errors.summary;
  delete tab.errors.config;
  if (tab.tree) { tab.tree.data = null; tab.tree.error = null; tab.tree.details = new Map(); }
  if (tab.bd) tab.bd.result = undefined;
  const [info, inspect, groups] = await Promise.allSettled([c.info(tab.build_id), c.inspect(tab.build_id), c.groups(sessionReadParams(tab.build_id, tab.session))]);
  for (const [name, r] of [['info', info], ['inspect', inspect], ['groups', groups]]) {
    if (r.status === 'fulfilled') { tab[name] = r.value; record(tab, name, r.value); }
    else if (!r.reason?.stale) { tab.errors[name] = r.reason; uiDiag(`rpc.${r.reason?.code ?? 'error'}`, 'error', `${tab.label}:${name}`, r.reason?.message ?? String(r.reason)); }
  }
}

// @spec CAP-13#5
function openTab(buildId, label, loadResult) {
  let tab = S.tabs.find((t) => t.build_id === buildId);
  if (!tab) {
    tab = { build_id: buildId, label: label ?? buildId, info: null, inspect: null, groups: null, diagsBy: {}, errors: {}, preset: 'saved', evals: null };
    S.tabs.push(tab);
  }
  if (loadResult) record(tab, 'load', loadResult);
  S.active = S.tabs.indexOf(tab);
  return tab;
}

// @spec CAP-13#5
async function loadBuild(text, format, name) {
  const fmt = format === 'auto' || !format ? sniffFormat(text) : format;
  await guarded(`load ${name || fmt}`, async () => {
    const r = await S.client.load({ [fmt]: text, name: name || undefined });
    S.lastImport = { name: name || r.name || r.build_id, format: fmt, diagnostics: r.diagnostics ?? [] };
    const tab = openTab(r.build_id, name || r.name || r.build_id, r);
    tab.info = r;
    await refreshTab(tab);
    await refreshServerBuilds();
    S.panel = 'info';
  });
}

// @spec CAP-13#5
async function refreshServerBuilds() {
  if (!S.client?.supports('builds')) return;
  try { S.serverBuilds = (await S.client.builds()).builds ?? []; } catch (e) { if (!e?.stale) S.serverBuilds = []; }
}

// @spec CAP-13#5
async function closeTab(i) {
  const tab = S.tabs[i];
  if (!tab) return;
  if (S.conn === 'ready') await guarded(`drop ${tab.label}`, () => S.client.drop(tab.build_id));
  S.tabs.splice(i, 1);
  S.active = Math.min(S.active, S.tabs.length - 1);
  await refreshServerBuilds();
  UI.render();
}

// @spec CAP-13#5
async function runSelftest() {
  await guarded('selftest', async () => { S.selftest = await S.client.selftest(); });
}

// @spec CAP-13#7
function onLost(detail) {
  if (S.conn === 'lost') return;
  S.conn = 'lost';
  S.connDetail = detail;
  uiDiag('ui.connection_lost', 'error', 'connection', `server connection lost: ${detail}. Results below are kept read-only and marked stale.`);
  uiDiag('ui.stale_view', 'info', 'connection', 'results kept from a lost connection');
  UI.render();
}

// @spec CAP-13#7, CAP-13#6.7, CAP-11#5.2
async function connect() {
  S.conn = 'connecting'; UI.render();
  const c = S.client;
  try {
    S.caps = await c.connect();
    S.conn = 'ready';
    S.connDetail = '';
    if (c.transport === 'wasm' && globalThis.crossOriginIsolated !== true) {
      uiDiag('platform.feature_unavailable', 'info', 'WASM mode', 'the page is not cross-origin isolated; the in-page engine runs single-threaded (CAP-13 §6.6)');
    }
    for (const p of PANELS) {
      const st = panelState(p, S.caps);
      if (st.state === 'unavailable') {
        uiDiag('ui.feature_unavailable', 'info', p.title, st.feature
          ? `panel "${p.title}" needs feature "${st.feature}", which this server does not advertise`
          : `panel "${p.title}" needs method "${st.method}", which is not in capabilities.methods`);
      }
    }
    await UI.startSubscription();
    await refreshServerBuilds();
    for (const b of S.serverBuilds) {
      if (!S.tabs.some((t) => t.build_id === b.build_id)) {
        const tab = openTab(b.build_id, b.name ?? b.build_id);
        await refreshTab(tab);
      }
    }
    if (S.tabs.length && S.panel === 'import' && !S.initialPanel) S.panel = 'info';
    await loadFixtures();
    await loadServerReport();
  } catch (e) {
    if (e?.code === 'version') {
      S.conn = 'incompatible';
      S.rejectedCaps = e.data?.capabilities ?? null;
      S.connDetail = e.message;
      uiDiag('ui.sdk_incompatible', 'error', 'handshake', e.message, e.data);
    } else if (e?.code === 'unauthorized') {
      S.conn = 'unauthorized';
      S.connDetail = 'the server rejected the launch token; reopen the URL printed by `pob2 ui`';
      uiDiag('rpc.unauthorized', 'error', 'handshake', S.connDetail);
    } else {
      S.conn = 'offline';
      S.connDetail = e?.message ?? String(e);
      uiDiag('ui.connection_lost', 'error', 'handshake', S.connDetail);
    }
  }
  UI.render();
}

// @spec CAP-13#5
async function loadFixtures() {
  if (S.client?.transport === 'wasm') { S.fixtures = null; return; }
  try { S.fixtures = (await S.client.fixtures())?.entries ?? null; } catch { S.fixtures = null; }
}

// @spec CAP-13#5, CAP-13#7
async function loadServerReport() {
  if (S.client?.transport === 'wasm') return;
  try {
    const r = await S.client.getJson('/report.json');
    if (r !== null) setParityReport(r, '/report.json (pob2 ui --report)');
  } catch (e) {
    if (S.launch.has('report')) uiDiag('ui.report_invalid', 'error', '/report.json', e?.message ?? String(e));
  }
}

// @spec CAP-13#5
async function loadFixture(entry) {
  const id = entry.id ?? entry.path ?? entry.file;
  await guarded(`fixture ${id}`, async () => {
    const text = await S.client.fixtureText(String(id));
    if (text === null) throw new Error(`fixture ${id} not found`);
    S.busy = '';
    await loadBuild(text, entry.format ?? 'auto', entry.label ?? id);
  });
}

// @spec CAP-13#5, CAP-13#7, CAP-12#12
function setParityReport(report, source) {
  const v = validateParityReport(report);
  S.parity.source = source;
  if (!v.ok) {
    S.parity.report = null;
    S.parity.errors = v.errors;
    uiDiag('ui.report_invalid', 'error', source, `parity report failed pob2-parity/1 validation at ${v.errors[0].path}: ${v.errors[0].message}`, v.errors);
  } else {
    S.parity.report = report;
    S.parity.errors = null;
    const mismatch = packMismatch(report);
    if (mismatch) uiDiag('ui.report_pack_mismatch', 'warning', source, mismatch);
  }
  UI.render();
}

// @spec CAP-13#7
function packMismatch(report) {
  const rh = report?.header?.pack_hash;
  if (!S.caps || !rh || rh === S.caps.pack_hash) return null;
  return `report pack ${rh} ≠ loaded pack ${S.caps.pack_hash}; Explain links disabled`;
}

// @spec CAP-13#5
function readFile(file) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(r.error);
    r.readAsText(file);
  });
}

// @spec CAP-13#6.5
function trustBadge(tab) {
  const errs = tabDiags(tab).filter((d) => d.severity === 'error');
  return errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok');
}

// @spec CAP-13#6.5
function diagTable(list, withOrigin = true) {
  const subjects = untrustworthySubjects(list);
  return h('table', { class: 'grid diags' },
    h('thead', null, h('tr', null, ['severity', 'code', 'cap', 'subject', 'message', 'location', withOrigin ? 'origin' : null].filter(Boolean).map((c) => h('th', null, c)))),
    h('tbody', null, list.map((d) => h('tr', { class: `sev-${d.severity}` },
      h('td', null, badge(d.severity, d.severity === 'error' ? 'bad' : d.severity === 'warning' ? 'warn' : 'info')),
      h('td', null, h('code', null, d.code)),
      h('td', null, d.cap),
      h('td', null, String(d.subject ?? ''), subjects.has(String(d.subject)) ? [' ', badge('untrustworthy', 'bad')] : null),
      h('td', null, d.message),
      h('td', null, d.location ? h('code', null, d.location) : ''),
      withOrigin ? h('td', { class: 'muted' }, d.origin ?? '') : null))));
}

// @spec CAP-13#5
function wsBadge(ws) {
  return ws === 1 ? badge('Weapon Set I', 'ws1') : ws === 2 ? badge('Weapon Set II', 'ws2') : null;
}

/** The tab's committed Snapshot: the SDK's latest observation for the build, else the last info. */
// @spec CAP-13#4, CAP-11#5.5
function committedSnapshot(tab) {
  return S.client?.latestSnapshot(tab.build_id) ?? tab.info?.snapshot_id;
}

/** The Snapshot the tab shows: the open edit session's current revision, else the committed Snapshot (CAP-13 §4). */
// @spec CAP-13#4, CAP-13#6.4, CAP-11#5.5
function currentSnapshot(tab) {
  return tab.session ? tab.session.snapshot_id : committedSnapshot(tab);
}

/** `{session, revision}` of the tab's open edit session (empty without one): added to every read. */
// @spec CAP-13#6.4, CAP-11#7.3
function sessionPart(tab) {
  return tab.session ? { session: tab.session.id, revision: tab.session.revision } : {};
}

// @spec CAP-13#6.7
function unavailableChip(st) {
  return st.state === 'unavailable' ? badge(unavailableLabel(st), 'warn') : null;
}

/** Re-read everything the tab shows for its current revision (session) or committed Snapshot. */
// @spec CAP-13#4, CAP-13#6.3, CAP-13#6.4
async function afterRevisionChange(tab) {
  tab.summary = undefined;
  tab.evals = null;
  tab.summaryLoading = true;
  if (tab.bd) tab.bd.result = undefined;
  if (tab.realism) { tab.realism.result = undefined; tab.realism.tried = ''; }
  if (tab.combo) { tab.combo.result = undefined; tab.combo.tried = ''; tab.combo.optResult = undefined; }
  try {
    const g = await S.client.groups(sessionReadParams(tab.build_id, tab.session));
    tab.groups = g;
    record(tab, 'groups', g);
  } catch (e) {
    if (!e?.stale) uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:groups`, e?.message ?? String(e));
  }
  if (tab.tree?.data) await UI.reloadTreeState(tab);
  await UI.loadSummary(tab);
}

/** Apply CAP-09 `edits` in the tab's edit session (opened on first use), then re-read the new revision. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
async function sessionEdit(tab, edits, label) {
  await guarded(label, async () => {
    if (!tab.session) tab.session = await openEditSession(S.client, tab.build_id);
    const r = await applySessionEdits(S.client, tab.session, edits);
    record(tab, 'session_apply', r);
    tab.diff = null;
    await afterRevisionChange(tab);
  });
}

/** Open an edit session explicitly (History panel). */
// @spec CAP-13#6.4, CAP-11#5.3
async function openSessionFor(tab) {
  await guarded(`session_open ${tab.label}`, async () => {
    tab.session = await openEditSession(S.client, tab.build_id);
    tab.diff = null;
    await afterRevisionChange(tab);
  });
}

/** Undo / redo one revision (buttons and Ctrl+Z / Ctrl+Y). */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
async function sessionStep(tab, dir) {
  if (!tab.session || (dir === 'undo' ? !canUndo(tab.session) : !canRedo(tab.session))) return;
  await guarded(`session_${dir}`, async () => {
    const r = await stepSession(S.client, tab.session, dir);
    record(tab, `session_${dir}`, r);
    await afterRevisionChange(tab);
  });
}

/** Commit the current revision to the server build (CAP-13 §6.4: the only way the committed build changes). */
// @spec CAP-13#6.4, CAP-11#5.3
async function sessionCommitFor(tab) {
  await guarded(`session_commit ${tab.label}`, async () => {
    const r = await commitEditSession(S.client, tab.session);
    ownSnapshot(r);
    tab.elsewhere = null;
    record(tab, 'session_commit', r);
    try { tab.info = await S.client.info(tab.build_id); record(tab, 'info', tab.info); } catch (e) { if (!e?.stale) uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:info`, e?.message ?? String(e)); }
    await refreshServerBuilds();
  });
}

/** Forget the session locally and return the tab to the committed build. */
// @spec CAP-13#6.4
async function closeSession(tab) {
  tab.session = null;
  tab.diff = null;
  await guarded(`close session ${tab.label}`, () => afterRevisionChange(tab));
}

/** Diff two revisions of the open session. */
// @spec CAP-13#5, CAP-11#5.3
async function sessionDiffFor(tab, from, to) {
  await guarded(`session_diff ${from}→${to}`, async () => {
    tab.diff = { from, to, result: await S.client.sessionDiff(tab.session.id, from, to) };
  });
}

/** Skills panel Full DPS checkbox: session edit or `set_fulldps` along fullDpsRoute. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function toggleFullDps(tab, rows, index, on) {
  const groups = fullDpsSelection(rows, index, on);
  await guarded(`set_fulldps ${groups.join(',') || 'none'}`, async () => {
    const r = await sendFullDps(S.client, tab.build_id, tab.session, groups);
    if (r.via === 'set_fulldps') ownSnapshot(r.result);
    record(tab, r.via === 'session' ? 'session_apply' : 'set_fulldps', r.result);
    if (r.via === 'session') { tab.session = r.session; tab.diff = null; await afterRevisionChange(tab); } else {
      await refreshTab(tab);
      tab.summaryLoading = false;
    }
  });
}

/** True when a plain canvas click edits allocation (edit sessions advertised and the toolbar toggle on). */
// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7
function clickEditsOn(tab) {
  return S.conn === 'ready' && tab.tree?.clickEdits !== false && editSessionState(S.caps).state === 'ready';
}

/** Canvas click: allocate the path to an unallocated node / deallocate a node with its orphans as a session edit. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
async function treeClickEdit(tab, id) {
  UI.pinNode(tab, id);
  const tv = tab.tree;
  const d = await UI.requestDetail(tab, id, false);
  const st = tv.data.stateIdx.get(id);
  const edit = clickEdit(id, st, d, tv.data.mode);
  if (!edit) {
    const why = !st ? 'is not in tree_state' : st.allocated ? `is ${st.source} (not user-allocated)` : st.reachable === false ? 'is unreachable' : 'has no node_detail';
    uiDiag('ui.click_no_edit', 'info', `${tab.label}:node ${id}`, `node ${id} ${why}; the click changes nothing`);
    UI.render();
    return;
  }
  await sessionEdit(tab, [edit], `${edit.kind} ${edit.ids.join(',')}`);
}

/** Follow a breakdown `source.ref`: select the node on the canvas, the item or the gem, or the config var. */
// @spec CAP-13#5
function focusSource(tab, target) {
  if (!tab || !target) return;
  if (target.panel === 'tree') {
    const tv = UI.treeVS(tab);
    tv.pinned = target.node;
    tv.pendingFocus = target.node;
  } else {
    tab.focus = target;
    S.scrollFocus = true;
  }
  S.panel = target.panel;
  UI.render();
}

/** True when `target` (from focusSource) names this item / group / gem / config row. */
// @spec CAP-13#5
function isFocused(tab, kind, a, b) {
  const f = tab?.focus;
  if (!f || f.panel !== kind) return false;
  if (kind === 'items') return f.slot === String(a);
  if (kind === 'skills') return f.group === a && (b === undefined || f.index === b);
  if (kind === 'config') return f.var === a;
  return false;
}

// @spec CAP-13#5, CAP-11#5.3
function bdState(tab) {
  if (!tab.bd) tab.bd = { choice: 'Life', actor: 'player', result: undefined, open: new Set(), tried: '', loading: false };
  return tab.bd;
}

// @spec CAP-13#5, CAP-13#6.2
function deltaList(cells) {
  return cells.length ? cells.map((c) => h('span', { class: 'chip delta', 'data-stat': c.stat }, `${c.stat} `,
    h('strong', { class: 'num', title: c.delta.title || null }, c.delta.text), ' ', h('span', { class: 'muted', title: c.pct.title || null }, `(${c.pct.text}%)`))) : '';
}

// @spec CAP-13#5
async function copyText(text, ta) {
  try { await navigator.clipboard.writeText(text); return true; } catch {
    try { ta?.select(); return document.execCommand('copy'); } catch { return false; }
  }
}

// @spec CAP-13#5
function downloadText(text, name, format) {
  const url = URL.createObjectURL(new Blob([text], { type: format === 'code' || format === 'build' ? 'text/plain' : format === 'json' ? 'application/json' : 'application/xml' }));
  const a = h('a', { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M1 views: passive tree canvas
// ---------------------------------------------------------------------------

/** Persistent canvas controller (one canvas, bound to the active tab's tree view state). */
const T = { root: null, wrap: null, canvas: null, tip: null, side: null, colors: null, raf: 0, drag: null, hoverTimer: 0, hoverCtl: null };

const TREE_COLOR_VARS = {
  bg: '--tree-bg', edge: '--tree-edge', unalloc: '--tree-unalloc', alloc: '--tree-alloc', ws1: '--tree-ws1', ws2: '--tree-ws2',
  path: '--tree-path', orphan: '--tree-orphan', hit: '--tree-hit', hover: '--tree-hover', ring: '--tree-ring', label: '--fg',
  granted: '--tree-granted', instilled: '--tree-instilled', jewel: '--tree-jewel', class_start: '--tree-start', partial: '--tree-partial',
};

// @spec CAP-13#5
function readTreeColors() {
  const cs = getComputedStyle(document.documentElement);
  const out = {};
  for (const [k, v] of Object.entries(TREE_COLOR_VARS)) out[k] = cs.getPropertyValue(v).trim() || '#888';
  out.heat = Array.from({ length: HEAT_STEPS }, (_, i) => cs.getPropertyValue(`--heat-${i}`).trim() || '#888');
  T.colors = out;
  return out;
}

// @spec CAP-13#5
function treeTab() {
  const tab = S.tabs[S.active];
  return (S.panel === 'tree' || S.panel === 'heatmap') && tab?.tree?.data ? tab : null;
}

// @spec CAP-13#5
function treeVS(tab) {
  if (!tab.tree) tab.tree = { data: null, loading: false, error: null, filter: 'both', view: null, hover: null, pinned: null, details: new Map(), hovers: new Map(), hits: new Set(), search: '', searchSource: '' };
  if (!tab.tree.hovers) tab.tree.hovers = new Map();
  return tab.tree;
}

// @spec CAP-13#5, CAP-13#6.3
function ensureTreeDom() {
  if (T.root) return T.root;
  T.canvas = h('canvas', { class: 'tree-canvas', tabindex: 0, 'aria-label': 'Passive tree: drag to pan, wheel to zoom, click a node to allocate/deallocate it (edit session) or pin it; Shift+click pins only' });
  T.tip = h('div', { class: 'tree-tip', role: 'tooltip' });
  T.tip.hidden = true;
  T.wrap = h('div', { class: 'tree-wrap' }, T.canvas, T.tip);
  T.side = h('aside', { class: 'tree-side card' });
  T.root = h('div', { class: 'tree-body' }, T.wrap, T.side);
  T.canvas.addEventListener('pointerdown', onTreePointerDown);
  T.canvas.addEventListener('pointermove', onTreePointerMove);
  T.canvas.addEventListener('pointerup', onTreePointerUp);
  T.canvas.addEventListener('pointercancel', () => { T.drag = null; });
  T.canvas.addEventListener('pointerleave', onTreePointerLeave);
  T.canvas.addEventListener('wheel', onTreeWheel, { passive: false });
  T.canvas.addEventListener('keydown', onTreeKey);
  if (typeof ResizeObserver !== 'undefined') new ResizeObserver(() => scheduleTreePaint()).observe(T.wrap);
  return T.root;
}

// @spec CAP-13#5
function currentView(tab) {
  const tv = tab.tree;
  const w = T.wrap?.clientWidth || 800;
  const ht = T.wrap?.clientHeight || 600;
  if (!tv.view) tv.view = fitView(expandBounds(allocatedBounds(tv.data.index, tv.data.state) ?? layoutBounds(tv.data.layout), 150), w, ht);
  else if (tv.view.width !== w || tv.view.height !== ht) tv.view = { ...tv.view, width: w, height: ht };
  return tv.view;
}

// @spec CAP-13#5
function fitTo(tab, bounds) {
  if (!bounds) return;
  const v = currentView(tab);
  tab.tree.view = fitView(expandBounds(bounds, 150), v.width, v.height);
  scheduleTreePaint();
}

// @spec CAP-13#5, CAP-13#6.3
function scheduleTreePaint() {
  if (T.raf || typeof requestAnimationFrame === 'undefined') return;
  T.raf = requestAnimationFrame(() => { T.raf = 0; paintTree(); });
}

// @spec CAP-13#5, CAP-13#7
function detailKey(tab, id) {
  const d = tab.tree.data;
  return `${tab.build_id}|${d?.state?.snapshot_id ?? ''}|${d?.mode ?? 0}|${id}`;
}

/** Sets to emphasise: search hits, path preview (unallocated focus), orphans (allocated focus). */
// @spec CAP-13#5, CAP-13#7
function treeHighlights(tab) {
  const tv = tab.tree;
  const focus = tv.hover ?? tv.pinned;
  const d = focus === null || focus === undefined ? null : tv.details.get(detailKey(tab, focus));
  const st = focus === null || focus === undefined ? null : tv.data.stateIdx.get(focus);
  const ok = !!d && !d.error;
  const hv = focus === null || focus === undefined || !UI.hoverDeltaOn(tab) ? null : tv.hovers?.get(detailKey(tab, focus));
  const live = hoverHighlightSets(hv?.view);
  const power = tab.heat?.path && UI.freshHeat(tab) ? tab.heat.path : [];
  return {
    hits: tv.hits ?? new Set(),
    preview: new Set([...(ok && !st?.allocated ? d.path ?? [] : []), ...live.preview, ...power]),
    orphans: new Set([...(ok && st?.allocated ? d.orphans_if_removed ?? [] : []), ...live.orphans]),
    focus,
  };
}

// @spec CAP-13#5
function traceEdge(ctx, view, e, a, b) {
  if (e.kind === 'arc' && e.arc && Number.isFinite(e.arc.r) && Number.isFinite(e.arc.cx) && Number.isFinite(e.arc.cy)) {
    const sw = arcSweep(e.arc, a, b);
    const c = project(view, e.arc.cx, e.arc.cy);
    const r = e.arc.r * view.scale;
    ctx.moveTo(c.x + r * Math.cos(sw.start), c.y + r * Math.sin(sw.start));
    ctx.arc(c.x, c.y, r, sw.start, sw.end, sw.anticlockwise);
    return;
  }
  const pa = project(view, a.x, a.y);
  const pb = project(view, b.x, b.y);
  ctx.moveTo(pa.x, pa.y);
  ctx.lineTo(pb.x, pb.y);
}

// @spec CAP-13#5
function traceNode(ctx, kind, p, r) {
  if (kind === 'keystone') {
    for (let i = 0; i < 6; i++) {
      const a = Math.PI / 6 + (i * Math.PI) / 3;
      const x = p.x + r * Math.cos(a);
      const y = p.y + r * Math.sin(a);
      if (i === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
    }
    ctx.closePath();
  } else if (kind === 'jewel_socket') {
    ctx.moveTo(p.x, p.y - r); ctx.lineTo(p.x + r, p.y); ctx.lineTo(p.x, p.y + r); ctx.lineTo(p.x - r, p.y); ctx.closePath();
  } else if (kind === 'ascendancy') {
    ctx.rect(p.x - r * 0.85, p.y - r * 0.85, r * 1.7, r * 1.7);
  } else {
    ctx.moveTo(p.x + r, p.y);
    ctx.arc(p.x, p.y, r, 0, 2 * Math.PI);
  }
}

const EDGE_ORDER = ['unalloc', 'alloc', 'ws1', 'ws2', 'path', 'orphan'];
const FILL_ORDER = ['unalloc', 'alloc', 'ws1', 'ws2'];

// @spec CAP-13#5, CAP-13#6.3
function paintTree() {
  const tab = treeTab();
  if (!tab || !T.canvas?.isConnected) return;
  const view = currentView(tab);
  const dpr = globalThis.devicePixelRatio || 1;
  const W = Math.max(1, Math.round(view.width * dpr));
  const H = Math.max(1, Math.round(view.height * dpr));
  if (T.canvas.width !== W) T.canvas.width = W;
  if (T.canvas.height !== H) T.canvas.height = H;
  const ctx = T.canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.globalAlpha = 1;
  ctx.setLineDash([]);
  const C = T.colors ?? readTreeColors();
  ctx.fillStyle = C.bg;
  ctx.fillRect(0, 0, view.width, view.height);
  const { layout, index, stateIdx } = tab.tree.data;
  const filter = tab.tree.filter;
  const hi = treeHighlights(tab);
  const ov = UI.heatOverlay(tab);
  const onScreen = (x0, y0, x1, y1, m) => Math.max(x0, x1) >= -m && Math.min(x0, x1) <= view.width + m && Math.max(y0, y1) >= -m && Math.min(y0, y1) <= view.height + m;

  const edgeBuckets = new Map();
  for (const e of layout.edges ?? []) {
    const a = index.get(e.a);
    const b = index.get(e.b);
    if (!a || !b || !Number.isFinite(a.x) || !Number.isFinite(b.x)) continue;
    const pa = project(view, a.x, a.y);
    const pb = project(view, b.x, b.y);
    const m = e.kind === 'arc' && e.arc ? Math.abs(e.arc.r * view.scale) : 0;
    if (!onScreen(pa.x, pa.y, pb.x, pb.y, m)) continue;
    const sa = stateIdx.get(e.a);
    const sb = stateIdx.get(e.b);
    const ev = edgeVisual(sa, sb, filter);
    let stroke = ev.stroke;
    if (hi.orphans.has(e.a) || hi.orphans.has(e.b)) stroke = 'orphan';
    else if ((hi.preview.has(e.a) && (hi.preview.has(e.b) || sb?.allocated)) || (hi.preview.has(e.b) && sa?.allocated)) stroke = 'path';
    const k = `${stroke}|${ev.dim ? 1 : 0}`;
    if (!edgeBuckets.has(k)) edgeBuckets.set(k, []);
    edgeBuckets.get(k).push([e, a, b]);
  }
  const lw = Math.max(1, Math.min(6, 10 * view.scale));
  for (const [k, list] of [...edgeBuckets].sort((x, y) => EDGE_ORDER.indexOf(x[0].split('|')[0]) - EDGE_ORDER.indexOf(y[0].split('|')[0]))) {
    const [stroke, dim] = k.split('|');
    ctx.globalAlpha = dim === '1' ? 0.2 : 1;
    ctx.strokeStyle = stroke === 'unalloc' ? C.edge : C[stroke];
    ctx.lineWidth = stroke === 'unalloc' ? Math.max(1, lw * 0.5) : lw;
    ctx.beginPath();
    for (const [e, a, b] of list) traceEdge(ctx, view, e, a, b);
    ctx.stroke();
  }

  const nodeBuckets = new Map();
  const marks = [];
  const labels = [];
  for (const n of layout.nodes ?? []) {
    if (!Number.isFinite(n.x) || !Number.isFinite(n.y)) continue;
    const p = project(view, n.x, n.y);
    const r = screenRadius(n, view);
    if (!onScreen(p.x, p.y, p.x, p.y, r + 8)) continue;
    const st = stateIdx.get(n.id);
    const vis = nodeVisual(st, filter);
    const kind = nodeKind(n);
    const step = ov ? ov.colors.get(n.id) : undefined;
    const fill = step !== undefined && step >= 0 ? `heat${step}` : vis.fill;
    const greyed = !!ov && ov.colors.size > 0 && step === undefined && !st?.allocated;
    const k = `${fill}|${kind}|${vis.dim || vis.unreachable || greyed ? 1 : 0}`;
    if (!nodeBuckets.has(k)) nodeBuckets.set(k, []);
    nodeBuckets.get(k).push([p, r]);
    if (vis.mark && !vis.dim) marks.push([vis.mark, p, r]);
    if (view.scale >= 0.3 && (kind === 'notable' || kind === 'keystone' || kind === 'class_start')) labels.push([n.name, p, r]);
  }
  for (const [k, list] of [...nodeBuckets].sort((x, y) => FILL_ORDER.indexOf(x[0].split('|')[0]) - FILL_ORDER.indexOf(y[0].split('|')[0]))) {
    const [fill, kind, dim] = k.split('|');
    ctx.globalAlpha = dim === '1' ? 0.3 : 1;
    ctx.fillStyle = fill.startsWith('heat') ? C.heat[Number(fill.slice(4))] : C[fill];
    ctx.strokeStyle = C.ring;
    ctx.lineWidth = kind === 'normal' ? 1 : kind === 'class_start' ? 3 : 2;
    ctx.beginPath();
    for (const [p, r] of list) traceNode(ctx, kind, p, r);
    ctx.fill();
    ctx.stroke();
  }
  ctx.globalAlpha = 1;
  ctx.setLineDash([3, 2]);
  ctx.lineWidth = 2;
  for (const [mark, p, r] of marks) {
    ctx.strokeStyle = C[mark];
    ctx.beginPath();
    ctx.arc(p.x, p.y, r + 3, 0, 2 * Math.PI);
    ctx.stroke();
  }
  ctx.setLineDash([]);
  const ring = (ids, color, extra, width) => {
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.beginPath();
    for (const id of ids) {
      const n = index.get(id);
      if (!n || !Number.isFinite(n.x)) continue;
      const p = project(view, n.x, n.y);
      const r = screenRadius(n, view) + extra;
      ctx.moveTo(p.x + r, p.y);
      ctx.arc(p.x, p.y, r, 0, 2 * Math.PI);
    }
    ctx.stroke();
  };
  if (ov) ring(ov.partial, C.partial, 3, 1.5);
  ring(hi.hits, C.hit, 5, 2.5);
  ring(hi.preview, C.path, 4, 2);
  ring(hi.orphans, C.orphan, 4, 2);
  const focus = [tab.tree.pinned, tab.tree.hover].filter((x) => x !== null && x !== undefined);
  ring(focus, C.hover, 7, 3);
  if (labels.length) {
    ctx.fillStyle = C.label;
    ctx.font = '12px system-ui, sans-serif';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    for (const [name, p, r] of labels) ctx.fillText(String(name ?? ''), p.x, p.y + r + 4);
  }
}

// @spec CAP-13#5
function canvasPoint(ev) {
  const r = T.canvas.getBoundingClientRect();
  return { x: ev.clientX - r.left, y: ev.clientY - r.top };
}

// @spec CAP-13#5
function onTreePointerDown(ev) {
  if (!treeTab() || ev.button !== 0) return;
  const p = canvasPoint(ev);
  T.drag = { x: p.x, y: p.y, moved: false };
  T.canvas.setPointerCapture?.(ev.pointerId);
  T.canvas.focus?.({ preventScroll: true });
}

// @spec CAP-13#5
function onTreePointerMove(ev) {
  const tab = treeTab();
  if (!tab) return;
  const p = canvasPoint(ev);
  if (T.drag) {
    const dx = p.x - T.drag.x;
    const dy = p.y - T.drag.y;
    if (!T.drag.moved && Math.hypot(dx, dy) < 3) return;
    T.drag.moved = true;
    T.drag.x = p.x;
    T.drag.y = p.y;
    tab.tree.view = panBy(currentView(tab), dx, dy);
    hideTip();
    scheduleTreePaint();
    return;
  }
  const n = hitTest(tab.tree.data.layout.nodes, currentView(tab), p.x, p.y);
  setHover(tab, n ? n.id : null, p);
}

// @spec CAP-13#5
function onTreePointerUp(ev) {
  const tab = treeTab();
  const d = T.drag;
  T.drag = null;
  T.canvas.releasePointerCapture?.(ev.pointerId);
  if (!tab || !d || d.moved) return;
  const p = canvasPoint(ev);
  const n = hitTest(tab.tree.data.layout.nodes, currentView(tab), p.x, p.y);
  if (n && !ev.shiftKey && clickEditsOn(tab)) { treeClickEdit(tab, n.id); return; }
  pinNode(tab, n ? n.id : null);
}

// @spec CAP-13#5
function onTreePointerLeave() {
  const tab = treeTab();
  if (tab && !T.drag) setHover(tab, null);
}

// @spec CAP-13#5
function onTreeWheel(ev) {
  const tab = treeTab();
  if (!tab) return;
  ev.preventDefault();
  const p = canvasPoint(ev);
  const unit = ev.deltaMode === 1 ? 0.05 : ev.deltaMode === 2 ? 1 : 0.0015;
  tab.tree.view = zoomAt(currentView(tab), p.x, p.y, Math.exp(-ev.deltaY * unit));
  hideTip();
  scheduleTreePaint();
}

// @spec CAP-13#5
function onTreeKey(ev) {
  const tab = treeTab();
  if (!tab) return;
  const v = currentView(tab);
  const pan = { ArrowLeft: [60, 0], ArrowRight: [-60, 0], ArrowUp: [0, 60], ArrowDown: [0, -60] }[ev.key];
  if (pan) tab.tree.view = panBy(v, pan[0], pan[1]);
  else if (ev.key === '+' || ev.key === '=') tab.tree.view = zoomAt(v, v.width / 2, v.height / 2, 1.25);
  else if (ev.key === '-') tab.tree.view = zoomAt(v, v.width / 2, v.height / 2, 0.8);
  else if (ev.key === 'f') { fitTo(tab, allocatedBounds(tab.tree.data.index, tab.tree.data.state)); return; }
  else if (ev.key === 'Escape') { pinNode(tab, null); return; }
  else return;
  ev.preventDefault();
  scheduleTreePaint();
}

// @spec CAP-13#5, CAP-13#6.3
function setHover(tab, id, p) {
  const tv = tab.tree;
  if (tv.hover === id) { if (id !== null && p) placeTip(p); return; }
  tv.hover = id;
  clearTimeout(T.hoverTimer);
  if (id === null) { hideTip(); scheduleTreePaint(); return; }
  showTip(tab, id);
  if (p) placeTip(p);
  scheduleTreePaint();
  T.hoverTimer = setTimeout(() => {
    requestDetail(tab, id, true).then(() => {
      if (tv.hover === id) { showTip(tab, id); scheduleTreePaint(); }
    });
    if (UI.hoverDeltaOn(tab)) {
      UI.requestHoverDelta(tab, id).then(() => {
        if (tv.hover === id) { showTip(tab, id); scheduleTreePaint(); }
      });
    }
  }, 60);
}

// @spec CAP-13#5
function pinNode(tab, id) {
  tab.tree.pinned = id;
  renderTreeSide(tab);
  scheduleTreePaint();
  if (id === null || id === undefined) return;
  requestDetail(tab, id, false).then(() => {
    if (tab.tree.pinned === id) { renderTreeSide(tab); scheduleTreePaint(); }
  });
}

/** node_detail through the SDK, cached per (build, snapshot, mode, node); hover requests are latest-wins. */
// @spec CAP-13#5, CAP-13#6.3, CAP-11#5.5
async function requestDetail(tab, id, hover) {
  const tv = tab.tree;
  const key = detailKey(tab, id);
  if (tv.details.has(key)) return tv.details.get(key);
  let ctl = null;
  if (hover) { T.hoverCtl?.abort(); ctl = new AbortController(); T.hoverCtl = ctl; }
  try {
    const d = await S.client.nodeDetail(id, { build: tab.build_id, mode: tv.data.mode, ...sessionPart(tab) }, ctl ? { signal: ctl.signal } : undefined);
    tv.details.set(key, d);
    if (Array.isArray(d?.diagnostics) && d.diagnostics.length) {
      tab.diagsBy[`node_detail ${id}`] = d.diagnostics;
    }
    return d;
  } catch (e) {
    if (e?.stale || e?.code === 'cancelled') return undefined;
    if (e?.code === 'transport') onLost(e.message);
    tv.details.set(key, { error: { code: e?.code ?? 'error', message: e?.message ?? String(e) } });
    uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:node_detail ${id}`, e?.message ?? String(e));
    return undefined;
  } finally {
    if (ctl && T.hoverCtl === ctl) T.hoverCtl = null;
  }
}

// @spec CAP-13#5
function stateBadges(st) {
  if (!st) return [badge('not in tree_state', 'info')];
  if (!st.allocated) return [badge('unallocated'), st.reachable === false ? badge('unreachable', 'warn') : null];
  return [badge('allocated', 'ok'), wsBadge(st.weapon_set), st.source && st.source !== 'allocated' ? badge(st.source, 'src') : null,
    st.attribute_choice ? badge(`attribute: ${st.attribute_choice}`, 'info') : null];
}

// @spec CAP-13#6.5
function statLine(s) {
  const status = s?.parse_status ?? '';
  return h('li', { class: `line ps-${status || 'none'}` }, status ? badge(status, parseStatusClass(status)) : null, ' ', String(s?.line ?? s?.text ?? ''));
}

// @spec CAP-13#5, CAP-13#6.5, CAP-13#7
function nodeDetailView(tab, id, compact) {
  const tv = tab.tree;
  const ln = tv.data.index.get(id);
  const st = tv.data.stateIdx.get(id);
  const d = tv.details.get(detailKey(tab, id));
  const kind = ln ? nodeKind(ln) : 'unknown';
  const out = [h('div', { class: 'nd-head' }, h('strong', null, d?.name ?? ln?.name ?? `node ${id}`), ' ',
    badge(String(d?.type ?? ln?.type ?? kind)), ln?.ascendancy ? badge(ln.ascendancy, 'info') : null, ' ', stateBadges(st))];
  if (st && !st.allocated && st.reachable === false) out.push(h('p', { class: 'muted' }, 'unreachable (tree_state.reachable = false)'));
  if (UI.hoverDeltaOn(tab)) out.push(UI.hoverSection(tab, id, compact));
  if (!d) { out.push(h('p', { class: 'muted' }, 'loading node_detail…')); return out; }
  if (d.error) { out.push(h('p', null, badge(`rpc.${d.error.code}`, 'bad'), ' ', d.error.message)); return out; }
  const stats = Array.isArray(d.stats) ? d.stats : [];
  const flagged = stats.filter((x) => x?.parse_status && x.parse_status !== 'parsed').length;
  out.push(h('ul', { class: 'lines' }, stats.map(statLine)));
  if (flagged) out.push(h('p', null, badge(`${flagged} line${flagged > 1 ? 's' : ''} not fully parsed`, 'warn')));
  if (!compact && Array.isArray(d.effective_stats) && d.effective_stats.length) {
    out.push(h('h3', null, 'Effective stats'), h('ul', { class: 'lines' }, d.effective_stats.map((x) => (typeof x === 'string' ? h('li', { class: 'line' }, x) : statLine(x)))));
  }
  const orphans = Array.isArray(d.orphans_if_removed) ? d.orphans_if_removed : [];
  const row = { path_cost: d.path_cost };
  if (st?.dist !== undefined) row.dist = st.dist;
  if (Array.isArray(d.path) && d.path.length) row.path = compact ? `${d.path.length} node${d.path.length > 1 ? 's' : ''}` : d.path.join(' → ');
  if (st?.allocated) row.orphans_if_removed = compact ? orphans.length : (orphans.length ? `${orphans.length}: ${orphans.join(', ')}` : 0);
  out.push(kvTable(row));
  return out;
}

// @spec CAP-13#5
function showTip(tab, id) {
  T.tip.replaceChildren(...nodeDetailView(tab, id, true).flat().filter(Boolean));
  T.tip.hidden = false;
}

// @spec CAP-13#5
function placeTip(p) {
  const w = T.wrap.clientWidth;
  const ht = T.wrap.clientHeight;
  const tw = T.tip.offsetWidth || 280;
  const th = T.tip.offsetHeight || 120;
  const x = p.x + 16 + tw > w ? Math.max(0, p.x - 16 - tw) : p.x + 16;
  const y = p.y + 16 + th > ht ? Math.max(0, ht - th - 4) : p.y + 16;
  T.tip.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
}

// @spec CAP-13#5
function hideTip() { if (T.tip) T.tip.hidden = true; }

// @spec CAP-13#5, CAP-13#7
function renderTreeSide(tab) {
  if (!T.side) return;
  const tv = tab.tree;
  const body = [];
  if (tv.pinned !== null && tv.pinned !== undefined) {
    body.push(h('div', { class: 'row' }, h('h2', null, 'Node detail'), h('button', { onclick: () => pinNode(tab, null) }, 'Unpin')),
      ...nodeDetailView(tab, tv.pinned, false));
  } else {
    body.push(h('h2', null, 'Node detail'), h('p', { class: 'muted' }, clickEditsOn(tab)
      ? 'Hover a node for a tooltip. Click allocates the path to an unallocated node or deallocates an allocated one with its orphans (edit session); Shift+click pins only. Drag to pan, wheel to zoom, F fits the build.'
      : 'Hover a node for a tooltip; click to pin it here. Drag to pan, wheel to zoom, F fits the build.'));
  }
  if (tv.data.missing.length) {
    body.push(h('h3', null, 'Not drawn'), h('p', null, badge('tree.unknown_node', 'warn'),
      ` ${tv.data.missing.length} allocated node${tv.data.missing.length > 1 ? 's have' : ' has'} no layout coordinates: ${tv.data.missing.join(', ')}`));
  }
  const jewels = tv.data.state.jewels;
  if (Array.isArray(jewels) && jewels.length) {
    body.push(h('h3', null, 'Jewels'), rowsTable(jewels.map((j) => ({ socket: j.socket, item: j.item })), { columns: ['socket', 'item'] }));
  }
  T.side.replaceChildren(...body.flat().filter(Boolean));
}

// @spec CAP-13#5, CAP-13#6.3, CAP-11#5.3
async function loadTree(tab) {
  const tv = treeVS(tab);
  tv.loading = true;
  const version = tab.info?.treeVersion ?? S.caps?.tree_versions?.at(-1);
  try {
    const data = await fetchTreeData(S.client, tab.build_id, version, FILTER_MODE[tv.filter] ?? 0, sessionPart(tab));
    record(tab, 'tree_layout', data.layout);
    record(tab, 'tree_state', data.state);
    tv.data = data;
    tv.error = null;
    tv.details = new Map();
    tv.hovers = new Map();
    if (tv.search) tv.hits = localSearch(data.layout.nodes, tv.search);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tv.error = `${e?.code ?? 'error'}: ${e?.message ?? e}`;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:tree`, e?.message ?? String(e));
    }
  } finally {
    tv.loading = false;
    UI.render();
  }
}

/** Re-read tree_state only (new alloc mode or refresh); the cached layout is untouched (CAP-13 §6.3). */
// @spec CAP-13#5, CAP-13#6.3
async function reloadTreeState(tab) {
  const tv = tab.tree;
  if (!tv.data) return;
  const mode = FILTER_MODE[tv.filter] ?? 0;
  try {
    const state = await S.client.treeState(tab.build_id, { mode, ...sessionPart(tab) });
    record(tab, 'tree_state', state);
    tv.data = { ...tv.data, state, stateIdx: indexState(state), missing: missingCoordinates(tv.data.index, state), mode };
    tv.details = new Map();
    tv.hovers = new Map();
  } catch (e) {
    if (!e?.stale) uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:tree_state`, e?.message ?? String(e));
  }
  UI.render();
}

// @spec CAP-13#5
async function runTreeSearch(tab, query) {
  const tv = tab.tree;
  tv.search = query;
  if (!query.trim()) { tv.hits = new Set(); tv.searchSource = ''; UI.render(); return; }
  if (S.client.supports('search')) {
    try {
      tv.hits = searchResultIds(await S.client.search({ build: tab.build_id, query, in: 'nodes', limit: 200 }));
      tv.searchSource = 'search';
    } catch (e) {
      if (e?.stale) return;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:search`, e?.message ?? String(e));
      tv.hits = localSearch(tv.data.layout.nodes, query);
      tv.searchSource = 'layout names';
    }
  } else {
    tv.hits = localSearch(tv.data.layout.nodes, query);
    tv.searchSource = 'layout names';
  }
  fitTo(tab, boundsOf([...tv.hits].map((id) => tv.data.index.get(id)).filter(Boolean)));
  UI.render();
}

// @spec CAP-13#5
function treeLegend() {
  const sw = (cls, text) => h('span', { class: 'legend-item' }, h('span', { class: `swatch ${cls}` }), text);
  return h('div', { class: 'row legend' }, sw('unalloc', 'unallocated'), sw('alloc', 'allocated'), sw('ws1', 'Weapon Set I'), sw('ws2', 'Weapon Set II'),
    sw('ring granted', 'granted'), sw('ring instilled', 'instilled'), sw('ring jewel', 'jewel'), sw('ring class_start', 'class start'),
    h('span', { class: 'muted' }, ' shapes: ○ normal · ◯ notable · ⬡ keystone · ◇ jewel socket · □ ascendancy'));
}

// @spec CAP-13#5, CAP-13#6.3, CAP-13#6.5, CAP-13#7
function viewTree() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Passive tree canvas', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const tv = treeVS(tab);
  if (!tv.data && !tv.loading && !tv.error && S.conn === 'ready') { tv.loading = true; queueMicrotask(() => loadTree(tab)); }
  if (!tv.data) {
    const msg = tv.error ? h('p', null, badge('error', 'bad'), ' ', tv.error, ' ', h('button', { onclick: () => { tv.error = null; UI.render(); } }, 'Retry'))
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading tree_layout and tree_state…' : `Not loaded (${S.conn}).`);
    return [section(`Passive tree — ${tab.label}`, msg)];
  }
  ensureTreeDom();
  readTreeColors();
  const errs = errorDiagnostics(tv.data.state);
  const imbalance = (tv.data.state.diagnostics ?? []).filter((d) => d.code === 'tree.weapon_set_imbalance');
  const search = h('input', { type: 'search', placeholder: 'search nodes…', value: tv.search, onchange: (ev) => runTreeSearch(tab, ev.target.value) });
  const toolbar = h('div', { class: 'row tree-toolbar' },
    h('label', null, 'weapon set ', h('select', { onchange: (ev) => { tv.filter = ev.target.value; reloadTreeState(tab); } },
      WEAPON_FILTERS.map((f) => h('option', { value: f, selected: tv.filter === f }, f === 'both' ? 'both' : `Weapon Set ${f}`)))),
    h('button', { onclick: () => fitTo(tab, allocatedBounds(tv.data.index, tv.data.state)) }, 'Fit build'),
    h('button', { onclick: () => fitTo(tab, layoutBounds(tv.data.layout)) }, 'Fit tree'),
    h('button', { onclick: () => { tv.view = zoomAt(currentView(tab), tv.view.width / 2, tv.view.height / 2, 1.25); scheduleTreePaint(); } }, '+'),
    h('button', { onclick: () => { tv.view = zoomAt(currentView(tab), tv.view.width / 2, tv.view.height / 2, 0.8); scheduleTreePaint(); } }, '−'),
    search, tv.search ? h('span', { class: 'muted' }, `${tv.hits.size} hit${tv.hits.size === 1 ? '' : 's'} (${tv.searchSource})`) : null,
    h('button', { disabled: S.conn !== 'ready', onclick: () => reloadTreeState(tab) }, 'Refresh state'),
    hoverDeltaState(S.caps).state === 'ready'
      ? h('label', null, h('input', { type: 'checkbox', checked: tv.liveDelta !== false, onchange: (ev) => { tv.liveDelta = ev.target.checked; UI.render(); } }), ' live hover delta')
      : unavailableChip(hoverDeltaState(S.caps)),
    tab.heat?.overlay && UI.freshHeat(tab) ? h('button', { onclick: () => { S.panel = 'heatmap'; UI.render(); } }, 'Heatmap overlay on') : null,
    errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : null);
  const es = editSessionState(S.caps);
  const sess = tab.session;
  const editBar = h('div', { class: 'row tree-edit' },
    es.state === 'ready' ? [
      h('label', null, h('input', { type: 'checkbox', checked: tv.clickEdits !== false, onchange: (ev) => { tv.clickEdits = ev.target.checked; UI.render(); } }), ' click allocates / deallocates (edit session)'),
      sess ? [h('span', { class: 'chip rev', 'data-revision': String(sess.revision) }, `session ${sess.id} · revision `, h('strong', null, fmtNum(sess.revision))),
        h('button', { disabled: S.conn !== 'ready' || !canUndo(sess), title: 'Ctrl+Z', onclick: () => sessionStep(tab, 'undo') }, 'Undo'),
        h('button', { disabled: S.conn !== 'ready' || !canRedo(sess), title: 'Ctrl+Y', onclick: () => sessionStep(tab, 'redo') }, 'Redo'),
        h('button', { onclick: () => { S.panel = 'history'; UI.render(); } }, 'History / commit…')] : h('span', { class: 'muted' }, 'no session yet; the first click opens one'),
    ] : unavailableChip(es));
  const points = h('div', { class: 'row points' }, pointsRows(tv.data.state.points).map((r) =>
    h('span', { class: `point ${r.key}` }, `${r.label}: `, h('strong', { class: 'num', title: typeof r.value === 'number' ? fullNum(r.value) : null }, r.text))));
  if (tv.pendingFocus !== null && tv.pendingFocus !== undefined) {
    const id = tv.pendingFocus;
    tv.pendingFocus = null;
    const n = tv.data.index.get(id);
    if (n) queueMicrotask(() => { fitTo(tab, boundsOf([n])); pinNode(tab, id); });
    else uiDiag('tree.unknown_node', 'warning', `${tab.label}:node ${id}`, `breakdown source node ${id} has no layout coordinates`);
  }
  renderTreeSide(tab);
  scheduleTreePaint();
  return [section(`Passive tree — ${tab.label} (${tv.data.layout.tree_version ?? ''})`, toolbar, editBar, points,
    imbalance.map((d) => h('p', null, badge(d.code, 'warn'), ' ', d.message, ' — the filter changes highlighting only, never allocation.')),
    treeLegend()), T.root];
}

Object.assign(UI, { pinNode, reloadTreeState, requestDetail, treeVS });

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M1 views: pools & defences summary, items & runes
// ---------------------------------------------------------------------------

// @spec CAP-13#5, CAP-11#6.4
async function loadSummary(tab) {
  try {
    const r = await S.client.summary(sessionReadParams(tab.build_id, tab.session));
    tab.summary = r;
    delete tab.errors.summary;
    record(tab, 'summary', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tab.errors.summary = e;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:summary`, e?.message ?? String(e));
    }
  } finally {
    tab.summaryLoading = false;
    UI.render();
  }
}

// @spec CAP-13#6.5
function unparsedBadge(n) {
  if (typeof n !== 'number') return null;
  return n > 0 ? badge(`${n} unparsed line${n > 1 ? 's' : ''}`, 'warn') : badge('0 unparsed lines', 'ok');
}

/** One stat card: a `<th>label</th><td>fmtNum(field)</td>` row per binding (values verbatim). */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.5
function statCard(title, rows, untrusted, nonFinite) {
  if (!rows.length) return null;
  return h('section', { class: `card stat-card${untrusted ? ' untrusted' : ''}` }, h('h2', null, title),
    h('table', { class: 'kv stats' }, h('tbody', null, rows.map((b) => h('tr', { 'data-field': b.field },
      h('th', null, b.label),
      h('td', { class: 'num', title: b.title || null }, b.text, b.unit && typeof b.raw === 'number' ? h('span', { class: 'unit' }, b.unit) : null,
        b.raw === null ? [' ', badge('output.non_finite', 'warn')] : null,
        nonFinite.has(b.field) || nonFinite.has(b.field.split('.')[1]) ? [' ', badge('non-finite', 'warn')] : null))))));
}

/** Minion / Spectre section: verbatim header (name, type, level) over the minion stat cards; null without a minion. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
function minionSection(s, minionCards) {
  const hd = minionHeader(s);
  if (!hd) return null;
  return section(`Minion / Spectre — ${minionTitle(hd)}`,
    h('div', { class: 'row minion-head' },
      hd.name ? h('strong', { 'data-field': 'minion.MinionName' }, hd.name) : null,
      hd.type ? [' ', h('code', { 'data-field': hd.typeField }, hd.type)] : null,
      hd.level ? [' ', badge('level', 'info'), ' ', h('span', { class: 'num', 'data-field': hd.level.field, title: hd.level.title || null }, hd.level.text)] : null),
    minionCards.length ? h('div', { class: 'stat-grid' }, minionCards) : h('p', { class: 'muted' }, 'The engine reported no minion stats.'));
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.5, CAP-13#10.2
function viewSummary() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('DPS & defence summary', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  if (tab.summary === undefined && !tab.summaryLoading && !tab.errors.summary && S.conn === 'ready') {
    tab.summaryLoading = true;
    queueMicrotask(() => loadSummary(tab));
  }
  const preset = tab.preset ?? 'saved';
  const shown = presetSummary(tab.summary, tab.evals?.by, preset, currentSnapshot(tab));
  const s = shown ?? (preset === 'saved' ? undefined : tab.summary);
  const showingPreset = !!shown && preset !== 'saved';
  const evalKey = `${currentSnapshot(tab)}|${preset}`;
  if (preset !== 'saved' && !shown && tab.summary && tab.evalTried !== evalKey && S.conn === 'ready' && S.client?.supports('evaluate')) {
    tab.evalTried = evalKey; // once per (snapshot, preset): a failing evaluate never loops
    queueMicrotask(async () => { await loadEvaluation(tab, preset); UI.render(); });
  }
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.summaryLoading, onclick: () => { tab.summaryLoading = true; tab.evals = null; loadSummary(tab); UI.render(); } }, 'Refresh');
  if (!s) {
    return [section(`DPS & defence summary — ${tab.label}`, tab.errors.summary
      ? h('p', null, badge(`rpc.${tab.errors.summary.code ?? 'error'}`, 'bad'), ' ', tab.errors.summary.message, ' ', refresh)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading summary…' : `Not loaded (${S.conn}).`))];
  }
  const errs = errorDiagnostics(s);
  const nonFinite = new Set((s.diagnostics ?? []).filter((d) => d.code === 'output.non_finite').map((d) => String(d.subject)));
  const head = section(`DPS & defence summary — ${tab.label}`,
    h('div', { class: 'row' }, errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok'),
      unparsedBadge(s.unparsed_count), s.config?.preset ? badge(`preset ${s.config.preset}`, 'info') : badge('saved config', 'info'),
      showingPreset ? badge('evaluate (per query, not committed)', 'info') : preset !== 'saved' ? badge(`showing saved: ${preset} not evaluated`, 'warn') : null,
      s.config?.context_hash ? h('code', null, `context_hash ${s.config.context_hash}`) : null,
      tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)} (not committed)`, 'warn') : null,
      Array.isArray(s.unsupported_hooks) && s.unsupported_hooks.length ? badge(`${s.unsupported_hooks.length} unsupported hooks`, 'warn') : null, refresh),
    s.build ? kvTable(s.build, ['class', 'ascendancy', 'level', 'treeVersion', 'mainSkill', 'mainSocketGroup', 'allocatedNodes']) : null,
    h('p', { class: 'muted' }, 'Engine values verbatim; floats rounded half-even for display, hover a value for all 17 significant digits.'));
  const bindings = summaryBindings(s);
  const cards = (actor) => SUMMARY_CARDS.filter((card) => card.actor === actor)
    .map((card) => statCard(card.title, bindings.filter((b) => b.card === card.title), errs.length > 0, nonFinite)).filter(Boolean);
  const out = [head, presetBar(tab), h('div', { class: 'stat-grid' }, cards('player'))];
  const minion = minionSection(s, cards('minion'));
  if (minion) out.push(minion);
  const il = infernalLegionBinding(s);
  if (il) {
    out.push(section('Infernal Legion', h('div', { class: 'row', 'data-field': il.field },
      badge(il.label, 'info'), ' ', h('span', { class: 'num big', title: il.title || null }, il.text),
      ' ', h('span', { class: 'muted' }, 'engine value; reported separately from minion Combined DPS'))));
  }
  if (Array.isArray(s.unsupported_hooks) && s.unsupported_hooks.length) {
    out.push(section(`Unsupported hooks (${s.unsupported_hooks.length})`, diagTable(s.unsupported_hooks, false)));
  }
  const fd = fullDpsSection(s);
  if (fd) out.splice(3, 0, fd);
  return out;
}

// @spec CAP-13#6.5
function lineList(lines) {
  if (!lines.length) return h('p', { class: 'muted' }, 'none');
  return h('ul', { class: 'lines' }, lines.map((l) => h('li', { class: `line ps-${l.parse_status || 'none'}` },
    l.parse_status ? badge(l.parse_status, parseStatusClass(l.parse_status)) : null, ' ', l.text,
    l.kind ? h('span', { class: 'muted' }, ` (${l.kind})`) : null)));
}

// @spec CAP-13#5, CAP-13#6.5
function itemCard(item, ins, subjects) {
  const lines = itemLines(item);
  const local = lines.filter((l) => l.scope === 'local');
  const global = lines.filter((l) => l.scope !== 'local');
  const bad = rowIsUntrustworthy(item, subjects);
  const runes = runesFor(item, ins);
  return h('section', { class: `card item${bad ? ' untrusted' : ''}${isFocused(S.tabs[S.active], 'items', item.slot) ? ' focused' : ''}`, 'data-slot': String(item.slot ?? '') },
    h('h2', null, String(item.slot ?? '?'), ' ', item.status ? cell(item.status, 'status') : null, ' ', wsBadge(item.weapon_set),
      typeof item.active === 'boolean' ? badge(item.active ? 'active' : 'inactive', item.active ? 'ok' : 'info') : null,
      bad ? [' ', badge('untrustworthy', 'bad')] : null),
    h('p', null, h('strong', null, String(item.name ?? '')), item.base && item.base !== item.name ? h('span', { class: 'muted' }, ` · ${item.base}`) : null),
    h('div', { class: 'split' }, h('div', null, h('h3', null, `Local (${local.length})`), lineList(local)),
      h('div', null, h('h3', null, `Global (${global.length})`), lineList(global))),
    item.computed && typeof item.computed === 'object' ? [h('h3', null, 'Computed local values (engine)'), kvTable(item.computed)] : null,
    runes.length ? [h('h3', null, 'Runes & augments'), h('ul', { class: 'lines' }, runes.map((r) => h('li', null,
      r.status ? cell(r.status, 'status') : null, ' ', String(r.name ?? ''), r.index !== undefined ? h('span', { class: 'muted' }, ` #${r.index}`) : null,
      itemLines(r).length ? lineList(itemLines(r)) : null)))] : null);
}

// @spec CAP-13#5, CAP-13#6.5
function viewItems() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Items & runes', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ins = tab.inspect;
  if (!ins) return [section('Items & runes', h('p', { class: 'muted' }, tab.errors.inspect ? `inspect failed: ${tab.errors.inspect.message}` : 'Not loaded.'))];
  const subjects = untrustworthySubjects(tabDiags(tab));
  const { equipment, flasks, charms } = inspectSections(ins);
  const grid = (list) => (list.length ? h('div', { class: 'item-grid' }, list.map((it) => itemCard(it, ins, subjects))) : h('p', { class: 'muted' }, 'none'));
  return [
    section(`Items & runes — ${tab.label}`, h('div', { class: 'row' }, trustBadge(tab), badge('parsed', 'ok'), badge('partial', 'warn'), badge('unparsed', 'bad'),
      h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh'))),
    section(`Equipment (${equipment.length})`, grid(equipment)),
    section(`Flasks (${flasks.length})`, grid(flasks)),
    section(`Charms (${charms.length})`, grid(charms)),
  ];
}

// ---------------------------------------------------------------------------
// M2 · preset evaluation, main group, config (SDK calls; every number is an SDK field)
// ---------------------------------------------------------------------------

/** Evaluate `preset` for the tab without mutating the build (CAP-10 §6.7); stale answers are dropped. */
// @spec CAP-13#5, CAP-13#6.3, CAP-10#6.7, CAP-11#7.2
async function loadEvaluation(tab, preset) {
  if (preset === 'saved' || !S.client?.supports('evaluate')) return;
  const snap = currentSnapshot(tab);
  try {
    const r = await S.client.evaluate({ preset, ...sessionPart(tab) }, tab.build_id);
    if (!isCurrentResult(r, currentSnapshot(tab))) {
      uiDiag('ui.stale_view', 'info', `${tab.label}:evaluate`, `dropped ${preset} evaluation for superseded snapshot ${r.snapshot_id}`);
      return;
    }
    if (!tab.evals || tab.evals.snapshot !== (r.snapshot_id ?? snap)) tab.evals = { snapshot: r.snapshot_id ?? snap, by: {} };
    tab.evals.by[preset] = r;
    record(tab, `evaluate:${preset}`, r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:evaluate ${preset}`, e?.message ?? String(e), e?.data);
    }
  }
}

/** Select a preset in the bar; evaluates it once per Snapshot. */
// @spec CAP-13#5, CAP-10#6.7
async function selectPreset(tab, preset) {
  tab.preset = preset;
  const have = presetSummary(tab.summary, tab.evals?.by, preset, currentSnapshot(tab));
  if (!have && preset !== 'saved') {
    S.busy = `evaluate ${preset}`; UI.render();
    await loadEvaluation(tab, preset);
    S.busy = '';
  }
  UI.render();
}

/** Evaluate every preset for the side-by-side comparison. */
// @spec CAP-13#5, CAP-10#6.7
async function compareAllPresets(tab) {
  S.busy = 'evaluate presets'; UI.render();
  for (const [id] of PRESET_BAR) {
    if (id !== 'saved' && !presetSummary(tab.summary, tab.evals?.by, id, currentSnapshot(tab))) await loadEvaluation(tab, id);
  }
  S.busy = ''; UI.render();
}

/** Make `index` the main socket group (a `set_main` session edit when a session is open, else `set_main`); then re-read. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function chooseMainGroup(tab, index) {
  if (tab.session) { await sessionEdit(tab, [makeEdit('set_main', { group: index })], `set_main ${index}`); return; }
  await guarded(`set_main ${index}`, async () => {
    const r = await S.client.setMain(index, tab.build_id);
    ownSnapshot(r);
    record(tab, 'set_main', r);
    await refreshTab(tab);
    tab.summaryLoading = false;
  });
}

/** Load the ConfigSchema (once per connection) and the tab's current config values. */
// @spec CAP-13#5, CAP-11#7.2
async function loadConfig(tab) {
  try {
    const [schema, cur] = await Promise.all([S.configSchema ? Promise.resolve(S.configSchema) : S.client.configSchema(), S.client.configGet(tab.build_id)]);
    S.configSchema = schema;
    tab.configCur = cur;
    delete tab.errors.config;
    record(tab, 'config_get', cur);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tab.errors.config = e;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:config`, e?.message ?? String(e));
    }
  } finally {
    tab.configLoading = false;
    UI.render();
  }
}

/** Preset bar + side-by-side comparison for the summary panel. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-10#6.7
function presetBar(tab) {
  const ev = methodState(S.caps, 'evaluate');
  const ready = S.conn === 'ready' && ev.state === 'ready';
  const snap = currentSnapshot(tab);
  const buttons = PRESET_BAR.map(([id, label]) => h('button', {
    class: `preset ${tab.preset === id ? 'active' : ''}`, 'data-preset': id,
    disabled: id !== 'saved' && !ready, 'aria-pressed': tab.preset === id ? 'true' : 'false',
    title: id === 'saved' ? 'the build’s own config (summary)' : `evaluate with preset "${id}" (per query, nothing committed)`,
    onclick: () => selectPreset(tab, id),
  }, label));
  const results = Object.fromEntries(PRESET_BAR.map(([id]) => [id, presetSummary(tab.summary, tab.evals?.by, id, snap)]).filter(([, r]) => r));
  const cmp = presetCompare(results);
  const table = cmp.presets.length > 1 ? h('table', { class: 'grid compare' },
    h('thead', null, h('tr', null, h('th', null, 'field'), cmp.presets.map((id) => h('th', null, PRESET_BAR.find(([p]) => p === id)[1])))),
    h('tbody', null, cmp.rows.map((r) => h('tr', { 'data-field': r.field }, h('th', null, r.label),
      r.cells.map((c) => h('td', { class: 'num', title: c.title || null, 'data-preset': c.preset }, c.text,
        r.unit && typeof c.raw === 'number' ? h('span', { class: 'unit' }, r.unit) : null)))))) : null;
  return section('Combat preset (per query)',
    h('div', { class: 'row preset-bar' }, buttons, unavailableChip(ev),
      h('button', { disabled: !ready, onclick: () => compareAllPresets(tab) }, 'Compare all presets')),
    h('p', { class: 'muted' }, ready
      ? 'Mapping / Boss / Pinnacle / Uber call evaluate with that preset: the engine answers for this query only and the build is not changed. Values are engine values; no differences are computed here.'
      : 'Per-query presets need the "evaluate" method; only the saved config is shown.'),
    table);
}

// @spec CAP-13#5, CAP-13#6.5
function gemChip(g, focused) {
  return h('span', { class: `gem ${g.support ? 'support' : 'active'}${focused ? ' focused' : ''}` }, g.name,
    g.level !== undefined ? h('span', { class: 'muted' }, ` L${fmtNum(g.level)}`) : null,
    g.quality !== undefined ? h('span', { class: 'muted' }, ` Q${fmtNum(g.quality)}`) : null,
    g.support ? [' ', badge('support', 'info')] : null,
    g.status && g.status !== 'resolved' ? [' ', cell(g.status, 'status')] : null);
}

// @spec CAP-13#5, CAP-13#6.5, CAP-13#6.7, CAP-11#7.2
function viewSkills() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Skills & socket groups', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const groups = tab.groups?.groups;
  if (!Array.isArray(groups)) {
    return [section('Skills & socket groups', h('p', { class: 'muted' }, tab.errors.groups ? `groups failed: ${tab.errors.groups.message}` : 'Not loaded.'))];
  }
  const sm = methodState(S.caps, 'set_main');
  const canSet = (sm.state === 'ready' || !!tab.session) && S.conn === 'ready';
  const fdr = fullDpsRoute(S.caps);
  const canFd = !!fdr.via && S.conn === 'ready';
  const diags = [...tabDiags(tab), ...(Array.isArray(tab.summary?.unsupported_hooks) ? tab.summary.unsupported_hooks : [])];
  const rows = skillGroupRows(groups, tab.inspect, diags);
  const subjects = untrustworthySubjects(tabDiags(tab));
  const head = section(`Skills & socket groups — ${tab.label}`,
    h('div', { class: 'row' }, trustBadge(tab), badge(`${rows.length} groups`, 'info'), unavailableChip(sm), fdr.via ? null : unavailableChip(fdr),
      tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : null,
      h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh')),
    h('p', { class: 'muted' }, canSet
      ? 'Set main calls set_main, which publishes a new Snapshot of the server build; every panel then re-reads it.'
      : 'Main-group selection needs the "set_main" method in capabilities.methods; groups are shown read-only.'),
    h('p', { class: 'muted' }, fdr.via === 'session' ? 'Full DPS checkboxes apply set_fulldps as an edit-session edit (commit in Edit history).'
      : fdr.via === 'set_fulldps' ? 'Full DPS checkboxes call set_fulldps, which publishes a new Snapshot of the server build.'
        : `Full DPS selection is ${unavailableLabel(fdr)}; the checkboxes are read-only.`));
  const cards = rows.map((r) => h('section', { class: `card group${r.main ? ' main' : ''}${r.enabled ? '' : ' disabled'}${rowIsUntrustworthy(r, subjects) ? ' untrusted' : ''}${isFocused(tab, 'skills', r.index) ? ' focused' : ''}`, 'data-group': String(r.index) },
    h('h2', null, `#${r.index} ${r.label}`, ' ',
      badge(r.enabled ? 'enabled' : 'disabled', r.enabled ? 'ok' : 'info'),
      r.main ? [' ', badge('main', 'ok')] : null,
      r.fullDPS ? [' ', badge('Full DPS', 'info')] : null,
      r.weaponSet ? [' ', wsBadge(r.weaponSet)] : null,
      r.hooks.length ? [' ', badge(`${r.hooks.length} unsupported hook${r.hooks.length > 1 ? 's' : ''}`, 'warn')] : null),
    h('p', { class: 'muted' }, r.slot ? `slot ${r.slot}` : 'no slot'),
    h('div', { class: 'gems' }, r.gems.length ? r.gems.map((g, i) => gemChip(g, isFocused(tab, 'skills', r.index, i + 1))) : h('span', { class: 'muted' }, 'no gems')),
    r.hooks.length ? h('ul', { class: 'lines' }, r.hooks.map((d) => h('li', { class: 'line ps-partial' }, badge(d.code, 'warn'), ' ', d.message))) : null,
    h('div', { class: 'row' }, h('button', {
      disabled: !canSet || r.main, title: canSet ? `set_main ${r.index}` : unavailableLabel(sm),
      onclick: () => chooseMainGroup(tab, r.index),
    }, r.main ? 'Main group' : 'Set main'),
    h('label', { class: 'fulldps-toggle', title: canFd ? `set_fulldps (${fdr.via})` : unavailableLabel(fdr) },
      h('input', { type: 'checkbox', checked: r.fullDPS, disabled: !canFd, 'data-fulldps': String(r.index),
        onchange: (ev) => toggleFullDps(tab, rows, r.index, ev.target.checked) }), ' Full DPS'))));
  return [head, h('div', { class: 'group-grid' }, cards)];
}

// @spec CAP-13#5, CAP-13#6.5, CAP-13#6.7
function viewConfig() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Config inspector', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  if (tab.configCur === undefined && !tab.configLoading && !tab.errors.config && S.conn === 'ready') {
    tab.configLoading = true;
    queueMicrotask(() => loadConfig(tab));
  }
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.configLoading, onclick: () => { tab.configLoading = true; loadConfig(tab); UI.render(); } }, 'Refresh');
  const cur = tab.configCur;
  if (!cur || !isCurrentResult(cur, committedSnapshot(tab))) {
    return [section(`Config inspector — ${tab.label}`, tab.errors.config
      ? h('p', null, badge(`rpc.${tab.errors.config.code ?? 'error'}`, 'bad'), ' ', tab.errors.config.message, ' ', refresh)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading config…' : `Not loaded (${S.conn}).`))];
  }
  const rows = configRows(S.configSchema, cur);
  const sections = [...new Set(rows.map((r) => r.section || '(no section)'))];
  const diags = Array.isArray(cur.diagnostics) ? cur.diagnostics : [];
  const out = [section(`Config inspector — ${tab.label}`,
    h('div', { class: 'row' }, errorDiagnostics(cur).length ? badge('untrustworthy', 'bad') : badge('no error diagnostics', 'ok'),
      cur.preset ? badge(`preset ${cur.preset}`, 'info') : badge('saved config', 'info'),
      cur.context_hash ? h('code', null, `context_hash ${cur.context_hash}`) : null, refresh),
    h('p', { class: 'muted' }, `${rows.length} options (${rows.filter((r) => r.status === 'input').length} set). Values, defaults, status and gate verbatim from config_get / config_schema.`),
    diags.length ? diagTable(diags, false) : null)];
  for (const sec of sections) {
    const list = rows.filter((r) => (r.section || '(no section)') === sec);
    out.push(section(`${sec} (${list.length})`, h('table', { class: 'grid config' },
      h('thead', null, h('tr', null, ['var', 'label', 'type', 'value', 'default', 'status', 'gate', 'choices'].map((c) => h('th', null, c)))),
      h('tbody', null, list.map((r) => h('tr', { 'data-var': r.var, class: `${r.known ? '' : 'untrusted'}${isFocused(tab, 'config', r.var) ? ' focused' : ''}` || null },
        h('td', null, h('code', null, r.var)), h('td', null, r.label), h('td', null, r.type),
        h('td', null, cell(r.value)), h('td', null, cell(r.default)),
        h('td', null, badge(r.status, r.status === 'input' ? 'ok' : r.status === 'unknown' ? 'warn' : 'info')),
        h('td', null, r.gate ? badge(r.gate, r.gate === 'inactive' ? 'warn' : 'ok') : ''),
        h('td', { class: 'muted' }, r.choices.join(' · '))))))));
  }
  return out;
}

// ---------------------------------------------------------------------------
// M2 completion · edit sessions, Full DPS, breakdown, export (SDK calls; every number is an SDK field)
// ---------------------------------------------------------------------------

/** Load `breakdown_tree` for the picker's stat/actor on the tab's current revision. */
// @spec CAP-13#5, CAP-11#5.3
async function loadBreakdown(tab) {
  const bd = bdState(tab);
  const { stat, actor } = parseStatChoice(bd.choice, bd.actor);
  if (!stat) return;
  bd.loading = true;
  bd.tried = `${currentSnapshot(tab)}|${stat}|${actor}`;
  try {
    const r = await S.client.breakdownTree(stat, { actor, build: tab.build_id, ...sessionPart(tab) });
    bd.result = r;
    bd.error = null;
    const v = breakdownView(r);
    if (v?.root) bd.open = new Set([v.root.node_id]);
    record(tab, 'breakdown_tree', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      bd.result = null;
      bd.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:breakdown_tree ${stat}`, e?.message ?? String(e), e?.data);
    }
  } finally {
    bd.loading = false;
    UI.render();
  }
}

// @spec CAP-13#5
function sourceChip(tab, src) {
  if (!src) return null;
  const text = `${src.kind}${src.refText ? `: ${src.refText}` : ''}`;
  return src.target
    ? h('button', { class: 'src-link', 'data-kind': src.kind, title: `select ${src.target.panel === 'tree' ? 'the node on the canvas' : src.target.panel === 'items' ? 'the item' : src.target.panel === 'skills' ? 'the gem' : 'the config option'}`,
      onclick: (ev) => { ev.preventDefault(); ev.stopPropagation(); focusSource(tab, src.target); } }, text)
    : badge(text, 'info');
}

/** One expandable breakdown node: label, value, formula inputs, buckets, contributing rows, then children. */
// @spec CAP-13#5, CAP-13#6.2
function bdNodeView(tab, n) {
  const bd = tab.bd;
  const det = h('details', { class: 'bd-node', open: bd.open.has(n.node_id), 'data-node-id': n.node_id,
    ontoggle: () => { if (det.open) bd.open.add(n.node_id); else bd.open.delete(n.node_id); } },
  h('summary', null, h('span', { class: 'bd-label' }, n.label), ' ', h('span', { class: 'num', 'data-field': n.value.field, title: n.value.title || null }, n.value.text),
    n.source ? [' ', sourceChip(tab, n.source)] : null, ' ', h('code', { class: 'muted' }, n.node_id),
    n.children.length ? h('span', { class: 'muted' }, ` · ${n.children.length} child${n.children.length > 1 ? 'ren' : ''}`) : null),
  n.formula ? h('p', { class: 'muted' }, 'formula ', h('code', null, String(n.formula))) : null,
  n.inputs.length ? h('div', { class: 'row bd-inputs' }, 'inputs ', n.inputs.map((x) => h('span', { class: 'chip', title: x.title || null }, `${x.name} `, h('strong', { class: 'num' }, x.text)))) : null,
  n.buckets.length ? h('div', { class: 'row bd-buckets' }, n.buckets.map((x) => h('span', { class: `chip bucket b-${x.bucket.toLowerCase()}`, title: x.title || null }, `${x.bucket} `, h('strong', { class: 'num' }, x.text)))) : null,
  n.rows.length ? h('table', { class: 'grid bd-rows' }, h('thead', null, h('tr', null, ['value', 'modifier', 'source'].map((c) => h('th', null, c)))),
    h('tbody', null, n.rows.map((r) => h('tr', null, h('td', { class: 'num', title: r.title || null }, r.text), h('td', null, r.mod), h('td', null, sourceChip(tab, r.source) ?? ''))))) : null,
  n.children.map((c) => bdNodeView(tab, c)));
  return det;
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-11#5.3
function viewBreakdown() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Provenance breakdown', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const bd = bdState(tab);
  const { stat, actor } = parseStatChoice(bd.choice, bd.actor);
  const key = `${currentSnapshot(tab)}|${stat}|${actor}`;
  const fresh = bd.result && isCurrentResult(bd.result, currentSnapshot(tab)) ? bd.result : null;
  if (!fresh && !bd.loading && bd.tried !== key && S.conn === 'ready') { bd.loading = true; queueMicrotask(() => loadBreakdown(tab)); }
  const choices = BREAKDOWN_STATS.includes(bd.choice) ? BREAKDOWN_STATS : [bd.choice, ...BREAKDOWN_STATS];
  const picker = h('div', { class: 'row bd-picker' },
    h('label', null, 'stat ', h('select', { onchange: (ev) => { bd.choice = ev.target.value; if (/^minion\./i.test(bd.choice)) bd.actor = 'minion'; bd.tried = ''; UI.render(); } },
      choices.map((c) => h('option', { value: c, selected: c === bd.choice }, c)))),
    h('input', { type: 'text', placeholder: 'or type a stat…', value: '', onchange: (ev) => { const v = ev.target.value.trim(); if (v) { bd.choice = v; bd.tried = ''; UI.render(); } } }),
    h('label', null, 'actor ', h('select', { disabled: /^minion\./i.test(bd.choice), onchange: (ev) => { bd.actor = ev.target.value; bd.tried = ''; UI.render(); } },
      BREAKDOWN_ACTORS.map((a) => h('option', { value: a, selected: a === actor }, a)))),
    h('button', { disabled: S.conn !== 'ready' || bd.loading, onclick: () => loadBreakdown(tab) }, 'Load'),
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));
  const out = [section(`Provenance breakdown — ${tab.label}`, picker,
    h('p', { class: 'muted' }, 'breakdown_tree values verbatim (floats half-even for display; hover for 17 digits). Click a source to select the passive node on the canvas, the item or the gem it references.'))];
  if (!fresh) {
    out.push(section(`${actor}.${stat}`, bd.error ? h('p', null, badge(`rpc.${bd.error.code ?? 'error'}`, 'bad'), ' ', bd.error.message)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading breakdown_tree…' : `Not loaded (${S.conn}).`)));
    return out;
  }
  const v = breakdownView(fresh);
  const errs = errorDiagnostics(fresh);
  const all = breakdownFlat(v.root);
  out.push(section(`${v.actor}.${v.stat}`,
    h('div', { class: 'row' }, h('span', { class: 'num big', 'data-field': 'value', title: v.value.title || null }, v.value.text),
      errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok'),
      h('button', { onclick: () => { bd.open = new Set(all.map((n) => n.node_id)); UI.render(); } }, 'Expand all'),
      h('button', { onclick: () => { bd.open = new Set(v.root ? [v.root.node_id] : []); UI.render(); } }, 'Collapse')),
    v.root ? h('div', { class: 'bd-tree' }, bdNodeView(tab, v.root)) : h('p', { class: 'muted' }, 'The engine returned no breakdown tree.'),
    Array.isArray(fresh.diagnostics) && fresh.diagnostics.length ? diagTable(fresh.diagnostics, false) : null));
  return out;
}

/** Full DPS section of the summary: totals and rows, verbatim (no client-side sums). */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
function fullDpsSection(s) {
  const fd = fullDpsView(s);
  if (!fd.rows.length && !fd.totals.length) return null;
  const cols = ['name', ...(fd.hasPart ? ['part'] : []), 'dps', 'count', 'source'];
  return section('Full DPS',
    h('div', { class: 'row' }, fd.totals.map((t) => h('span', { class: 'chip', 'data-field': t.field }, `${t.label} `,
      h('strong', { class: 'num', title: t.title || null }, t.text), t.raw === null ? [' ', badge('output.non_finite', 'warn')] : null))),
    fd.rows.length ? h('table', { class: 'grid fulldps' },
      h('thead', null, h('tr', null, cols.map((c) => h('th', null, c)))),
      h('tbody', null, fd.rows.map((r) => h('tr', null, h('td', null, r.name), fd.hasPart ? h('td', null, r.part) : null,
        h('td', { class: 'num', 'data-field': r.dps.field, title: r.dps.title || null }, r.dps.text),
        h('td', { class: 'num', 'data-field': r.count.field, title: r.count.title || null }, r.count.text),
        h('td', null, r.source))))) : h('p', { class: 'muted' }, 'No Full DPS rows (no groups selected).'),
    h('p', { class: 'muted' }, 'Choose the groups counted in Full DPS with the checkboxes in Skills & socket groups.'));
}

// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7, CAP-11#5.3
function viewHistory() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Edit history', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ready = S.conn === 'ready';
  const sess = tab.session;
  const exportReady = panelState(PANELS.find((p) => p.id === 'export'), S.caps).state === 'ready';
  if (!sess) {
    return [section(`Edit history — ${tab.label}`, h('p', null, 'No edit session. Every build change from this UI goes through an edit session; the server build changes only on Commit.'),
      h('div', { class: 'row' }, h('button', { disabled: !ready, onclick: () => openSessionFor(tab) }, 'Open session')),
      h('p', { class: 'muted' }, 'Clicking a node on the passive tree canvas, a Full DPS checkbox or Set main also opens one.'))];
  }
  const committed = sess.committed && sess.committed.revision === sess.revision;
  const toolbar = h('div', { class: 'row history-bar' },
    badge(`session ${sess.id}`, 'info'), h('span', { class: 'chip rev', 'data-revision': String(sess.revision) }, 'revision ', h('strong', null, fmtNum(sess.revision))),
    sess.committed ? badge(`committed revision ${fmtNum(sess.committed.revision)} → ${sess.committed.snapshot_id}`, committed ? 'ok' : 'warn') : badge('not committed', 'warn'),
    h('button', { disabled: !ready || !canUndo(sess), title: 'Ctrl+Z', onclick: () => sessionStep(tab, 'undo') }, 'Undo'),
    h('button', { disabled: !ready || !canRedo(sess), title: 'Ctrl+Y / Ctrl+Shift+Z', onclick: () => sessionStep(tab, 'redo') }, 'Redo'),
    h('button', { disabled: !ready || committed, onclick: () => sessionCommitFor(tab) }, 'Commit'),
    h('button', { disabled: !exportReady, title: exportReady ? 'export this revision' : 'unavailable(export)', onclick: () => { tab.exp = { ...(tab.exp ?? {}), source: 'current' }; S.panel = 'export'; UI.render(); } }, 'Export…'),
    h('button', { onclick: () => closeSession(tab) }, 'Close session'));
  const rows = historyRows(sess);
  const list = h('table', { class: 'grid history' },
    h('thead', null, h('tr', null, ['revision', 'edits', 'summary_delta (engine)', ''].map((c) => h('th', null, c)))),
    h('tbody', null, rows.map((r) => h('tr', { class: r.current ? 'current' : null, 'data-revision': String(r.revision) },
      h('td', null, fmtNum(r.revision), r.current ? [' ', badge('current', 'ok')] : null, r.committed ? [' ', badge('committed', 'info')] : null),
      h('td', null, r.edits.length ? h('ul', { class: 'lines' }, r.edits.map((e) => h('li', null, h('code', null, e)))) : h('span', { class: 'muted' }, r.revision === rows[0].revision ? 'session opened' : '—')),
      h('td', null, deltaList(r.deltas)),
      h('td', null, h('button', { disabled: !ready || r.revision === rows[0].revision && r.current, onclick: () => sessionDiffFor(tab, rows[0].revision, r.revision) }, `Diff ${fmtNum(rows[0].revision)}→${fmtNum(r.revision)}`))))));
  const revOpts = (cur) => rows.map((r) => h('option', { value: String(r.revision), selected: r.revision === cur }, `revision ${fmtNum(r.revision)}`));
  const df = tab.diff;
  const fromSel = h('select', null, revOpts(df?.from ?? rows[0].revision));
  const toSel = h('select', null, revOpts(df?.to ?? sess.revision));
  const out = [section(`Edit history — ${tab.label}`, toolbar,
    h('p', { class: 'muted' }, 'Undo / Redo move the session pointer (Ctrl+Z / Ctrl+Y). Applying an edit after Undo drops the redo tail. Deltas are the engine’s DeltaResult; pct null shows —.'),
    list),
  section('Diff', h('div', { class: 'row' }, 'from ', fromSel, ' to ', toSel,
    h('button', { disabled: !ready, onclick: () => sessionDiffFor(tab, Number(fromSel.value), Number(toSel.value)) }, 'Diff')),
  df ? diffSection(df) : h('p', { class: 'muted' }, 'Pick two revisions.'))];
  return out;
}

// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
function diffSection(df) {
  const v = diffView(df.result);
  return h('div', { class: 'diff' },
    h('h3', null, `revision ${fmtNum(df.from)} → ${fmtNum(df.to)}`),
    h('p', null, 'edits: ', v.edits.length ? v.edits.map((e) => [h('code', null, e), ' ']) : h('span', { class: 'muted' }, 'none')),
    h('p', null, 'build_diff: ', v.paths.length ? v.paths.map((x) => [h('code', null, x), ' ']) : h('span', { class: 'muted' }, 'none')),
    v.rows.length ? h('table', { class: 'grid diff-deltas' },
      h('thead', null, h('tr', null, ['stat', 'from', 'to', 'delta', 'pct'].map((c) => h('th', null, c)))),
      h('tbody', null, v.rows.map((r) => h('tr', { 'data-stat': r.stat }, h('th', null, r.stat),
        [r.from, r.to, r.delta, r.pct].map((c) => h('td', { class: 'num', title: c.title || null }, c.text)))))) : null);
}

/** Run an export for the Export panel; the result text is kept on the tab. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function doExport(tab) {
  const ex = tab.exp;
  const revision = ex.source === 'committed' ? null : ex.source === 'current' ? tab.session?.revision : Number(ex.source);
  await guarded(`export ${ex.format}`, async () => {
    const r = await runExport(S.client, ex.format, tab.build_id, tab.session, revision);
    ex.out = { ...r, name: exportFileName(tab.label, r.format, r.revision), from: revision === null || revision === undefined ? 'committed build' : `session ${tab.session.id} revision ${revision}` };
    ex.copied = false;
    record(tab, 'export', r.result);
  });
}

// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7, CAP-11#7.2
function viewExport() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Export', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ex = tab.exp ?? (tab.exp = { format: 'xml', source: 'committed', out: null, rt: null, keep: false });
  const fmts = exportFormatOptions(S.caps);
  if (!ex.format || !fmts.some((f) => f.format === ex.format && f.available)) ex.format = 'xml';
  if (!ex.source || (ex.source !== 'committed' && !tab.session)) ex.source = 'committed';
  const ready = S.conn === 'ready';
  const sources = [['committed', 'committed build'], ...(tab.session ? [['current', `session revision ${fmtNum(tab.session.revision)} (current)`],
    ...tab.session.history.filter((x) => x.revision !== tab.session.revision).map((x) => [String(x.revision), `session revision ${fmtNum(x.revision)}`])] : [])];
  const ta = ex.out ? h('textarea', { rows: 12, readonly: true, spellcheck: 'false', class: 'export-text' }, ex.out.text) : null;
  const canRoundTrip = ready && ['load', 'summary', 'drop'].every((m) => S.client?.supports(m));
  return [section(`Export & round-trip — ${tab.label}`,
    h('div', { class: 'row' },
      h('label', null, 'format ', h('select', { onchange: (ev) => { ex.format = ev.target.value; UI.render(); } },
        fmts.map((f) => h('option', { value: f.format, selected: ex.format === f.format, disabled: !f.available }, f.available ? f.label : `${f.label} (not advertised)`)))),
      h('label', null, 'from ', h('select', { onchange: (ev) => { ex.source = ev.target.value; UI.render(); } },
        sources.map(([v, l]) => h('option', { value: v, selected: ex.source === v }, l)))),
      h('button', { disabled: !ready, onclick: () => doExport(tab) }, 'Export'),
      h('button', { disabled: !canRoundTrip, title: 'export, re-import via load as a temporary build, and compare both summaries', onclick: () => UI.doRoundTrip(tab) }, 'Round-trip check'),
      h('label', { title: 'keep the re-imported build on the server instead of dropping it' }, h('input', { type: 'checkbox', checked: !!ex.keep, onchange: (ev) => { ex.keep = ev.target.checked; } }), ' keep re-imported build')),
    h('p', { class: 'muted' }, 'Export works from the committed build or any edit-session revision without committing (CAP-13 §6.4). GGG JSON / .build appear when the server advertises them in capabilities.export_formats.')),
  UI.roundTripSection(tab),
  ex.out ? section(`${EXPORT_FORMATS.find(([f]) => f === ex.out.format)?.[1] ?? ex.out.format} — ${ex.out.from}`,
    h('div', { class: 'row' },
      h('button', { onclick: async () => { ex.copied = await copyText(ex.out.text, ta); UI.render(); } }, 'Copy'),
      h('button', { onclick: () => downloadText(ex.out.text, ex.out.name, ex.out.format) }, `Download ${ex.out.name}`),
      ex.copied ? badge('copied', 'ok') : null, badge(`${ex.out.text.length} chars`, 'info')),
    ta) : null];
}

Object.assign(UI, { loadSummary });

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// M3 · live hover delta, Node Power heatmap + Power Report, swap tester / upgrade ranker, changed-elsewhere banner
// (SDK calls; every number is an SDK field via fmtNum)
// ---------------------------------------------------------------------------

/** True when canvas hovers request live deltas (hover_delta advertised, connected, toolbar toggle on). */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#6.7
function hoverDeltaOn(tab) {
  return S.conn === 'ready' && tab?.tree?.liveDelta !== false && hoverDeltaState(S.caps).state === 'ready';
}

/** hover_delta for a hovered node, cached per (build, snapshot, mode, node); skipped nodes are cached as such. */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#7, CAP-11#5.5
async function requestHoverDelta(tab, id) {
  const tv = tab.tree;
  const key = detailKey(tab, id);
  if (tv.hovers.has(key)) return tv.hovers.get(key);
  const plan = hoverPlan(tv.data.stateIdx.get(id), tv.data.index.get(id));
  try {
    const out = await fetchHoverDelta(S.client, { build: tab.build_id, session: tab.session, mode: tv.data.mode }, id, plan);
    if (out.status === 'superseded') return out;
    tv.hovers.set(key, out);
    if (Array.isArray(out.result?.diagnostics) && out.result.diagnostics.length) tab.diagsBy[`hover_delta ${id}`] = out.result.diagnostics;
    return out;
  } catch (e) {
    if (e?.code === 'transport') onLost(e.message);
    const out = { status: 'error', error: { code: e?.code ?? 'error', message: e?.message ?? String(e) } };
    tv.hovers.set(key, out);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:hover_delta ${id}`, e?.message ?? String(e), e?.data);
    return out;
  }
}

/** Red Flag badges verbatim (`code: subject value / limit`, message on hover); "no red flags" when the list is empty. */
// @spec CAP-13#6.2, CAP-13#6.5
function redFlagBadges(flags) {
  if (!flags.length) return h('div', { class: 'row flags' }, badge('no red flags', 'ok'));
  return h('div', { class: 'row flags' }, flags.map((f) => h('span', { class: `badge flag ${redFlagClass(f)}`, 'data-flag': f.code, title: f.message || null },
    `${RED_FLAG_LABELS[f.code] ?? f.code}: ${f.subject} `, h('span', { class: 'num', title: f.value.title || null }, f.value.text),
    ' / ', h('span', { class: 'num', title: f.limit.title || null }, f.limit.text))));
}

/** 5-Dimension Scorecard: compact (one line per dimension) for tooltips, full before/after/delta/pct table otherwise. */
// @spec CAP-13#6.2, CAP-09#5
function scorecardTable(dims, compact) {
  if (!dims.length) return null;
  const verdictClass = (v) => (v === 'better' ? 'ok' : v === 'worse' ? 'bad' : v === 'mixed' ? 'warn' : 'info');
  const head = (d) => [h('strong', null, d.label), ' ', badge(d.verdict || '—', verdictClass(d.verdict)), d.weakest ? [' ', badge('weakest', 'bad')] : null];
  if (compact) {
    return h('div', { class: 'scorecard compact' }, dims.map((d) => h('div', { class: 'sc-dim', 'data-dimension': d.dimension }, head(d), ' ',
      d.metrics.map((m) => h('span', { class: `chip sc-metric${m.weakest ? ' weakest' : ''}`, title: m.delta.title || null }, `${m.stat} `, h('strong', { class: 'num' }, m.delta.text),
        m.weakest ? ' (weakest)' : null)))));
  }
  return h('table', { class: 'grid scorecard' },
    h('thead', null, h('tr', null, ['dimension / stat', 'before', 'after', 'delta', 'pct'].map((c) => h('th', null, c)))),
    h('tbody', null, dims.map((d) => [
      h('tr', { class: 'sc-dim', 'data-dimension': d.dimension }, h('th', { colspan: 5 }, head(d))),
      d.metrics.map((m) => h('tr', { class: m.weakest ? 'weakest' : null, 'data-stat': m.stat },
        h('td', null, m.stat, m.weakest ? [' ', badge('weakest', 'bad')] : null),
        [m.before, m.after, m.delta, m.pct].map((c) => h('td', { class: 'num', title: c.title || null }, c.text)))),
    ])));
}

/** A what-if answer (hover or swap preview): action, path cost, engine deltas, Red Flags, Scorecard. */
// @spec CAP-13#5, CAP-13#6.2
function whatIfView(v, compact) {
  if (!v) return null;
  const act = v.action === 'remove' ? 'remove with orphans' : v.action === 'add' ? 'allocate path' : 'swap preview';
  return h('div', { class: 'whatif' },
    h('div', { class: 'row' }, badge(act, 'info'), v.action === 'add' ? ['path cost ', h('strong', { class: 'num', title: v.path_cost.title || null }, v.path_cost.text)] : null,
      v.action === 'remove' && v.orphans.length ? h('span', { class: 'muted' }, `orphans: ${v.orphans.join(', ')}`) : null),
    h('div', { class: 'row deltas' }, deltaList(v.deltas)),
    redFlagBadges(v.flags),
    scorecardTable(v.scorecard, compact));
}

/** Tooltip / side-panel live-delta block for node `id` (status only for nodes hover_delta is not asked about). */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#7
function hoverSection(tab, id, compact) {
  const tv = tab.tree;
  const plan = hoverPlan(tv.data.stateIdx.get(id), tv.data.index.get(id));
  if (!plan.call) return h('p', { class: 'muted hover-skip' }, badge(`no live delta: ${plan.reason}`, 'info'));
  const out = tv.hovers.get(detailKey(tab, id));
  if (!out) return h('p', { class: 'muted' }, 'hover_delta…');
  if (out.status === 'error') return h('p', null, badge(`rpc.${out.error.code}`, 'bad'), ' ', out.error.message);
  return whatIfView(out.view, compact);
}

// @spec CAP-13#4, CAP-13#5
function heatVS(tab) {
  if (!tab.heat) tab.heat = { ...defaultHeat(), ctl: null, progress: null, partial: [], result: null, status: '', error: null, selected: null, path: null, open: new Set() };
  return tab.heat;
}

/** The tab's heatmap / nodepower result when it belongs to the Snapshot shown (CAP-13 §7: older sweeps are discarded). */
// @spec CAP-13#4, CAP-13#6.3, CAP-13#7
function freshHeat(tab) {
  const r = tab?.heat?.result;
  return r && isCurrentResult(r, currentSnapshot(tab)) ? r : null;
}

/** Canvas overlay: node colour steps from the SDK scale and the ids of streamed partial rows; null when off. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.3
function heatOverlay(tab) {
  const hs = tab.heat;
  if (!hs || !hs.overlay) return null;
  const r = freshHeat(tab);
  const colors = r && r.scale ? heatColorMap(r.rows, r.scale, hs.per_point, hs.clampP95) : new Map();
  const partial = hs.ctl ? new Set(hs.partial.map((x) => normNodeId(x?.id)).filter((x) => x !== null)) : new Set();
  return colors.size || partial.size ? { colors, partial } : null;
}

/** Run the Node Power sweep (heatmap, else nodepower) for the tab's current revision; streams partial rows. */
// @spec CAP-13#5, CAP-13#6.3, CAP-13#7, CAP-11#5.3
async function runHeat(tab) {
  const hs = heatVS(tab);
  const method = sweepMethod(S.caps);
  if (!method) return;
  hs.ctl?.abort();
  const ctl = new AbortController();
  Object.assign(hs, { ctl, progress: null, partial: [], error: null, status: 'running', method });
  UI.render();
  try {
    const out = await runSweep(S.client, method, sweepSpec(hs, tab.build_id, tab.session), {
      signal: ctl.signal,
      onUpdate: ({ rows, progress }) => { if (hs.ctl !== ctl) return; hs.partial = rows; hs.progress = progress; UI.render(); scheduleTreePaint(); },
    });
    if (hs.ctl !== ctl) return;
    hs.status = out.status;
    if (out.status === 'done') {
      hs.result = out.result;
      hs.partial = [];
      hs.selected = null;
      hs.path = null;
      hs.open = new Set();
      record(tab, method, out.result);
    } else if (out.status === 'stale') {
      uiDiag('ui.stale_view', 'info', `${tab.label}:${method}`, `${method} answered for a superseded revision; discarded (run it again for the current revision)`);
    }
  } catch (e) {
    if (hs.ctl !== ctl) return;
    if (e?.code === 'transport') onLost(e.message);
    hs.status = 'error';
    hs.error = e;
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:${method}`, e?.message ?? String(e), e?.data);
  } finally {
    if (hs.ctl === ctl) hs.ctl = null;
    UI.render();
    scheduleTreePaint();
  }
}

/** Power Report row click: highlight its full path on the canvas and fit the view to it. */
// @spec CAP-13#5
function selectPowerRow(tab, row) {
  const hs = heatVS(tab);
  const ids = powerPathIds(row);
  hs.selected = row.id;
  hs.path = new Set(ids);
  if (tab.tree?.data) fitTo(tab, boundsOf(ids.map((id) => tab.tree.data.index.get(id)).filter(Boolean)));
  UI.render();
}

/** Streaming progress: a native `<progress>` bound to `done` / `total` plus the `done / total` text. */
// @spec CAP-13#6.2, CAP-13#6.3
function progressBar(p, running) {
  if (!p) return running ? h('span', { class: 'muted' }, 'running…') : null;
  return h('span', { class: 'progress-wrap' }, h('progress', { class: 'sweep-progress', max: String(p.total ?? 0), value: p.done ?? 0 }), ' ', h('span', { class: 'num' }, p.text));
}

/** Path-steps sub-table of a Power Report row (step-by-step power along the path, verbatim). */
// @spec CAP-13#5, CAP-13#6.2
function stepsTable(steps) {
  if (!steps.length) return h('p', { class: 'muted' }, 'No path_steps in the response.');
  return h('table', { class: 'grid steps' }, h('thead', null, h('tr', null, ['step', 'node', 'value', 'cumulative'].map((c) => h('th', null, c)))),
    h('tbody', null, steps.map((s) => h('tr', { 'data-node': String(s.id) }, h('td', { class: 'num' }, s.dist.text), h('td', null, s.name || String(s.id)),
      h('td', { class: 'num', title: s.value.title || null }, s.value.text), h('td', { class: 'num', title: s.cumulative.title || null }, s.cumulative.text)))));
}

/** Power Report table; rows in the given order; clicking a row highlights its path, the toggle expands path_steps. */
// @spec CAP-13#5, CAP-13#6.2
function powerTable(tab, rows, live) {
  const hs = tab.heat;
  const extra = rows.some((r) => r.offence || r.defence);
  const cols = ['rank', 'node', 'dist', 'value', 'per point', 'path value', ...(extra ? ['offence %', 'defence %'] : []), 'path'];
  const cellOf = (b) => h('td', { class: 'num', title: b?.title || null }, b ? b.text : '');
  return h('table', { class: `grid power${live ? ' partial' : ''}` },
    h('thead', null, h('tr', null, cols.map((c) => h('th', null, c)))),
    h('tbody', null, rows.map((r) => [
      h('tr', { class: `power-row${hs.selected === r.id ? ' selected' : ''}`, 'data-node': String(r.id), title: 'highlight this path on the canvas', onclick: () => selectPowerRow(tab, r) },
        cellOf(r.rank), h('td', null, r.name || String(r.id), r.alloc ? [' ', badge('allocated', 'ok')] : null), cellOf(r.dist), cellOf(r.value), cellOf(r.perPoint), cellOf(r.pathValue),
        extra ? [cellOf(r.offence), cellOf(r.defence)] : null,
        h('td', null, h('button', { onclick: (ev) => { ev.stopPropagation(); if (hs.open.has(r.id)) hs.open.delete(r.id); else hs.open.add(r.id); UI.render(); } },
          `${hs.open.has(r.id) ? '▾' : '▸'} ${r.steps.length || r.path.length} steps`))),
      hs.open.has(r.id) ? h('tr', { class: 'steps-row' }, h('td', { colspan: cols.length }, stepsTable(r.steps))) : null,
    ])));
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.3, CAP-13#6.7
function viewHeatmap() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Node Power heatmap', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const hs = heatVS(tab);
  const tv = treeVS(tab);
  const method = sweepMethod(S.caps);
  const ready = S.conn === 'ready' && !!method;
  const running = !!hs.ctl;
  if (!tv.data && !tv.loading && !tv.error && S.conn === 'ready') { tv.loading = true; queueMicrotask(() => loadTree(tab)); }
  const fresh = freshHeat(tab);
  const controls = h('div', { class: 'row heat-controls' },
    h('label', null, 'stat ', h('select', { 'data-control': 'stat', onchange: (ev) => { hs.stat = ev.target.value; UI.render(); } },
      HEAT_STATS.map((x) => h('option', { value: x, selected: hs.stat === x }, x)))),
    h('label', null, 'max depth ', h('input', { type: 'number', min: '0', step: '1', 'data-control': 'max_depth', placeholder: 'any', value: Number.isInteger(hs.max_depth) ? String(hs.max_depth) : '',
      onchange: (ev) => { const v = ev.target.value.trim(); hs.max_depth = v === '' ? null : Number(v); } })),
    h('label', null, h('input', { type: 'checkbox', 'data-control': 'per_point', checked: hs.per_point, onchange: (ev) => { hs.per_point = ev.target.checked; UI.render(); } }), ' per point'),
    h('label', null, h('input', { type: 'checkbox', 'data-control': 'allocated', checked: hs.allocated, onchange: (ev) => { hs.allocated = ev.target.checked; UI.render(); } }), ' allocated (removal value)'),
    h('label', null, h('input', { type: 'checkbox', checked: hs.clampP95, onchange: (ev) => { hs.clampP95 = ev.target.checked; UI.render(); scheduleTreePaint(); } }), ' clamp colours at p95'),
    h('label', null, h('input', { type: 'checkbox', checked: hs.overlay, onchange: (ev) => { hs.overlay = ev.target.checked; UI.render(); scheduleTreePaint(); } }), ' overlay on canvas'),
    h('button', { disabled: !ready || running, onclick: () => runHeat(tab) }, method ? `Run ${method}` : 'Run'),
    h('button', { disabled: !running, onclick: () => hs.ctl?.abort() }, 'Cancel'),
    progressBar(hs.progress, running),
    method === 'nodepower' ? badge('nodepower only: no colour scale (unavailable(heatmap))', 'warn') : null,
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));
  const legend = fresh?.scale ? h('div', { class: 'row heat-legend' }, h('span', { class: 'muted' }, `colour = ${heatField(fresh.scale, hs.per_point)} on [min, ${hs.clampP95 ? 'p95' : 'max'}]`),
    h('span', { class: 'ramp' }, Array.from({ length: HEAT_STEPS }, (_, i) => h('span', { class: `heat-swatch h${i}` }))),
    heatLegend(fresh.scale, fresh.stat).map((x) => h('span', { class: 'chip', 'data-field': x.field, title: x.title || null }, `${x.key} `, h('strong', { class: 'num' }, x.text)))) : null;
  const out = [section(`Node Power heatmap — ${tab.label}`, controls, legend,
    h('p', { class: 'muted' }, 'Engine values verbatim. Colour is a monotone map of the SDK scale field onto [scale.min, scale.max]; rows keep the engine’s rank order — nothing is re-ranked, divided per point or summed here. Unreached / filtered nodes are greyed.'),
    hs.status === 'cancelled' ? h('p', null, badge('cancelled', 'warn'), ` partial rows kept: ${hs.partial.length}`) : null,
    hs.error ? h('p', null, badge(`rpc.${hs.error.code ?? 'error'}`, 'bad'), ' ', hs.error.message) : null)];
  if (tv.data) {
    ensureTreeDom();
    readTreeColors();
    renderTreeSide(tab);
    scheduleTreePaint();
    out.push(T.root);
  } else {
    out.push(section('Passive tree', h('p', { class: 'muted' }, tv.error ? `tree failed: ${tv.error}` : 'Loading tree_layout and tree_state…')));
  }
  if (hs.partial.length && (running || hs.status === 'cancelled')) {
    out.push(section(`Partial rows (${hs.partial.length}, arrival order — not ranked)`, powerTable(tab, powerRowsView(hs.partial, hs.stat, 'partial'), true)));
  }
  if (fresh) {
    const rows = powerReportRows(fresh);
    out.push(section(`Power Report — ${fresh.stat ?? hs.stat} (${rows.length} rows)`,
      h('div', { class: 'row' }, ['candidates', 'evals', 'ms'].filter((k) => k in fresh).map((k) => h('span', { class: 'chip' }, `${k} `, h('strong', { class: 'num' }, fmtNum(fresh[k])))),
        errorDiagnostics(fresh).length ? badge('untrustworthy', 'bad') : null),
      rows.length ? powerTable(tab, rows, false) : h('p', { class: 'muted' }, 'No rows.')));
  } else if (hs.result && !running) {
    out.push(section('Power Report', h('p', null, badge('ui.stale_view', 'warn'), ' The last result belongs to an older revision; run the sweep again for the current one.')));
  }
  return out;
}

// @spec CAP-13#5
function upVS(tab) {
  if (!tab.up) {
    const main = Array.isArray(tab.groups?.groups) ? tab.groups.groups.find((g) => g.main)?.index : undefined;
    tab.up = { kind: 'item', slot: 'Helmet', slotManual: false, instant: true, index: 1, group: main ?? null, stat: 'CombinedDPS', text: '', preview: null, ctl: null, progress: null, partial: [], result: null, status: '', error: null, open: new Set() };
  }
  return tab.up;
}

/** Swap preview of the first pasted candidate through hover_delta (delta only; nothing is applied). */
// @spec CAP-13#5, CAP-13#6.3
async function runSwapPreview(tab) {
  const up = upVS(tab);
  const cand = parseCandidates(up.kind, up.text)[0];
  if (!cand) { uiDiag('ui.swap_empty', 'info', `${tab.label}:swap`, 'paste a candidate first'); UI.render(); return; }
  const edits = swapEdits(up.kind, cand, up);
  await guarded(`hover_delta ${up.kind}`, async () => {
    const out = await previewSwap(S.client, { build: tab.build_id, session: tab.session }, edits);
    if (out.status !== 'ok') return;
    up.preview = { ...out, edits, label: up.kind === 'item' ? itemCandidateLabel(cand) : cand };
    record(tab, 'hover_delta', out.result);
  });
}

/** Rank every pasted (or server-enumerated) candidate with `upgrade`, streaming progress; Cancel aborts. */
// @spec CAP-13#5, CAP-13#6.3, CAP-09#9
async function runUpgradeRank(tab) {
  const up = upVS(tab);
  up.ctl?.abort();
  const ctl = new AbortController();
  Object.assign(up, { ctl, progress: null, partial: [], error: null, status: 'running' });
  UI.render();
  try {
    const list = parseCandidates(up.kind, up.text);
    const out = await runUpgrade(S.client, upgradeCandidates(up.kind, list, up), upgradeSpec(up.kind, up, tab.build_id, tab.session), {
      signal: ctl.signal,
      onUpdate: ({ rows, progress }) => { if (up.ctl !== ctl) return; up.partial = rows; up.progress = progress; UI.render(); },
    });
    if (up.ctl !== ctl) return;
    up.status = out.status;
    if (out.status === 'done') { up.result = out.result; up.partial = []; up.open = new Set(); record(tab, 'upgrade', out.result); }
  } catch (e) {
    if (up.ctl !== ctl) return;
    if (e?.code === 'transport') onLost(e.message);
    up.status = 'error';
    up.error = e;
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:upgrade`, e?.message ?? String(e), e?.data);
  } finally {
    if (up.ctl === ctl) up.ctl = null;
    UI.render();
  }
}

/** "Apply to session": the candidate's CAP-09 edits as one session edit (CAP-13 §6.4); previews and rankings go stale. */
// @spec CAP-13#5, CAP-13#6.4
async function applySwap(tab, edits, label) {
  if (!edits.length) return;
  await sessionEdit(tab, edits, `apply ${label}`);
  const up = upVS(tab);
  up.preview = null;
}

/** Upgrade ranking table: rank, label, engine value, deltas, Red Flags, expandable Scorecard, Apply to Session. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4
function upgradeTable(tab, rows, live) {
  const up = tab.up;
  const canApply = S.conn === 'ready' && editSessionState(S.caps).state === 'ready';
  return h('table', { class: `grid upgrade${live ? ' partial' : ''}` },
    h('thead', null, h('tr', null, ['rank', 'candidate', 'value', 'deltas', 'red flags', ''].map((c) => h('th', null, c)))),
    h('tbody', null, rows.map((r) => [
      h('tr', { 'data-candidate': r.id },
        h('td', { class: 'num' }, r.rank.text), h('td', null, r.label, r.requirementsFailed.length ? [' ', badge(`requirements: ${r.requirementsFailed.join(', ')}`, 'bad')] : null),
        h('td', { class: 'num', title: r.value.title || null }, r.value.text), h('td', null, deltaList(r.deltas)), h('td', null, redFlagBadges(r.flags)),
        h('td', null,
          h('button', { onclick: () => { if (up.open.has(r.id)) up.open.delete(r.id); else up.open.add(r.id); UI.render(); } }, up.open.has(r.id) ? 'Hide scorecard' : 'Scorecard'),
          live ? null : h('button', { disabled: !canApply || !r.edits.length, title: canApply ? 'apply as an edit-session edit' : unavailableLabel(editSessionState(S.caps)), onclick: () => applySwap(tab, r.edits, r.label) }, 'Apply to Session'))),
      up.open.has(r.id) ? h('tr', null, h('td', { colspan: 6 }, scorecardTable(r.scorecard, false))) : null,
    ])));
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4, CAP-13#6.7
function viewUpgrade() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Swap tester & upgrades', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const up = upVS(tab);
  const hd = hoverDeltaState(S.caps);
  const ug = featureState(S.caps, 'upgrade');
  const ready = S.conn === 'ready';
  const running = !!up.ctl;
  const groups = Array.isArray(tab.groups?.groups) ? tab.groups.groups : [];
  const placeholder = { item: 'Paste PoE2 item text (in game: Ctrl+C or Ctrl+Alt+C on the item); several items are split on "Item Class:" or blank lines', rune: 'One rune or soul core per line (e.g. Greater Storm Rune)',
    anoint: 'One notable per line; leave empty to rank the server’s anoint list', support: 'One support gem per line; leave empty to rank the server’s support list' }[up.kind];
  const controls = h('div', { class: 'row swap-controls' },
    h('label', null, 'kind ', h('select', { onchange: (ev) => { up.kind = ev.target.value; up.preview = null; UI.render(); } }, SWAP_KINDS.map(([k, l]) => h('option', { value: k, selected: up.kind === k }, l)))),
    up.kind === 'item' || up.kind === 'rune' ? h('label', null, 'slot ', h('input', { type: 'text', value: up.slot, size: 10, onchange: (ev) => { up.slot = ev.target.value.trim() || 'Helmet'; up.slotManual = true; UI.render(); } })) : null,
    up.kind === 'rune' ? h('label', null, 'socket ', h('input', { type: 'number', min: '1', step: '1', value: String(up.index), onchange: (ev) => { const v = Number(ev.target.value); up.index = Number.isInteger(v) && v >= 1 ? v : 1; } })) : null,
    up.kind === 'support' ? h('label', null, 'group ', h('select', { onchange: (ev) => { up.group = Number(ev.target.value); } },
      groups.map((g) => h('option', { value: String(g.index), selected: up.group === g.index }, `#${g.index} ${g.label ?? ''}`)))) : null,
    h('label', null, 'rank by ', h('select', { onchange: (ev) => { up.stat = ev.target.value; } }, UPGRADE_STATS.map((x) => h('option', { value: x, selected: up.stat === x }, x)))));
  const ta = h('textarea', { rows: up.kind === 'item' ? 8 : 4, spellcheck: 'false', placeholder, oninput: (ev) => { up.text = ev.target.value; },
    onpaste: (ev) => { const el = ev.target; setTimeout(() => onSwapPaste(tab, el.value), 0); } }, up.text);
  const clipRow = up.kind === 'item' ? h('div', { class: 'row' },
    h('button', { disabled: !ready, title: 'read PoE2 item text from the system clipboard', onclick: () => pasteFromClipboard(tab) }, 'Paste from clipboard'),
    h('label', { title: 'preview the first pasted item immediately (hover_delta)' }, h('input', { type: 'checkbox', checked: !!up.instant, onchange: (ev) => { up.instant = ev.target.checked; } }), ' instant preview'),
    up.slotManual ? h('button', { class: 'src-link', onclick: () => { up.slotManual = false; onSwapPaste(tab, up.text); } }, 'use detected slot') : null) : null;
  const actions = h('div', { class: 'row' },
    h('button', { disabled: !ready || hd.state !== 'ready', title: hd.state === 'ready' ? 'hover_delta of the first candidate' : unavailableLabel(hd), onclick: () => runSwapPreview(tab) }, 'Preview first candidate'),
    unavailableChip(hd),
    h('button', { disabled: !ready || ug.state !== 'ready' || running, title: ug.state === 'ready' ? 'rank all candidates with upgrade' : unavailableLabel(ug), onclick: () => runUpgradeRank(tab) }, 'Rank candidates'),
    h('button', { disabled: !running, onclick: () => up.ctl?.abort() }, 'Cancel'),
    unavailableChip(ug), progressBar(up.progress, running),
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));
  const out = [section(`Swap tester & upgrades — ${tab.label}`, controls, clipRow, ta, clipboardHint(up), actions,
    h('p', { class: 'muted' }, 'Previews and rankings are engine answers for this revision only; nothing changes until Apply to Session (then Commit in Edit history). Scorecard and Red Flags are shown verbatim.'),
    up.status === 'cancelled' ? h('p', null, badge('cancelled', 'warn'), ` partial rows kept: ${up.partial.length}`) : null,
    up.error ? h('p', null, badge(`rpc.${up.error.code ?? 'error'}`, 'bad'), ' ', up.error.message) : null)];
  const pv = up.preview && isCurrentResult(up.preview.result, currentSnapshot(tab)) ? up.preview : null;
  if (pv) {
    const canApply = ready && editSessionState(S.caps).state === 'ready';
    out.push(section(`Preview — ${pv.label}`, whatIfView(pv.view, false),
      h('div', { class: 'row' }, h('button', { disabled: !canApply, title: canApply ? 'apply as an edit-session edit' : unavailableLabel(editSessionState(S.caps)), onclick: () => applySwap(tab, pv.edits, pv.label) }, 'Apply to Session'),
        h('code', null, pv.edits.map(editSummary).join(' ; ').slice(0, 160)))));
  }
  if (up.partial.length && (running || up.status === 'cancelled')) {
    out.push(section(`Partial ranking (${up.partial.length}, arrival order)`, upgradeTable(tab, upgradeRowsView(up.partial, up.stat, 'partial'), true)));
  }
  const res = up.result && isCurrentResult(up.result, currentSnapshot(tab)) ? up.result : null;
  if (res) {
    const rows = upgradeRowsView(res.rows, res.stat);
    out.push(section(`Upgrade ranking — ${res.kind ?? up.kind} by ${res.stat ?? up.stat} (${rows.length})`,
      h('div', { class: 'row' }, ['candidates', 'evals', 'skipped'].filter((k) => k in res).map((k) => h('span', { class: 'chip' }, `${k} `, h('strong', { class: 'num' }, fmtNum(res[k]))))),
      rows.length ? upgradeTable(tab, rows, false) : h('p', { class: 'muted' }, 'No rows.')));
  }
  return out;
}

/** Subscribe to snapshot_changed after connecting (WebSocket + `subscribe` advertised). */
// @spec CAP-13#6.4, CAP-13#6.7
async function startSubscription() {
  try { S.subscription?.unsubscribe?.(); } catch { /* ignore */ }
  S.subscription = null;
  if (!shouldSubscribe(S.client)) {
    if (subscribeState(S.caps).state === 'ready') uiDiag('ui.feature_unavailable', 'info', 'build changed elsewhere', 'subscribe needs the WebSocket transport (#transport=ws); the changed-elsewhere banner is off');
    return;
  }
  try { S.subscription = await subscribeChanges(S.client, onSnapshotChanged); } catch (e) {
    if (!e?.stale) uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', 'subscribe', e?.message ?? String(e), e?.data);
  }
}

/** snapshot_changed from another client: flag every affected tab; edits are never overwritten or merged. */
// @spec CAP-13#6.4
function onSnapshotChanged(n) {
  let hit = false;
  for (const tab of S.tabs) {
    if (!foreignChange(n, tab, S.own)) continue;
    tab.elsewhere = { snapshot_id: n.snapshot_id, cause: n.cause ?? '' };
    hit = true;
    uiDiag('ui.stale_view', 'info', tab.label, `build changed elsewhere (${n.cause ?? 'snapshot_changed'} → ${n.snapshot_id})${tab.session ? `; session ${tab.session.id} is kept unchanged` : ''}`);
  }
  if (hit) UI.render();
}

/** Banner action: start a new edit session on the latest committed Snapshot (the old session stays on the server). */
// @spec CAP-13#6.4, CAP-11#5.3
async function openLatestSession(tab) {
  tab.elsewhere = null;
  tab.session = null;
  tab.diff = null;
  await guarded(`session_open ${tab.label} (latest)`, async () => {
    tab.info = await S.client.info(tab.build_id);
    record(tab, 'info', tab.info);
    tab.session = await openEditSession(S.client, tab.build_id);
    await afterRevisionChange(tab);
  });
}

/** "Build changed elsewhere" banner (CAP-13 §6.4) for the active tab, or null. */
// @spec CAP-13#6.4
function elsewhereSection(tab) {
  const b = elsewhereBanner(tab);
  if (!b) return null;
  return h('section', { class: 'card elsewhere', role: 'alert' },
    h('p', null, h('strong', null, 'Build changed elsewhere: '), `another client published Snapshot `, h('code', null, String(b.snapshot_id)),
      b.cause ? [' (', h('code', null, b.cause), ')'] : null, '. ',
      b.session ? `Your session ${b.session.id} (revision ${fmtNum(b.session.revision)}) is unchanged and was not merged.` : 'The views below show the older Snapshot.'),
    h('div', { class: 'row' },
      h('button', { disabled: S.conn !== 'ready', onclick: () => (b.session ? openLatestSession(tab) : (() => { tab.elsewhere = null; return guarded(`refresh ${tab.label}`, async () => { await refreshTab(tab); await afterRevisionChange(tab); }); })()) }, b.action),
      b.session && panelState(PANELS.find((p) => p.id === 'export'), S.caps).state === 'ready'
        ? h('button', { onclick: () => { tab.exp = { ...(tab.exp ?? {}), source: 'current' }; S.panel = 'export'; UI.render(); } }, 'Export my revision first') : null,
      h('button', { onclick: () => { tab.elsewhere = null; UI.render(); } }, 'Dismiss')));
}

// ---------------------------------------------------------------------------
// M4 · corpus browser, export round-trip check, clipboard swap paste, transport / WASM status (SDK calls only)
// ---------------------------------------------------------------------------

// @spec CAP-13#5, CAP-12#6.1
function corpusVS() {
  if (!S.corpus) S.corpus = { manifest: null, source: '', errors: null, f: { tag: '', phase: '', text: '', gate: '' } };
  return S.corpus;
}

/** Read a picked corpus.json and merge it into the browser (tags, gating phase, expected facts). */
// @spec CAP-13#5, CAP-12#6.1
async function pickManifest(file) {
  const cv = corpusVS();
  let m;
  try { m = JSON.parse(await readFile(file)); } catch (e) {
    cv.errors = [{ path: '$', message: `not JSON: ${e?.message ?? e}` }];
    uiDiag('ui.report_invalid', 'error', file.name, `corpus manifest is not JSON: ${e?.message ?? e}`);
    UI.render();
    return;
  }
  const v = validateManifest(m);
  cv.source = file.name;
  if (!v.ok) {
    cv.manifest = null; cv.errors = v.errors;
    uiDiag('ui.report_invalid', 'error', file.name, `corpus manifest failed ${CORPUS_SCHEMA} validation at ${v.errors[0].path}: ${v.errors[0].message}`, v.errors);
  } else { cv.manifest = m; cv.errors = null; }
  UI.render();
}

/** Corpus browser: server fixtures + optional manifest, archetype / phase / gate filters, gate status, one-click load. */
// @spec CAP-13#5, CAP-13#6.7, CAP-12#6.1, CAP-12#12
function viewCorpus() {
  const cv = corpusVS();
  const ready = S.conn === 'ready';
  const report = S.parity.report;
  const rows = mergeCorpus(S.fixtures, cv.manifest);
  const shown = filterCorpus(rows, cv.f, report);
  const tags = corpusArchetypes(rows);
  const phases = [...new Set(rows.map((r) => r.gating_phase).filter((p) => p !== null))].sort((a, b) => a - b);
  const sel = (key, opts, label) => h('label', null, `${label} `, h('select', { onchange: (ev) => { cv.f[key] = ev.target.value; UI.render(); } },
    opts.map(([v, l]) => h('option', { value: v, selected: String(cv.f[key]) === String(v) }, l))));
  const manifestInput = h('input', { type: 'file', accept: '.json', onchange: async (ev) => { const f = ev.target.files?.[0]; if (f) await pickManifest(f); } });
  const controls = h('div', { class: 'row corpus-controls' },
    sel('tag', [['', 'all'], ...tags.map((t) => [t, t])], 'archetype'),
    sel('phase', [['', 'all'], ...phases.map((p) => [String(p), `Phase ${p}`])], 'gating phase'),
    sel('gate', [['', 'all'], ['pass', 'gate pass'], ['fail', 'gate fail'], ['not_in_report', 'not in report'], ['no_report', 'no report']], 'gate'),
    h('input', { type: 'search', placeholder: 'filter id / label', value: cv.f.text, oninput: (ev) => { cv.f.text = ev.target.value; UI.render(); } }),
    h('button', { disabled: !ready, onclick: () => guarded('fixtures', async () => { await loadFixtures(); }) }, 'Refresh'));
  const head = h('div', { class: 'row' },
    h('span', { class: 'chip' }, 'entries ', h('strong', null, String(rows.length))),
    h('span', { class: 'chip' }, 'loadable ', h('strong', null, String(rows.filter((r) => r.loadable).length))),
    h('span', { class: 'chip' }, 'shown ', h('strong', null, String(shown.length))),
    report ? badge(`parity report: ${reportVerdict(report.verdict)}${report.header?.phase !== undefined ? ` · phase ${report.header.phase}` : ''}`, reportVerdict(report.verdict) === 'green' ? 'ok' : 'bad')
      : badge('no parity report loaded (Parity diff panel or `pob2 ui --report`)', 'info'),
    cv.manifest ? badge(`manifest: ${cv.source} (${cv.manifest.entries.length})`, 'ok') : null);
  const table = shown.length ? h('table', { class: 'grid corpus' },
    h('thead', null, h('tr', null, ['entry', 'format', 'gating phase', 'archetypes', 'expected', 'phase gate', ''].map((c) => h('th', null, c)))),
    h('tbody', null, shown.map((r) => {
      const st = corpusGateStatus(report, r.id);
      const gb = gateBadge(st);
      const ex = r.expected;
      return h('tr', { 'data-corpus': r.id, class: st.state === 'fail' ? 'untrusted' : null },
        h('td', null, h('strong', null, r.id), r.label !== r.id ? h('div', { class: 'muted' }, r.label) : null,
          r.coverage_reason ? h('div', { class: 'muted small' }, r.coverage_reason) : null),
        h('td', null, r.format ? badge(r.format) : '—'),
        h('td', { class: 'num' }, r.gating_phase === null ? '—' : String(r.gating_phase)),
        h('td', null, r.archetype_tags.length ? r.archetype_tags.map((t) => h('button', { class: `chip tag ${cv.f.tag === t ? 'active' : ''}`, onclick: () => { cv.f.tag = cv.f.tag === t ? '' : t; UI.render(); } }, t)) : '—'),
        h('td', null, ex ? [ex.class, ex.ascendancy].filter(Boolean).join(' / ') + (ex.level !== undefined ? ` ${ex.level}` : '') : '—',
          ex && ex.socket_groups !== undefined ? h('div', { class: 'muted' }, `${ex.socket_groups} socket groups`) : null),
        h('td', null, h('span', { class: `badge ${gb.kind}`, title: st.failing.length ? `failing: ${st.failing.join(', ')}` : null }, gb.text),
          st.state === 'fail' || st.state === 'pass' ? h('button', { class: 'src-link', onclick: () => { S.parity.f.entry = r.id; S.panel = 'parity'; UI.render(); } }, 'metrics') : null),
        h('td', null, h('button', { disabled: !ready || !r.loadable, title: r.loadable ? 'load into a new tab' : 'listed in the manifest but not served by this server', onclick: () => loadFixture(r.entry) }, 'Load into tab')));
    }))) : h('p', { class: 'muted' }, S.fixtures === null && !cv.manifest ? 'No corpus served (start with `pob2 ui --corpus DIR`) and no manifest picked.' : 'No entries match the filters.');
  return [
    section('Corpus browser', head, controls,
      h('div', { class: 'row' }, 'corpus manifest (corpus.json, optional: archetype tags, gating phase, expected facts) ', manifestInput),
      cv.errors ? h('p', null, badge('ui.report_invalid', 'bad'), ` ${cv.errors[0].path}: ${cv.errors[0].message}`) : null,
      h('p', { class: 'muted' }, 'Gate status counts metric verdicts of the loaded ParityReport for each corpus id; values are never recomputed. Load opens the fixture in a new tab through the SDK.')),
    section(`Entries (${shown.length})`, table),
  ];
}

/** Round-trip check of the export panel's format and source: export → load → compare summaries via the SDK. */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-13#10.4
async function doRoundTrip(tab) {
  const ex = tab.exp;
  const revision = ex.source === 'committed' ? null : ex.source === 'current' ? tab.session?.revision : Number(ex.source);
  await guarded(`round-trip ${ex.format}`, async () => {
    const rt = await runRoundTrip(S.client, ex.format, tab.build_id, tab.session, revision, { keep: ex.keep });
    ex.rt = { ...rt, from: revision === null || revision === undefined ? 'committed build' : `session ${tab.session.id} revision ${revision}` };
    record(tab, 'export', rt.export);
    if (rt.kept) await refreshServerBuilds();
    if (!rt.ok) uiDiag('ui.round_trip_mismatch', 'warning', `${tab.label}:export`, `${ex.format} round trip: ${roundTripView(rt).mismatched.length} of ${rt.comparison.total} summary fields differ after re-import`);
  });
}

/** Round-trip result section: verdict, counts, mismatching rows first (raw original / re-imported values). */
// @spec CAP-13#6.2, CAP-13#10.4
function roundTripSection(tab) {
  const ex = tab.exp;
  if (!ex.rt) return null;
  const v = roundTripView(ex.rt);
  const table = (rows) => h('table', { class: 'grid roundtrip' },
    h('thead', null, h('tr', null, ['summary field', 'original', 're-imported', ''].map((c) => h('th', null, c)))),
    h('tbody', null, rows.map((r) => h('tr', { class: r.match ? null : 'untrusted', 'data-path': r.path },
      h('td', null, h('code', null, r.path)), h('td', { class: 'num', title: r.original.title || null }, r.original.text),
      h('td', { class: 'num', title: r.reimported.title || null }, r.reimported.text),
      h('td', null, r.match ? badge('identical', 'ok') : badge(r.missing ? `missing in ${r.missing}` : 'differs', 'bad'))))));
  return section(`Round trip — ${EXPORT_FORMATS.find(([f]) => f === v.format)?.[1] ?? v.format} of the ${ex.rt.from}`,
    h('div', { class: 'row' },
      badge(v.ok ? `round trip OK · ${v.matched}/${v.total} summary fields identical` : `round trip MISMATCH · ${v.mismatched.length} of ${v.total} fields differ`, v.ok ? 'ok big' : 'bad big'),
      badge(`re-imported as load {${v.member}}`, 'info'), v.kept ? badge(`kept as ${v.loaded}`, 'warn') : badge('temporary build dropped', 'info')),
    v.mismatched.length ? table(v.mismatched) : null,
    h('details', null, h('summary', null, `All ${v.total} compared fields`), table(v.rows)),
    h('p', { class: 'muted' }, 'Both summaries are engine responses; fields are compared for exact identity (no tolerance, no arithmetic). Identity fields (build / snapshot ids, names, diagnostics) are skipped.'));
}

/** Swap tester: apply the pasted clipboard item's slot hint (unless the user chose a slot) and preview instantly. */
// @spec CAP-13#5, CAP-13#6.3, CAP-02#7
async function onSwapPaste(tab, text) {
  const up = upVS(tab);
  up.text = text;
  if (up.kind !== 'item') { UI.render(); return; }
  const first = splitItemCandidates(text)[0] ?? '';
  const info = parseClipboardItem(first);
  if (info.clipboard && info.slot && !up.slotManual) up.slot = info.slot;
  up.preview = null;
  UI.render();
  if (up.instant && first && S.conn === 'ready' && hoverDeltaState(S.caps).state === 'ready') await runSwapPreview(tab);
}

/** "Paste from clipboard": read the system clipboard (PoE2 Ctrl+C / Ctrl+Alt+C text) into the swap tester. */
// @spec CAP-13#5, CAP-02#7
async function pasteFromClipboard(tab) {
  let text = '';
  try { text = await navigator.clipboard.readText(); } catch (e) {
    uiDiag('ui.clipboard_unavailable', 'info', `${tab.label}:swap`, `clipboard read was refused (${e?.message ?? e}); paste into the text box with Ctrl+V instead`);
    UI.render();
    return;
  }
  if (!text.trim()) { uiDiag('ui.swap_empty', 'info', `${tab.label}:swap`, 'the clipboard is empty; copy an item in game with Ctrl+C (or Ctrl+Alt+C)'); UI.render(); return; }
  await onSwapPaste(tab, text);
}

/** Clipboard detection hint row under the swap tester text box. */
// @spec CAP-13#5, CAP-02#7
function clipboardHint(up) {
  if (up.kind !== 'item' || !up.text.trim()) return h('p', { class: 'muted' }, 'Copy an item in game with Ctrl+C (or Ctrl+Alt+C for the advanced view) and press Paste from clipboard, or paste with Ctrl+V. The slot is detected from "Item Class:".');
  const cands = splitItemCandidates(up.text);
  const info = parseClipboardItem(cands[0]);
  return h('div', { class: 'row clip-hint' },
    info.clipboard ? badge(info.advanced ? 'PoE2 item (Ctrl+Alt+C advanced)' : 'PoE2 item (Ctrl+C)', 'ok') : badge('plain item text', 'info'),
    info.rarity ? badge(info.rarity, 'info') : null, info.name ? h('strong', null, info.name) : null,
    info.base && info.base !== info.name ? h('span', { class: 'muted' }, info.base) : null,
    info.itemClass ? (info.slot ? badge(`${info.itemClass} → slot ${info.slot}${up.slotManual && up.slot !== info.slot ? ` (you chose ${up.slot})` : ''}`, up.slotManual && up.slot !== info.slot ? 'warn' : 'ok')
      : badge(`${info.itemClass}: no slot hint, choose one`, 'warn')) : null,
    cands.length > 1 ? badge(`${cands.length} candidates`, 'info') : null);
}

/** In-page engine handle for WASM mode (provided by the `pob2 ui --wasm` page), or null. */
// @spec CAP-13#5, CAP-11#5.4
function wasmEngine() {
  const e = globalThis.pob2Engine;
  return e && typeof e.call === 'function' ? e : null;
}

// @spec CAP-13#6.6
function currentTransportStatus() {
  return transportStatus(S.caps, S.client?.transport ?? S.transport,
    { hasWasm: typeof WebAssembly === 'object', engine: wasmEngine(), isolated: globalThis.crossOriginIsolated === true });
}

/** Switch transport in place (the launch token stays in memory; tabs reopen from the new engine's builds). */
// @spec CAP-13#5, CAP-13#6.6, CAP-11#5.4
async function switchTransport(t) {
  if (t === (S.client?.transport ?? S.transport)) return;
  const st = currentTransportStatus();
  if (t === 'wasm' && st.wasm.state !== 'ready') {
    uiDiag('ui.feature_unavailable', 'info', 'WASM mode', `WASM transport unavailable: ${st.wasm.reason}`);
    UI.render();
    return;
  }
  try { S.subscription?.unsubscribe?.(); } catch { /* ignore */ }
  S.subscription = null;
  S.client?.close();
  S.tabs = []; S.active = -1; S.serverBuilds = []; S.fixtures = null; S.caps = null;
  S.transport = t;
  S.client = UI.makeClient(t);
  await connect();
}

/** Connection bar: transport selector, WASM readiness chip, pack hash and tree versions from capabilities. */
// @spec CAP-13#4, CAP-13#6.6
function transportBar() {
  const st = currentTransportStatus();
  const cur = S.client?.transport ?? S.transport ?? 'http';
  return [
    h('label', { class: 'chip transport', title: 'transport (CAP-11 §5.4)' }, 'transport ',
      h('select', { onchange: (ev) => switchTransport(ev.target.value) },
        [['http', 'loopback-http'], ['ws', 'loopback-ws'], ['wasm', 'wasm (in-page)']].map(([v, l]) => h('option', { value: v, selected: cur === v, disabled: v === 'wasm' && st.wasm.state !== 'ready' && cur !== 'wasm' }, l)))),
    h('span', { class: `chip wasm ${st.wasm.state === 'ready' ? 'ok' : ''}`, title: `${st.wasm.reason || 'in-page engine loaded'}; ${st.wasm.threads}` },
      st.wasm.state === 'ready' ? `wasm ready · ${cur === 'wasm' ? st.wasm.threads.split(' ')[0] : 'available'}` : 'wasm unavailable'),
    st.pack_hash ? h('span', { class: 'chip', title: `tree versions: ${st.tree_versions.join(', ')}` }, `pack ${st.pack_hash.slice(0, 12)}`) : null,
  ];
}

Object.assign(UI, { doRoundTrip, freshHeat, heatOverlay, hoverDeltaOn, hoverSection, requestHoverDelta, roundTripSection, startSubscription });

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Phase 10 · PoE2 Realism, Encyclopedia, Build Authoring, Combo / APL & Optimizer views (SDK calls only)
// ---------------------------------------------------------------------------

/** Bind a single number cell with full 17-digit tooltip. */
// @spec CAP-13#6.2
function p10NumCell(b, unit = '') {
  return h('td', { class: 'num', 'data-field': b.field, title: b.title || null }, b.text, unit && b.text !== '—' ? h('span', { class: 'unit' }, unit) : null);
}

/** Bind a single metric row (`label`, bound value, optional unit). */
// @spec CAP-13#6.2
function p10MetricRow(label, b, unit = '') {
  return h('tr', null, h('th', null, label), p10NumCell(b, unit));
}

// @spec CAP-13#5, CAP-08#6.11
function realismVS(tab) {
  if (!tab.realism) tab.realism = { scenario: 'single-boss', slam_interval: 4, result: undefined, tried: '', loading: false, error: null };
  return tab.realism;
}

/** Load `realism` for the active build / session revision and current scenario / slam interval. */
// @spec CAP-13#5, CAP-08#6.11
async function loadRealism(tab) {
  const rv = realismVS(tab);
  const params = realismParams(rv, tab.build_id, tab.session);
  rv.loading = true;
  rv.tried = `${currentSnapshot(tab)}|${params.scenario}|${params.slam_interval}`;
  try {
    const r = await S.client.realism(params);
    rv.result = r;
    rv.error = null;
    record(tab, 'realism', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      rv.result = null;
      rv.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:realism`, e?.message ?? String(e), e?.data);
    }
  } finally {
    rv.loading = false;
    UI.render();
  }
}

/** Panel 1: 4-Profile Survival Matrix, TimeToOOM / Remnants, HitGeometry / Flammability / Light Stun, Red Flags. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-08#6.11
function viewRealism() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('PoE2 Realism', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const rv = realismVS(tab);
  const ready = S.conn === 'ready';
  const key = `${currentSnapshot(tab)}|${rv.scenario}|${rv.slam_interval}`;
  const fresh = rv.result && isCurrentResult(rv.result, currentSnapshot(tab)) ? rv.result : null;
  if (!fresh && !rv.loading && rv.tried !== key && ready) {
    rv.loading = true;
    queueMicrotask(() => loadRealism(tab));
  }
  const controls = h('div', { class: 'row realism-controls' },
    h('span', { class: 'muted' }, 'Scenario:'),
    REALISM_SCENARIOS_UI.map(([id, label]) => h('button', {
      class: `preset${rv.scenario === id ? ' active' : ''}`, 'data-scenario': id,
      onclick: () => { rv.scenario = id; rv.tried = ''; UI.render(); },
    }, label)),
    h('span', { class: 'muted' }, 'Slam interval:'),
    REALISM_SLAM_INTERVALS.map((sec) => h('button', {
      class: `preset${rv.slam_interval === sec ? ' active' : ''}`, 'data-slam': String(sec),
      onclick: () => { rv.slam_interval = sec; rv.tried = ''; UI.render(); },
    }, `${sec}s`)),
    h('button', { disabled: !ready || rv.loading, onclick: () => loadRealism(tab) }, 'Refresh'),
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));

  const out = [section(`PoE2 Realism — ${tab.label}`, controls,
    h('p', { class: 'muted' }, 'CAP-08 §6.11 4-Profile Survival Matrix, Resource Economy & 0.5.5 Remnants, HitGeometry & Flammability. Every figure is an engine response field verbatim.'))];

  if (!fresh) {
    out.push(section('Realism evaluation', rv.error
      ? h('p', null, badge(`rpc.${rv.error.code ?? 'error'}`, 'bad'), ' ', rv.error.message)
      : h('p', { class: 'muted' }, ready ? 'Evaluating PoE2 Realism…' : `Not loaded (${S.conn}).`)));
    return out;
  }

  const sv = realismSurvivalView(fresh);
  const rs = realismResourcesView(fresh);
  const gm = realismGeometryView(fresh);
  const flags = realismRedFlagsView(fresh);

  out.push(section('Realism Red Flags', flags.length
    ? h('div', { class: 'row flags' }, flags.map((f) => h('span', { class: `badge flag ${redFlagClass(f)}`, 'data-flag': f.code, title: f.message || null },
      `${f.label}: ${f.subject} `, h('span', { class: 'num', title: f.value.title || null }, f.value.text),
      ' / ', h('span', { class: 'num', title: f.limit.title || null }, f.limit.text))))
    : h('div', { class: 'row flags' }, badge('no realism red flags', 'ok'))));

  const oneShotKind = !sv.redFlashSlam.oneShotRisk ? 'ok'
    : (sv.redFlashSlam.oneShotRiskProb.raw !== null && sv.redFlashSlam.oneShotRiskProb.raw < 1 ? 'warn' : 'bad');
  const cardSlam = h('section', { class: `card realism-card${sv.redFlashSlam.oneShotRisk ? ' untrusted' : ''}` },
    h('h2', null, '1. Red-Flash Slam ', badge(sv.redFlashSlam.oneShotRisk ? 'One-Shot Risk' : 'Survives Slam', oneShotKind)),
    h('div', { class: 'row' },
      sv.redFlashSlam.weakestType ? badge(`weakest: ${sv.redFlashSlam.weakestType}`, 'warn') : null,
      h('span', { class: 'chip' }, 'Benchmark ', h('strong', { class: 'num', title: sv.redFlashSlam.benchmarkSlam.title || null }, sv.redFlashSlam.benchmarkSlam.text)),
      h('span', { class: 'chip' }, 'Margin ', h('strong', { class: 'num', title: sv.redFlashSlam.margin.title || null }, sv.redFlashSlam.margin.text), '×')),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['damage type', 'guaranteed max hit', 'deflected max hit'].map((c) => h('th', null, c)))),
      h('tbody', null, sv.redFlashSlam.types.map((t) => h('tr', { class: t.weakest ? 'weakest' : null },
        h('td', null, t.type, t.weakest ? [' ', badge('weakest', 'bad')] : null),
        p10NumCell(t.guaranteed), p10NumCell(t.deflected))))));

  const cardSwarm = h('section', { class: `card realism-card${sv.packSwarm.rollerCoasterRisk ? ' untrusted' : ''}` },
    h('h2', null, '2. Pack Swarm ', badge(sv.packSwarm.esStatus.text, sv.packSwarm.esStatus.kind), ' ', badge(sv.packSwarm.wardBadge.text, sv.packSwarm.wardBadge.kind)),
    h('div', { class: 'row' },
      sv.packSwarm.rollerCoasterRisk ? badge('1s Spike Roller-Coaster Risk', 'bad') : badge('1s Spike Stable', 'ok')),
    h('table', { class: 'kv stats' }, h('tbody', null,
      p10MetricRow('Landed hits / sec', sv.packSwarm.landedHitsPerSec, '/s'),
      p10MetricRow('Time between hits (dt)', sv.packSwarm.dtDamagingHit, 's'),
      p10MetricRow('ES recharge effective', sv.packSwarm.esRechargeEffective, '/s'),
      p10MetricRow('Runic Ward recovery', sv.packSwarm.wardRecovery, '/s'),
      p10MetricRow('Swarm incoming DPS', sv.packSwarm.incomingDps, '/s'),
      p10MetricRow('Swarm active recovery', sv.packSwarm.activeRecovery, '/s'),
      p10MetricRow('Swarm net sustain', sv.packSwarm.netSustain, '/s'),
      p10MetricRow('1s spike damage', sv.packSwarm.spike1s),
      p10MetricRow('Swarm time to die', sv.packSwarm.timeToDie, 's'))));

  const cardDot = h('section', { class: 'card realism-card' },
    h('h2', null, '3. Sustained DoT (4 Channels) ', sv.sustainedDot.weakestChannel ? badge(`weakest: ${sv.sustainedDot.weakestChannel}`, 'warn') : null),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['channel', 'mult', 'pool', 'rec/s', 'taken/s', 'TTD (s)'].map((c) => h('th', null, c)))),
      h('tbody', null, sv.sustainedDot.channels.map((ch) => h('tr', { class: ch.weakest ? 'weakest' : null },
        h('td', null, ch.label), p10NumCell(ch.takenMultiplier, '×'), p10NumCell(ch.effectivePool),
        p10NumCell(ch.activeRecovery), p10NumCell(ch.benchmarkTaken), p10NumCell(ch.timeToDie, 's'))))));

  const cardBoss = h('section', { class: `card realism-card${!sv.pinnacleBossCycle.stable ? ' untrusted' : ''}` },
    h('h2', null, '4. Pinnacle Boss Cycle ', badge(sv.pinnacleBossCycle.stable ? '2-Slam Stable' : '2-Slam Unstable', sv.pinnacleBossCycle.stable ? 'ok' : 'bad')),
    h('div', { class: 'row' },
      badge(sv.pinnacleBossCycle.esInterrupted ? 'ES Interrupted by Boss' : 'ES Recharges Between Slams', sv.pinnacleBossCycle.esInterrupted ? 'warn' : 'ok')),
    h('table', { class: 'kv stats' }, h('tbody', null,
      p10MetricRow('Slam interval', sv.pinnacleBossCycle.slamInterval, 's'),
      p10MetricRow('Slam raw damage', sv.pinnacleBossCycle.slamRaw),
      p10MetricRow('Recovery time to full', sv.pinnacleBossCycle.recoveryTime, 's'),
      p10MetricRow('Survivable slams in a row', sv.pinnacleBossCycle.survivableSlams),
      p10MetricRow('Life before Slam #2', sv.pinnacleBossCycle.lifeBeforeSlam2, '%'),
      p10MetricRow('ES before Slam #2', sv.pinnacleBossCycle.esBeforeSlam2, '%'),
      p10MetricRow('Ward before Slam #2', sv.pinnacleBossCycle.wardBeforeSlam2, '%'))));

  out.push(h('div', { class: 'realism-grid' }, cardSlam, cardSwarm, cardDot, cardBoss));

  const rem = rs.remnants;
  const cardRes = section('Resource Economy — TimeToOOM, SustainableDPS & 0.5.5 Remnants',
    h('div', { class: 'row' },
      badge(rs.oomBadge.text, rs.oomBadge.kind),
      rem.manaActive ? badge('Mana Remnants', 'ok') : null,
      rem.lifeActive ? badge('Life Remnants', 'ok') : null,
      rem.wardActive ? badge('Kalguuran Ward Remnants', 'ok') : null,
      rem.meditateActive ? badge('Meditate ES Overflow', 'info') : null),
    h('div', { class: 'split' },
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Peak DPS', rs.peakDps),
        p10MetricRow('Sustainable DPS', rs.sustainableDps),
        p10MetricRow('Time to OOM (no flask)', rs.timeToOomNoFlask, 's'),
        p10MetricRow('Time to OOM (boss flasks)', rs.timeToOomWithFlasks, 's'),
        p10MetricRow('Mana duty cycle', rs.manaDutyCycle),
        p10MetricRow('Mana cost / recovery', rs.manaCost, '/s'),
        p10MetricRow('Mana recovery / sec', rs.manaRecovery, '/s'),
        p10MetricRow('Net Mana rate', rs.netManaRate, '/s'),
        p10MetricRow('Boss Mana flask reserve', rs.bossManaReserve))),
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Remnant pickup efficiency', rem.pickupEfficiency),
        p10MetricRow('Remnant potency multiplier', rem.potencyMultiplier, '×'),
        p10MetricRow('Mana Remnants recovery', rem.manaRecovery, '/s'),
        p10MetricRow('Life Remnants recovery', rem.lifeRecovery, '/s'),
        p10MetricRow('Kalguuran Ward recovery', rem.wardRecovery, '/s'),
        p10MetricRow('Mana overflow cap', rem.manaOverflow),
        p10MetricRow('Ward overflow cap', rem.wardOverflow),
        p10MetricRow('ES overflow cap', rem.esOverflow)))));

  const cardGeo = section('HitGeometry, Flammability & Light Stun / Poise',
    h('div', { class: 'row' },
      gm.shotgunMode ? badge(`shotgun: ${gm.shotgunMode}`, 'info') : null,
      gm.flameWallPassThrough ? badge('Flame Wall pass-through', 'ok') : null,
      gm.bellEchoActive ? badge('Tempest Bell echo', 'ok') : null,
      gm.lightStun.meleeBonus ? badge('Melee Stun Bonus', 'info') : null,
      gm.lightStun.physicalBonus ? badge('Physical Stun Bonus', 'info') : null),
    h('div', { class: 'split' },
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Hits / use (Single Boss)', gm.hitsSingleBoss),
        p10MetricRow('Hits / use (Pack Clear)', gm.hitsPackClear),
        p10MetricRow('Hits / use (Scenario)', gm.hitsScenario),
        p10MetricRow('Single Boss DPS', gm.singleBossDps),
        p10MetricRow('Pack Clear DPS', gm.packClearDps),
        p10MetricRow('Scenario DPS', gm.scenarioDps),
        p10MetricRow('Projectiles / Fork / Chain', gm.projCount),
        p10MetricRow('AoE radius', gm.aoeRadius, 'm'))),
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Per-hit Flammability', gm.flammability.perHit, '%'),
        p10MetricRow('Rolling window', gm.flammability.window, 's'),
        p10MetricRow('Steady Flammability', gm.flammability.steadyState, '%'),
        p10MetricRow('Time to Ignite', gm.flammability.timeToIgnite, 's'),
        p10MetricRow('Ignite uptime', gm.flammability.uptime),
        p10MetricRow('Light Stun chance (effective)', gm.lightStun.effectiveChance, '%'),
        p10MetricRow('Light Stun duration', gm.lightStun.durationMs, 'ms'),
        p10MetricRow('Applied Chill slow', gm.chillSlow, '%'),
        p10MetricRow('Shock magnitude / uptime', gm.shockMag, '%')))),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['poise cycle', 'buildup / hit', '1st proc', 'repeat cycle', 'uptime'].map((c) => h('th', null, c)))),
      h('tbody', null, gm.poiseCycles.map((cyc) => h('tr', null,
        h('td', null, cyc.label), p10NumCell(cyc.perHit, '%'), p10NumCell(cyc.firstProcTime, 's'),
        p10NumCell(cyc.repeatCycleTime, 's'), p10NumCell(cyc.uptime))))));

  out.push(cardRes, cardGeo);
  return out;
}

// @spec CAP-13#5
function encVS() {
  if (!S.enc) S.enc = { query: '', status: '', category: '', result: null, loading: false, error: null, trapText: '', trapResult: null, trapLoading: false, topics: new Map(), openTopic: '' };
  return S.enc;
}

/** Query the offline PoE2 Encyclopedia through the SDK. */
// @spec CAP-13#5, CAP-11#7.2
async function runEncyclopediaSearch() {
  const ev = encVS();
  ev.loading = true;
  ev.error = null;
  UI.render();
  try {
    ev.result = await S.client.encyclopedia(encyclopediaQueryParams(ev));
  } catch (e) {
    if (e?.code === 'transport') onLost(e.message);
    ev.error = e;
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', 'encyclopedia', e?.message ?? String(e), e?.data);
  } finally {
    ev.loading = false;
    UI.render();
  }
}

/** Load a full Encyclopedia topic card (with `poe2_formula`, `poe1_difference`, `sources`). */
// @spec CAP-13#5, CAP-11#7.2
async function loadEncyclopediaTopic(id) {
  const ev = encVS();
  ev.openTopic = ev.openTopic === id ? '' : id;
  if (ev.openTopic && !ev.topics.has(id)) {
    try {
      const r = await S.client.encyclopedia({ topic: id });
      if (r?.entry) ev.topics.set(id, r.entry);
    } catch (e) {
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `encyclopedia:${id}`, e?.message ?? String(e));
    }
  }
  UI.render();
}

/** Run the PoE1 Trap Checker (`client.checkTrap`). */
// @spec CAP-13#5, CAP-11#7.2
async function runTrapCheck() {
  const ev = encVS();
  const text = ev.trapText.trim();
  if (!text) return;
  ev.trapLoading = true;
  UI.render();
  try {
    ev.trapResult = await S.client.checkTrap(text);
  } catch (e) {
    if (e?.code === 'transport') onLost(e.message);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', 'encyclopedia:check_trap', e?.message ?? String(e), e?.data);
  } finally {
    ev.trapLoading = false;
    UI.render();
  }
}

/** Jump from an Encyclopedia engine stat chip straight to the Provenance Breakdown panel when available. */
// @spec CAP-13#5
function openEngineStat(stat) {
  const tab = S.tabs[S.active];
  if (!tab || panelState(PANELS.find((p) => p.id === 'breakdown'), S.caps).state !== 'ready') return;
  const bd = bdState(tab);
  bd.choice = stat;
  bd.tried = '';
  S.panel = 'breakdown';
  UI.render();
}

/** Panel 2: PoE2 Encyclopedia (search, status/category filter, PoE1 Trap checker, [PoE2 0.5.5] citations). */
// @spec CAP-13#5, CAP-13#6.7, CAP-11#7.2
function viewEncyclopedia() {
  const ev = encVS();
  const ready = S.conn === 'ready';
  if (!ev.result && !ev.loading && !ev.error && ready) {
    ev.loading = true;
    queueMicrotask(() => runEncyclopediaSearch());
  }
  const bdReady = !!S.tabs[S.active] && panelState(PANELS.find((p) => p.id === 'breakdown'), S.caps).state === 'ready';
  const statChips = (stats) => stats.map((st) => (bdReady
    ? h('button', { class: 'src-link', title: `inspect ${st} in Provenance breakdown`, onclick: () => openEngineStat(st) }, st)
    : badge(st, 'info')));

  const searchBar = h('div', { class: 'row enc-controls' },
    h('input', { type: 'search', placeholder: 'Search PoE2 0.5.5 mechanics (e.g. ward, flammability, chaos, remnants)…', value: ev.query,
      oninput: (e) => { ev.query = e.target.value; },
      onkeydown: (e) => { if (e.key === 'Enter') runEncyclopediaSearch(); } }),
    h('label', null, 'category ', h('select', { onchange: (e) => { ev.category = e.target.value; runEncyclopediaSearch(); } },
      ENCYCLOPEDIA_CATEGORIES.map((c) => h('option', { value: c, selected: ev.category === c }, c || 'all')))),
    h('button', { disabled: !ready || ev.loading, onclick: () => runEncyclopediaSearch() }, ev.loading ? 'Searching…' : 'Search'));

  const statusChips = h('div', { class: 'row' },
    h('span', { class: 'muted' }, 'Status:'),
    ENCYCLOPEDIA_STATUS_FILTERS.map(([val, label]) => h('button', {
      class: `chip tag${ev.status === val ? ' active' : ''}`, 'data-status': val || 'all',
      onclick: () => { ev.status = val; runEncyclopediaSearch(); },
    }, label)));

  const trapBar = section('Check PoE1 Trap',
    h('div', { class: 'row enc-trap' },
      h('input', { type: 'text', placeholder: 'Paste a PoE1 assumption (e.g. "Cap 100% Spell Suppression" or "All chaos damage bypasses Energy Shield")…', value: ev.trapText,
        oninput: (e) => { ev.trapText = e.target.value; },
        onkeydown: (e) => { if (e.key === 'Enter') runTrapCheck(); } }),
      h('button', { disabled: !ready || ev.trapLoading || !ev.trapText.trim(), onclick: () => runTrapCheck() }, ev.trapLoading ? 'Checking…' : 'Check Trap')),
    ev.trapResult ? (() => {
      const tv = trapCheckView(ev.trapResult);
      if (tv.ok) return h('p', null, badge(`OK · No PoE1 traps detected [PoE2 ${tv.patch}]`, 'ok'));
      return h('div', { class: 'enc-traps' }, tv.traps.map((t) => h('div', { class: 'card untrusted' },
        h('div', { class: 'row' }, badge(t.badge.text, t.badge.kind), h('strong', null, t.title), badge(`matched: ${t.matched}`, 'warn')),
        t.claim ? h('p', { class: 'muted' }, 'False claim: ', h('code', null, t.claim)) : null,
        h('p', null, t.correction),
        h('div', { class: 'row' }, t.citations.map((c) => badge(c, 'info')), statChips(t.engineStats)))));
    })() : h('p', { class: 'muted' }, 'Checks claims and mechanic names against PoE2 0.5.5 rules and flags PoE1-only traps with patch-stamped citations.'));

  const hv = encyclopediaHitsView(ev.result);
  const results = section(`Mechanics entries (${hv.rows.length} of ${hv.total} · PoE2 ${hv.patch})`,
    ev.error ? h('p', null, badge(`rpc.${ev.error.code ?? 'error'}`, 'bad'), ' ', ev.error.message) : null,
    hv.rows.length ? h('div', { class: 'enc-list' }, hv.rows.map((r) => {
      const detail = ev.openTopic === r.id ? ev.topics.get(r.id) : null;
      return h('article', { class: 'card enc-entry', 'data-topic': r.id },
        h('div', { class: 'row' },
          h('strong', null, r.title),
          badge(r.badge.text, r.badge.kind),
          r.category ? badge(r.category, 'info') : null,
          badge(`[PoE2 ${r.patch}]`, 'info'),
          h('button', { class: 'src-link', onclick: () => loadEncyclopediaTopic(r.id) }, ev.openTopic === r.id ? 'Hide details' : 'Formula & PoE1 diff')),
        h('p', null, r.summary),
        h('div', { class: 'row' },
          r.citations.map((c) => h('span', { class: 'muted small' }, c)),
          statChips(r.engineStats)),
        detail ? h('div', { class: 'enc-detail' },
          detail.poe2_formula ? h('p', null, h('strong', null, 'PoE2 formula: '), h('code', null, detail.poe2_formula)) : null,
          detail.poe1_difference ? h('p', null, h('strong', null, 'vs PoE1: '), detail.poe1_difference) : null,
          Array.isArray(detail.sources) && detail.sources.length ? h('p', { class: 'muted small' }, detail.sources.map((s) => `[PoE2 ${detail.patch ?? r.patch}] ${s}`).join(' · ')) : null) : null);
    })) : h('p', { class: 'muted' }, ev.loading ? 'Loading encyclopedia…' : 'No matching mechanics entries.'));

  return [section('PoE2 Encyclopedia', searchBar, statusChips), trapBar, results];
}

// @spec CAP-13#5
function authVS(tab) {
  if (!tab.auth) {
    const main = Array.isArray(tab.groups?.groups) ? tab.groups.groups.find((g) => g.main)?.index : 1;
    tab.auth = {
      slot: 'Helmet', slotManual: false, itemText: '',
      group: main ?? 1, supportGem: '', gemName: '', gemLevel: '20', gemQuality: '20', gemEnabled: true,
      customMod: '', configKey: '', configVal: 'true',
      exportOut: null, exportCopied: false,
    };
  }
  return tab.auth;
}

/** One-click export from the Build Authoring panel (`.build`, share code, or XML) for the active session revision. */
// @spec CAP-13#5, CAP-13#6.4
async function authoringExport(tab, format) {
  const au = authVS(tab);
  await guarded(`export ${format}`, async () => {
    const p = exportParams(format, tab.build_id, tab.session, tab.session?.revision);
    const r = await S.client.exportBuild(p);
    record(tab, 'export', r);
    const text = exportPayload(r);
    const name = exportFileName(tab.label, format, tab.session?.revision ?? null);
    au.exportOut = { format, text, name, revision: tab.session?.revision ?? null };
    au.exportCopied = false;
  });
}

/** Panel 3: Interactive Build Authoring Drawer / Panel over CAP-11 Edit Sessions. */
// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7
function viewAuthoring() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Build authoring', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const au = authVS(tab);
  const ready = S.conn === 'ready';
  const sess = tab.session;
  const committed = !!(sess?.committed && sess.committed.revision === sess.revision);
  const groups = Array.isArray(tab.groups?.groups) ? tab.groups.groups : [];
  const expFormats = authoringExportFormats(S.caps);

  const toolbar = h('div', { class: 'row authoring-bar' },
    sess ? [badge(`session ${sess.id}`, 'info'), h('span', { class: 'chip rev' }, 'revision ', h('strong', null, fmtNum(sess.revision)))]
      : badge('no active session (opens on first edit)', 'info'),
    h('button', { disabled: !ready || !canUndo(sess), title: 'Ctrl+Z', onclick: () => sessionStep(tab, 'undo') }, 'Undo'),
    h('button', { disabled: !ready || !canRedo(sess), title: 'Ctrl+Y', onclick: () => sessionStep(tab, 'redo') }, 'Redo'),
    h('button', { disabled: !ready || !sess || committed, onclick: () => sessionCommitFor(tab) }, 'Commit'),
    expFormats.map((fmt) => h('button', { disabled: !ready, 'data-export': fmt, onclick: () => authoringExport(tab, fmt) },
      fmt === 'build' ? 'Export .build' : fmt === 'code' ? 'Export share code' : 'Export XML')));

  const clipInfo = au.itemText.trim() ? parseClipboardItem(au.itemText) : null;
  const itemCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Items (replace_item)'),
    h('div', { class: 'row' },
      h('label', null, 'Slot ', h('select', { onchange: (e) => { au.slot = e.target.value; au.slotManual = true; UI.render(); } },
        AUTHORING_SLOTS.map((sl) => h('option', { value: sl, selected: au.slot === sl }, sl)))),
      h('button', { disabled: !ready, onclick: async () => {
        try {
          const text = await navigator.clipboard.readText();
          if (text.trim()) {
            au.itemText = text;
            const det = parseClipboardItem(text).slot;
            if (det && !au.slotManual) au.slot = det;
            UI.render();
          }
        } catch (e) { uiDiag('ui.clipboard_unavailable', 'info', `${tab.label}:authoring`, `clipboard read refused (${e?.message ?? e})`); UI.render(); }
      } }, 'Paste clipboard'),
      clipInfo?.slot ? badge(`detected: ${clipInfo.slot}`, 'ok') : null),
    h('textarea', { rows: 6, spellcheck: 'false', placeholder: 'Paste PoE2 Ctrl+C / Ctrl+Alt+C item text or plain item mods…',
      oninput: (e) => { au.itemText = e.target.value; },
      onpaste: (e) => { const el = e.target; setTimeout(() => { au.itemText = el.value; const det = parseClipboardItem(el.value).slot; if (det && !au.slotManual) au.slot = det; UI.render(); }, 0); } }, au.itemText),
    h('div', { class: 'row' },
      h('button', { disabled: !ready || !au.itemText.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('item', { slot: au.slot, slotManual: au.slotManual, item: au.itemText });
        if (edit) await sessionEdit(tab, [edit], `replace_item ${edit.slot}`);
      } }, 'Apply item')));

  const gemCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Gems & Supports'),
    h('div', { class: 'row' },
      h('label', null, 'Group ', h('select', { onchange: (e) => { au.group = Number(e.target.value); UI.render(); } },
        (groups.length ? groups : [{ index: 1, label: 'Group 1' }]).map((g) => h('option', { value: String(g.index), selected: au.group === g.index }, `#${g.index} ${g.label ?? ''}`)))),
      h('button', { disabled: !ready, onclick: async () => {
        const edit = buildAuthoringEdit('set_main', { group: au.group });
        if (edit) await sessionEdit(tab, [edit], `set_main #${au.group}`);
      } }, 'Set main group')),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'Support gem name (e.g. Elemental Focus)', value: au.supportGem, oninput: (e) => { au.supportGem = e.target.value; } }),
      h('button', { disabled: !ready || !au.supportGem.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('add_support', { group: au.group, gem: au.supportGem });
        if (edit) { await sessionEdit(tab, [edit], `add_support ${edit.gem}`); au.supportGem = ''; UI.render(); }
      } }, 'Add support')),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'Gem name (optional)', value: au.gemName, size: 14, oninput: (e) => { au.gemName = e.target.value; } }),
      h('label', null, 'Lvl ', h('input', { type: 'number', min: '1', max: '40', value: au.gemLevel, size: 3, oninput: (e) => { au.gemLevel = e.target.value; } })),
      h('label', null, 'Qual ', h('input', { type: 'number', min: '0', max: '30', value: au.gemQuality, size: 3, oninput: (e) => { au.gemQuality = e.target.value; } })),
      h('label', null, h('input', { type: 'checkbox', checked: au.gemEnabled, onchange: (e) => { au.gemEnabled = e.target.checked; } }), ' enabled'),
      h('button', { disabled: !ready, onclick: async () => {
        const edit = buildAuthoringEdit('set_gem', { group: au.group, gem: au.gemName, level: au.gemLevel, quality: au.gemQuality, enabled: au.gemEnabled });
        if (edit) await sessionEdit(tab, [edit], `set_gem #${au.group}`);
      } }, 'Apply gem')));

  const customCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Custom Modifiers (add_custom_mod)'),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'e.g. +50 to maximum Life or 20% increased Spell Damage', value: au.customMod, oninput: (e) => { au.customMod = e.target.value; } }),
      h('button', { disabled: !ready || !au.customMod.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('custom_mod', { text: au.customMod });
        if (edit) { await sessionEdit(tab, [edit], `add_custom_mod`); au.customMod = ''; UI.render(); }
      } }, 'Add custom mod')),
    h('p', { class: 'muted small' }, 'Applies a custom modifier line to the active edit session so DPS / EHP / Realism re-evaluate immediately.'));

  const schemaOpts = Array.isArray(S.configSchema?.options) ? S.configSchema.options : [];
  const configCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Config Options (set_config)'),
    h('div', { class: 'row' },
      schemaOpts.length ? h('select', { onchange: (e) => { if (e.target.value) { au.configKey = e.target.value; UI.render(); } } },
        h('option', { value: '' }, 'pick schema option…'),
        schemaOpts.map((o) => h('option', { value: o.var, selected: au.configKey === o.var }, `${o.var}${o.label ? ` — ${o.label}` : ''}`))) : null,
      h('input', { type: 'text', placeholder: 'config var (e.g. enemyIsBoss)', value: au.configKey, oninput: (e) => { au.configKey = e.target.value; } }),
      h('input', { type: 'text', placeholder: 'value (true / false / number / text)', value: au.configVal, size: 14, oninput: (e) => { au.configVal = e.target.value; } }),
      h('button', { disabled: !ready || !au.configKey.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('config', { key: au.configKey, value: au.configVal });
        if (edit) await sessionEdit(tab, [edit], `set_config ${au.configKey}`);
      } }, 'Apply config')));

  const expTa = au.exportOut ? h('textarea', { class: 'export-text', rows: 6, readonly: true }, au.exportOut.text) : null;
  const exportCard = au.exportOut ? section(`Exported ${au.exportOut.format} (${au.exportOut.name})`,
    h('div', { class: 'row' },
      h('button', { onclick: async () => { au.exportCopied = await copyText(au.exportOut.text, expTa); UI.render(); } }, 'Copy'),
      h('button', { onclick: () => downloadText(au.exportOut.text, au.exportOut.name, au.exportOut.format) }, `Download ${au.exportOut.name}`),
      au.exportCopied ? badge('copied', 'ok') : null,
      badge(`${au.exportOut.text.length} chars`, 'info')),
    expTa) : null;

  const recent = sess ? section(`Session history (${sess.history.length} revisions)`,
    h('table', { class: 'grid history' },
      h('thead', null, h('tr', null, ['rev', 'edits', 'summary_delta'].map((c) => h('th', null, c)))),
      h('tbody', null, historyRows(sess).map((r) => h('tr', { class: r.current ? 'current' : null },
        h('td', null, fmtNum(r.revision), r.current ? [' ', badge('current', 'ok')] : null),
        h('td', null, r.edits.length ? r.edits.map((e) => h('div', null, h('code', null, e))) : h('span', { class: 'muted' }, 'session opened')),
        h('td', null, deltaList(r.deltas))))))) : null;

  return [
    section(`Build authoring — ${tab.label}`, toolbar,
      h('p', { class: 'muted' }, 'All authoring edits run through CAP-11 edit sessions (Undo / Redo / Commit) and never mutate the committed build until Commit.')),
    h('div', { class: 'authoring-grid' }, itemCard, gemCard, customCard, configCard),
    exportCard,
    recent,
  ];
}

// @spec CAP-13#5
function comboVS(tab) {
  if (!tab.combo) {
    const main = Array.isArray(tab.groups?.groups) ? tab.groups.groups.find((g) => g.main)?.index : 1;
    tab.combo = {
      apl: '', result: undefined, tried: '', loading: false, error: null,
      optStat: 'CombinedDPS', optGroup: main ?? 1, optBudget: 3, optResult: undefined, optLoading: false, optError: null,
    };
  }
  return tab.combo;
}

/** Run Auto-Combo or custom APL evaluation through `client.combo`. */
// @spec CAP-13#5, CAP-11#7.2
async function runComboEval(tab, useApl) {
  const cv = comboVS(tab);
  cv.loading = true;
  cv.error = null;
  cv.tried = `${currentSnapshot(tab)}|${useApl ? cv.apl : 'auto'}`;
  UI.render();
  try {
    const params = { ...sessionReadParams(tab.build_id, tab.session), ...(useApl && cv.apl.trim() ? { apl: cv.apl.trim() } : {}) };
    const r = await S.client.combo(params);
    cv.result = r;
    const aplText = typeof r?.apl_text === 'string' ? r.apl_text : (typeof r?.apl === 'string' ? r.apl : '');
    if (!cv.apl && aplText) cv.apl = aplText;
    record(tab, 'combo', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      cv.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:combo`, e?.message ?? String(e), e?.data);
    }
  } finally {
    cv.loading = false;
    UI.render();
  }
}

/** Run 5-Link support optimizer or K-Point passive respec optimizer through `client.optimize`. */
// @spec CAP-13#5, CAP-11#7.2
async function runOptimizer(tab, kind) {
  const cv = comboVS(tab);
  cv.optLoading = true;
  cv.optError = null;
  UI.render();
  try {
    const params = {
      ...sessionReadParams(tab.build_id, tab.session),
      kind,
      stat: cv.optStat,
      ...(kind === 'links' ? { group: cv.optGroup } : { points: cv.optBudget }),
    };
    const r = await S.client.optimize(params);
    cv.optResult = r;
    record(tab, 'optimize', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      cv.optError = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:optimize`, e?.message ?? String(e), e?.data);
    }
  } finally {
    cv.optLoading = false;
    UI.render();
  }
}

/** Panel 4: Combo / APL & Optimizer (gracefully capability-gated on `combo` and `optimize`). */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4, CAP-13#6.7
function viewCombo() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Combo / APL & Optimizer', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const cv = comboVS(tab);
  const ready = S.conn === 'ready';
  const comboSt = comboMethodState(S.caps);
  const optSt = optimizeMethodState(S.caps);
  const canApply = ready && editSessionState(S.caps).state === 'ready';
  const groups = Array.isArray(tab.groups?.groups) ? tab.groups.groups : [];
  const out = [];

  if (comboSt.state !== 'ready') {
    out.push(section('Auto-Combo & APL', badge(unavailableLabel(comboSt), 'warn'),
      h('p', { class: 'muted' }, 'Combo / APL evaluation lights up automatically when the server advertises the "combo" method.')));
  } else {
    const fresh = cv.result && isCurrentResult(cv.result, currentSnapshot(tab)) ? comboView(cv.result) : null;
    out.push(section(`Auto-Combo & APL — ${tab.label}`,
      h('div', { class: 'row' },
        h('button', { disabled: !ready || cv.loading, onclick: () => runComboEval(tab, false) }, cv.loading ? 'Evaluating…' : 'Run Auto-Combo'),
        h('button', { disabled: !ready || cv.loading || !cv.apl.trim(), onclick: () => runComboEval(tab, true) }, 'Run custom APL'),
        tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info')),
      h('textarea', { rows: 4, spellcheck: 'false', placeholder: 'Custom APL (one action per line, e.g. "cast Flame Wall if !buff.flame_wall")…',
        oninput: (e) => { cv.apl = e.target.value; } }, cv.apl),
      cv.error ? h('p', null, badge(`rpc.${cv.error.code ?? 'error'}`, 'bad'), ' ', cv.error.message) : null,
      fresh ? [
        h('div', { class: 'row' },
          badge(`mode: ${fresh.mode}`, 'info'),
          h('span', { class: 'chip' }, 'Sustained DPS ', h('strong', { class: 'num', title: fresh.sustainedDps.title || null }, fresh.sustainedDps.text)),
          h('span', { class: 'chip' }, 'Burst DPS ', h('strong', { class: 'num', title: fresh.burstDps.title || null }, fresh.burstDps.text)),
          h('span', { class: 'chip' }, 'Window ', h('strong', { class: 'num', title: fresh.duration.title || null }, fresh.duration.text), 's')),
        h('h3', null, 'Producer → Consumer Interaction Graph'),
        fresh.edges.length ? h('table', { class: 'grid combo-graph' },
          h('thead', null, h('tr', null, ['producer', 'consumer', 'resource', 'effect', 'uptime'].map((c) => h('th', null, c)))),
          h('tbody', null, fresh.edges.map((e) => h('tr', null,
            h('td', null, h('strong', null, e.producer)), h('td', null, h('strong', null, e.consumer)),
            h('td', null, badge(e.resource, 'info')), h('td', null, e.effect), p10NumCell(e.uptime, e.uptimeSuffix ?? '%')))))
          : h('p', { class: 'muted' }, 'No producer → consumer edges detected.'),
        h('h3', null, 'Per-Skill Combo Attribution'),
        fresh.attribution.length ? h('table', { class: 'grid combo-attr' },
          h('thead', null, h('tr', null, ['skill', 'role', 'direct DPS', 'enabled DPS', 'total contribution', 'action share', 'casts/s'].map((c) => h('th', null, c)))),
          h('tbody', null, fresh.attribution.map((a) => h('tr', null,
            h('td', null, h('strong', null, a.skill)), h('td', null, a.role ? badge(a.role, a.role === 'consumer' ? 'ok' : 'info') : '—'),
            p10NumCell(a.directDps), p10NumCell(a.enabledDps), p10NumCell(a.totalContribution), p10NumCell(a.actionShare, a.actionShareSuffix ?? '%'), p10NumCell(a.castsPerSec)))))
          : h('p', { class: 'muted' }, 'No skill attribution rows.'),
      ] : h('p', { class: 'muted' }, 'Click "Run Auto-Combo" to discover Producer → Consumer synergies, or enter a custom APL and click "Run custom APL".')));
  }

  if (optSt.state !== 'ready') {
    out.push(section('5-Link & K-Point Respec Optimizer', badge(unavailableLabel(optSt), 'warn'),
      h('p', { class: 'muted' }, 'Optimizer actions light up automatically when the server advertises the "optimize" method.')));
  } else {
    const ov = cv.optResult && isCurrentResult(cv.optResult, currentSnapshot(tab)) ? optimizerView(cv.optResult) : null;
    out.push(section('5-Link & K-Point Respec Optimizer',
      h('div', { class: 'row opt-controls' },
        h('label', null, 'stat ', h('select', { onchange: (e) => { cv.optStat = e.target.value; } },
          OPTIMIZER_STATS.map((st) => h('option', { value: st, selected: cv.optStat === st }, st)))),
        h('label', null, 'group ', h('select', { onchange: (e) => { cv.optGroup = Number(e.target.value); } },
          (groups.length ? groups : [{ index: 1, label: 'Group 1' }]).map((g) => h('option', { value: String(g.index), selected: cv.optGroup === g.index }, `#${g.index} ${g.label ?? ''}`)))),
        h('label', null, 'respec budget ', h('input', { type: 'number', min: '1', max: '20', step: '1', value: String(cv.optBudget),
          onchange: (e) => { const n = Number(e.target.value); cv.optBudget = Number.isInteger(n) && n >= 1 ? n : 3; } })),
        h('button', { disabled: !ready || cv.optLoading, onclick: () => runOptimizer(tab, 'links') }, 'Optimize 5-Link'),
        h('button', { disabled: !ready || cv.optLoading, onclick: () => runOptimizer(tab, 'respec') }, 'Optimize K-Point Respec')),
      cv.optError ? h('p', null, badge(`rpc.${cv.optError.code ?? 'error'}`, 'bad'), ' ', cv.optError.message) : null,
      ov ? [
        h('div', { class: 'row' },
          badge(`kind: ${ov.kind}`, 'info'),
          ov.stat ? badge(`stat: ${ov.stat}`, 'info') : null,
          h('span', { class: 'chip' }, 'candidates ', h('strong', { class: 'num' }, ov.candidates.text)),
          h('span', { class: 'chip' }, 'evals ', h('strong', { class: 'num' }, ov.evals.text))),
        ov.rows.length ? h('table', { class: 'grid optimizer' },
          h('thead', null, h('tr', null, ['rank', 'recommendation', 'delta', '%', 'points', 'red flags', ''].map((c) => h('th', null, c)))),
          h('tbody', null, ov.rows.map((r) => h('tr', { 'data-opt': r.id },
            p10NumCell(r.rank),
            h('td', null, h('strong', null, r.label), r.summary ? h('div', { class: 'muted small' }, r.summary) : null),
            p10NumCell(r.value), p10NumCell(r.pct, '%'), p10NumCell(r.pointsChanged),
            h('td', null, redFlagBadges(r.flags)),
            h('td', null, h('button', { disabled: !canApply || !r.edits.length, title: canApply ? 'apply edits to edit session' : unavailableLabel(editSessionState(S.caps)),
              onclick: () => sessionEdit(tab, r.edits, `optimize ${r.label}`) }, 'Apply to Session'))))))
          : h('p', { class: 'muted' }, 'No optimizer recommendations.'),
      ] : h('p', { class: 'muted' }, 'Run the 5-Link support optimizer or K-Point passive respec optimizer and apply any ranked result straight to your edit session.')));
  }

  return out;
}

// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

// @spec CAP-13#5
function viewImport() {
  const ready = S.conn === 'ready';
  const fileInput = h('input', { type: 'file', multiple: true, accept: '.xml,.json,.txt,.pob', disabled: !ready,
    onchange: async (ev) => { for (const f of ev.target.files) await loadBuild(await readFile(f), 'auto', f.name); } });
  const drop = h('div', { class: 'dropzone', tabindex: 0 }, 'Drop PoB2 XML, GGG character JSON or share-code files here, or ', fileInput);
  drop.addEventListener('dragover', (ev) => { ev.preventDefault(); drop.classList.add('over'); });
  drop.addEventListener('dragleave', () => drop.classList.remove('over'));
  drop.addEventListener('drop', async (ev) => {
    ev.preventDefault(); drop.classList.remove('over');
    if (!ready) return;
    for (const f of ev.dataTransfer.files) await loadBuild(await readFile(f), 'auto', f.name);
  });

  const ta = h('textarea', { rows: 6, placeholder: 'Paste PoB2 XML, GGG character JSON or a share code', spellcheck: 'false' });
  const fmt = h('select', null, ['auto', 'xml', 'json', 'code'].map((f) => h('option', { value: f }, f)));
  const name = h('input', { type: 'text', placeholder: 'tab name (optional)' });
  const paste = h('div', { class: 'paste' }, ta, h('div', { class: 'row' }, 'format ', fmt, name,
    h('button', { disabled: !ready, onclick: () => { if (ta.value.trim()) loadBuild(ta.value, fmt.value, name.value.trim()); } }, 'Load')));

  const fixtures = S.fixtures
    ? (S.fixtures.length ? h('ul', { class: 'list' }, S.fixtures.map((e) => h('li', null,
      h('button', { disabled: !ready, onclick: () => loadFixture(e) }, 'Load'), ' ', e.label ?? e.id ?? e.path, e.format ? badge(e.format) : null)))
      : h('p', { class: 'muted' }, 'Corpus is empty.'))
    : h('p', { class: 'muted' }, 'No corpus served (start with `pob2 ui --corpus DIR`).');

  const builds = S.serverBuilds.length
    ? rowsTable(S.serverBuilds.map((b) => ({ build_id: b.build_id, name: b.name ?? '', snapshot_id: b.snapshot_id ?? '' })), { columns: ['build_id', 'name', 'snapshot_id'] })
    : h('p', { class: 'muted' }, 'No builds loaded on the server.');
  const openButtons = S.serverBuilds.filter((b) => !S.tabs.some((t) => t.build_id === b.build_id)).map((b) =>
    h('button', { onclick: () => guarded(`open ${b.build_id}`, async () => { const t = openTab(b.build_id, b.name ?? b.build_id); await refreshTab(t); S.panel = 'info'; }) }, `Open ${b.name ?? b.build_id}`));

  const imp = S.lastImport;
  const importDiags = imp ? section(`Import diagnostics — ${imp.name} (${imp.format})`,
    imp.diagnostics.length ? groupByCode(imp.diagnostics).map(([code, list]) => h('details', { open: true, class: 'group' },
      h('summary', null, h('code', null, code), ` × ${list.length}`),
      diagTable(list, false))) : h('p', { class: 'muted' }, 'No import diagnostics.')) : null;

  return [
    section('Import a build', drop, paste),
    section('Corpus fixtures', fixtures),
    section('Builds on the server', builds, h('div', { class: 'row' }, openButtons,
      h('button', { disabled: !ready, onclick: () => guarded('builds', async () => { await refreshServerBuilds(); }) }, 'Refresh'))),
    importDiags,
  ];
}


const INFO_KEYS = ['class', 'ascendancy', 'level', 'treeVersion', 'allocatedNodes', 'mainSocketGroup', 'mainSkill', 'source', 'load_ms', 'name', 'build_id', 'snapshot_id', 'pack_hash', 'schema'];
const META_KEYS = new Set(['schema', 'pack_hash', 'diagnostics', 'build_id', 'snapshot_id', 'session', 'revision']);

// @spec CAP-13#5, CAP-13#6.5
function viewInfo() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Info & inspect', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const subjects = untrustworthySubjects(tabDiags(tab));
  const info = tab.info ?? {};
  const out = [section(`Build — ${tab.label}`, h('div', { class: 'row' }, trustBadge(tab),
    h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh')),
  kvTable(info, [...INFO_KEYS, ...Object.keys(info).filter((k) => !INFO_KEYS.includes(k) && k !== 'diagnostics')]))];

  const groups = tab.groups?.groups;
  out.push(section('Socket groups', Array.isArray(groups) && groups.length
    ? rowsTable(groups, { columns: ['index', 'label', 'slot', 'enabled', 'includeInFullDPS', 'main', 'gems'], subjects })
    : h('p', { class: 'muted' }, tab.errors.groups ? `groups failed: ${tab.errors.groups.message}` : 'No socket groups.')));

  const ins = tab.inspect;
  if (!ins) {
    out.push(section('Inspect', h('p', { class: 'muted' }, tab.errors.inspect ? `inspect failed: ${tab.errors.inspect.message}` : 'Not loaded.')));
  } else {
    for (const [k, v] of Object.entries(ins)) {
      if (META_KEYS.has(k)) continue;
      let body;
      if (Array.isArray(v)) body = v.length ? rowsTable(v, { subjects }) : h('p', { class: 'muted' }, 'none');
      else if (v && typeof v === 'object') body = kvTable(v);
      else body = h('p', null, cell(v, k));
      out.push(section(`Inspect · ${k}`, body));
    }
  }
  return out;
}

// @spec CAP-13#6.5
function viewDiagnostics() {
  const f = S.diagF;
  const all = allDiags();
  const caps = [...new Set(all.map((d) => d.cap))].sort();
  const shown = filterDiagnostics(all, f);
  const counts = SEVERITIES.map((s) => `${all.filter((d) => d.severity === s).length} ${s}`).join(' · ');
  const controls = h('div', { class: 'row filters' },
    SEVERITIES.map((s) => h('label', null, h('input', { type: 'checkbox', checked: f.severities.has(s),
      onchange: (ev) => { if (ev.target.checked) f.severities.add(s); else f.severities.delete(s); render(); } }), ` ${s}`)),
    h('input', { type: 'search', placeholder: 'code contains…', value: f.code, onchange: (ev) => { f.code = ev.target.value; render(); } }),
    h('select', { onchange: (ev) => { f.cap = ev.target.value; render(); } },
      h('option', { value: '' }, 'all caps'), caps.map((c) => h('option', { value: c, selected: f.cap === c }, c))),
    h('input', { type: 'search', placeholder: 'subject / message…', value: f.text, onchange: (ev) => { f.text = ev.target.value; render(); } }),
    h('select', { onchange: (ev) => { f.scope = ev.target.value; render(); } },
      h('option', { value: 'all', selected: f.scope === 'all' }, 'all tabs'), h('option', { value: 'active', selected: f.scope === 'active' }, 'active tab')));
  return [section('Diagnostics', h('p', { class: 'muted' }, `${all.length} total (${counts}); showing ${shown.length}. Verbatim from every response.`),
    controls, shown.length ? diagTable(shown) : h('p', { class: 'muted' }, 'No diagnostics match.'))];
}

// @spec CAP-13#5, CAP-13#7
function viewParity() {
  const P = S.parity;
  const fileInput = h('input', { type: 'file', accept: '.json,application/json',
    onchange: async (ev) => {
      const file = ev.target.files[0];
      if (!file) return;
      let parsed;
      try { parsed = JSON.parse(await readFile(file)); } catch (e) {
        P.report = null; P.errors = [{ path: '$', message: `not JSON: ${e.message}` }]; P.source = file.name;
        uiDiag('ui.report_invalid', 'error', file.name, `parity report is not valid JSON: ${e.message}`);
        render(); return;
      }
      setParityReport(parsed, file.name);
    } });
  const out = [section('Parity report (CAP-12 pob2-parity/1)', h('div', { class: 'row' }, 'Open report JSON ', fileInput,
    P.source ? h('span', { class: 'muted' }, ` source: ${P.source}`) : null))];
  if (P.errors) {
    out.push(section('ui.report_invalid', h('p', null, badge('invalid', 'bad'), ' Report rejected; nothing rendered.'),
      rowsTable(P.errors, { columns: ['path', 'message'] })));
    return out;
  }
  const r = P.report;
  if (!r) { out.push(h('p', { class: 'muted' }, 'No report loaded. Launch with `pob2 ui --report FILE` or open one above.')); return out; }

  const verdict = reportVerdict(r.verdict);
  const vobj = typeof r.verdict === 'object' ? r.verdict : {};
  const counts = vobj.counts ?? vobj;
  const mismatch = packMismatch(r);
  out.push(section('Header & verdict',
    h('div', { class: 'row' }, badge(verdict, verdict === 'green' ? 'ok big' : 'bad big'),
      ['pass', 'fail', 'divergence', 'oracle_error'].map((k) => (counts[k] !== undefined ? h('span', { class: 'count' }, `${k}: `, num(counts[k])) : null)),
      mismatch ? badge('pack mismatch', 'warn') : null),
    Array.isArray(vobj.failing_codes) && vobj.failing_codes.length ? h('p', null, 'failing codes: ', vobj.failing_codes.map((c) => [h('code', null, c), ' '])) : null,
    kvTable(r.header)));

  if (r.worst && typeof r.worst === 'object') {
    out.push(section('Worst errors per class', rowsTable(Object.entries(r.worst).map(([cls, w]) => ({ class: cls, rel_err: w?.rel_err, path: w?.path, entry: w?.entry })), { columns: ['class', 'rel_err', 'path', 'entry'] })));
  }

  const rows = flattenParity(r);
  const f = P.f;
  const opt = (vals, cur) => [...new Set(vals)].filter((x) => x !== '').sort().map((v) => h('option', { value: v, selected: cur === v }, v));
  const sel = (key, label, vals) => h('select', { onchange: (ev) => { f[key] = ev.target.value; render(); } }, h('option', { value: '' }, label), opt(vals, f[key]));
  const shown = filterParityRows(rows, f);
  const explainState = (row) => {
    if (!row.explain) return null;
    if (mismatch) return { disabled: true, why: 'ui.report_pack_mismatch' };
    if (!S.client?.hasFeature('breakdown')) return { disabled: true, why: 'unavailable(breakdown)' };
    return { disabled: false };
  };
  out.push(section(`Metrics (${shown.length} of ${rows.length})`,
    h('div', { class: 'row filters' }, sel('verdict', 'any verdict', rows.map((x) => x.verdict)), sel('class', 'any class', rows.map((x) => x.class)),
      sel('entry', 'any entry', rows.map((x) => x.entry)),
      h('input', { type: 'search', placeholder: 'metric path contains…', value: f.path, onchange: (ev) => { f.path = ev.target.value; render(); } })),
    h('table', { class: 'grid metrics' },
      h('thead', null, h('tr', null, ['entry', 'variant', 'query', 'path', 'class', 'rust', 'oracle', 'abs_err', 'rel_err', 'verdict', 'divergence_id', 'explain'].map((c) => h('th', null, c)))),
      h('tbody', null, shown.map((row) => {
        const ex = explainState(row);
        return h('tr', { class: `v-${row.verdict}` },
          h('td', null, row.entry), h('td', null, row.variant), h('td', null, h('code', null, row.query)), h('td', null, h('code', null, row.path)),
          h('td', null, row.class), h('td', { class: 'num' }, exactNum(row.rust)), h('td', { class: 'num' }, exactNum(row.oracle)),
          h('td', { class: 'num' }, exactNum(row.abs_err)), h('td', { class: 'num' }, exactNum(row.rel_err)),
          h('td', null, badge(row.verdict, row.verdict === 'pass' ? 'ok' : row.verdict === 'divergence' ? 'warn' : 'bad')),
          h('td', null, row.divergence_id), h('td', null, ex ? h('button', { disabled: ex.disabled, title: ex.why ?? 'open breakdown_tree',
            onclick: () => explain(row) }, ex.why ?? 'Explain') : ''));
      })))));

  const lanes = Array.isArray(r.platforms) ? r.platforms : [];
  const laneRows = lanes.filter((l) => !f.lane || l.target === f.lane);
  out.push(section(`Platform lanes (${lanes.length})`,
    lanes.length ? [h('div', { class: 'row filters' }, sel('lane', 'all lanes', lanes.map((l) => l.target))),
      h('table', { class: 'grid' }, h('thead', null, h('tr', null, ['target', 'runner', 'verdict', 'output hashes', 'first_mismatch'].map((c) => h('th', null, c)))),
        h('tbody', null, laneRows.map((l) => {
          const hashes = Array.isArray(l.hashes) ? l.hashes.map((x) => [`${x.entry ?? ''} ${x.variant ?? ''} ${typeof x.query === 'string' ? x.query : JSON.stringify(x.query ?? '')}`.trim(), x.hash])
            : Object.entries(l.hashes ?? l.output_hashes ?? {});
          return h('tr', { class: l.verdict && l.verdict !== 'green' && l.verdict !== 'pass' ? 'untrusted' : null },
            h('td', null, l.target), h('td', null, l.runner_kind ?? l.runner ?? ''),
            h('td', null, l.verdict ? badge(l.verdict, l.verdict === 'green' || l.verdict === 'pass' ? 'ok' : 'bad') : ''),
            h('td', null, hashes.length ? h('details', null, h('summary', null, `${hashes.length} hashes`),
              h('table', { class: 'kv' }, h('tbody', null, hashes.map(([k, v]) => h('tr', null, h('th', null, k), h('td', null, h('code', null, v))))))) : '—'),
            h('td', null, l.first_mismatch ? [h('code', null, l.first_mismatch.path ?? ''), l.first_mismatch.values ? kvTable(l.first_mismatch.values) : null] : '—'));
        })))] : h('p', { class: 'muted' }, 'No platform lanes in this report.')));

  const code = f.code.toLowerCase();
  const diagEntries = (r.entries ?? []).map((e, i) => ({ ref: entryRef(e, i), rust: e.rust_diagnostics ?? [], oracle: e.oracle_diagnostics ?? [] }))
    .filter((x) => (!f.entry || x.ref.entry === f.entry) && (x.rust.length || x.oracle.length));
  const byCode = (list) => list.filter((d) => !code || String(d.code).toLowerCase().includes(code));
  out.push(section('Rust vs oracle diagnostics',
    h('div', { class: 'row filters' }, h('input', { type: 'search', placeholder: 'diagnostic code contains…', value: f.code, onchange: (ev) => { f.code = ev.target.value; render(); } })),
    diagEntries.length ? diagEntries.map((x) => h('details', { class: 'group' }, h('summary', null, `${x.ref.entry} ${x.ref.variant} ${x.ref.query}`),
      h('div', { class: 'split' }, h('div', null, h('h3', null, `Rust (${byCode(x.rust).length})`), diagTable(byCode(x.rust), false)),
        h('div', null, h('h3', null, `Oracle (${byCode(x.oracle).length})`), diagTable(byCode(x.oracle), false)))))
      : h('p', { class: 'muted' }, 'No entry diagnostics.')));

  if (r.coverage && typeof r.coverage === 'object') {
    const cov = Object.entries(r.coverage).filter(([k]) => k !== 'delta').map(([k, v]) => ({ item: k, count: coverageCount(v), delta: coverageCount(r.coverage.delta?.[k]) }));
    out.push(section('Coverage', rowsTable(cov, { columns: ['item', 'count', 'delta'] })));
  }
  if (r.divergences && typeof r.divergences === 'object') {
    const used = Array.isArray(r.divergences.used) ? r.divergences.used : [];
    const stale = Array.isArray(r.divergences.stale) ? r.divergences.stale : [];
    out.push(section('Divergence registry', used.length ? rowsTable(used, { columns: ['id', 'kind', 'scope'] }) : h('p', { class: 'muted' }, 'No registered divergences used.'),
      stale.length ? h('p', null, badge(`${stale.length} stale`, 'bad'), ' ', stale.join(', ')) : null));
  }
  return out;
}

// @spec CAP-13#5
async function explain(row) {
  await guarded(`explain ${row.path}`, async () => {
    const r = await S.client.breakdownTree(row.explain);
    S.parity.explained = { row, result: r };
    const tab = S.tabs[S.active];
    if (tab && isCurrentResult(r, currentSnapshot(tab))) {
      const bd = bdState(tab);
      bd.choice = String(r?.stat ?? row.path);
      bd.actor = String(r?.actor ?? 'player');
      bd.result = r;
      bd.tried = `${currentSnapshot(tab)}|${parseStatChoice(bd.choice, bd.actor).stat}|${parseStatChoice(bd.choice, bd.actor).actor}`;
      const v = breakdownView(r);
      bd.open = new Set(v?.root ? [v.root.node_id] : []);
      S.panel = 'breakdown';
    }
    uiDiag('ui.explain', 'info', row.path, 'breakdown_tree loaded into the provenance breakdown panel', r);
  });
}

// @spec CAP-13#5
function viewAbout() {
  const caps = S.caps ?? S.rejectedCaps;
  const sdk = { version: SDK_VERSION, schema: SDK_SCHEMA, protocol: SDK_PROTOCOL, transport: S.client?.transport ?? '' };
  const out = [section('SDK (this bundle)', kvTable(sdk))];
  if (!caps) { out.push(section('Server', h('p', { class: 'muted' }, S.connDetail || 'Not connected.'))); return out; }
  out.push(section(S.conn === 'incompatible' ? 'Server (rejected: incompatible)' : 'Server capabilities', kvTable({
    version: caps.version, protocol: caps.protocol, schemas: caps.schemas, pack_hash: caps.pack_hash, tree_versions: caps.tree_versions,
    platform: caps.platform ? `${caps.platform.os} / ${caps.platform.arch}${caps.platform.target ? ` (${caps.platform.target})` : ''}` : undefined,
    transport: caps.transport, limits: caps.limits,
  })));
  const feats = [...new Set([...KNOWN_FEATURES, ...(caps.features ?? [])])];
  out.push(section('Features', rowsTable(feats.map((f) => ({ feature: f, status: (caps.features ?? []).includes(f) ? 'enabled' : 'unavailable',
    panels: PANELS.filter((p) => p.feature === f).map((p) => p.title).join(', ') })), { columns: ['feature', 'status', 'panels'] })));
  out.push(section(`Methods (${(caps.methods ?? []).length})`, h('p', { class: 'methods' }, (caps.methods ?? []).map((m) => [h('code', null, m), ' ']))));
  const st = S.selftest;
  out.push(section('Self-test', h('div', { class: 'row' }, h('button', { disabled: S.conn !== 'ready' || !S.client?.supports('selftest'), onclick: runSelftest }, 'Run selftest'),
    st ? [badge(`${st.passed} passed`, 'ok'), badge(`${st.failed} failed`, st.failed ? 'bad' : 'ok')] : null),
  st ? [st.platform ? kvTable(st.platform) : null, rowsTable((st.checks ?? []).map((c) => ({ name: c.name, status: c.ok ? 'ok' : 'error', detail: c.detail }))
    , { columns: ['name', 'status', 'detail'] })] : null));
  return out;
}

// @spec CAP-13#6.7
function viewUnavailable(p, st) {
  const why = st.feature
    ? `It is enabled when the server advertises the "${st.feature}" feature in capabilities.features.`
    : `It is enabled when the server lists "${st.method}" in capabilities.methods.`;
  return [h('section', { class: 'card unavailable' }, h('h2', null, p.title), h('p', null, badge(unavailableLabel(st), 'warn')),
    h('p', null, `This panel lands with ${p.milestone ?? 'a later milestone'}. ${why}`),
    p.blurb ? h('p', { class: 'muted' }, p.blurb) : null)];
}

// @spec CAP-13#6.7
function viewFuture(p) {
  return [h('section', { class: 'card' }, h('h2', null, p.title), h('p', null, badge(`feature ${p.feature} advertised`, 'ok')),
    h('p', null, `This bundle does not draw this view yet (${p.milestone}); the server is ready for it.`), h('p', { class: 'muted' }, p.blurb))];
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

/** Panels that show the active tab (kept when switching tabs). */

const TAB_PANELS = ['info', 'diagnostics', 'tree', 'summary', 'items', 'skills', 'config', 'breakdown', 'history', 'export', 'heatmap', 'upgrade', 'realism', 'authoring', 'combo'];

const CONN_TEXT = {
  connecting: ['connecting…', 'info'], ready: ['connected', 'ok'], incompatible: ['ui.sdk_incompatible', 'bad'],
  unauthorized: ['unauthorized', 'bad'], lost: ['ui.connection_lost', 'bad'], offline: ['server unreachable', 'bad'],
};

// @spec CAP-13#6.7, CAP-13#7
function render() {
  if (typeof document === 'undefined') return;
  const [text, kind] = CONN_TEXT[S.conn];
  const conn = document.getElementById('conn');
  conn.className = `chip ${kind}`;
  conn.textContent = S.busy ? `${text} · ${S.busy}…` : (S.caps ? `${text} · ${S.caps.transport ?? S.client.transport}` : text);
  document.getElementById('transport')?.replaceChildren(...transportBar().filter(Boolean));

  const tabs = document.getElementById('tabs');
  tabs.replaceChildren(...S.tabs.map((t, i) => h('span', { class: `tab ${i === S.active ? 'active' : ''}` },
    h('button', { class: 'tab-label', onclick: () => { S.active = i; if (!TAB_PANELS.includes(S.panel)) S.panel = 'info'; render(); } }, tabLabel(t),
      tabDiags(t).some((d) => d.severity === 'error') ? badge('!', 'bad') : null),
    h('button', { class: 'tab-close', title: 'close tab and drop the build', onclick: () => closeTab(i) }, '×'))));

  const banner = document.getElementById('banner');
  const bannerBody = [];
  if (S.conn === 'incompatible') {
    const sv = S.rejectedCaps;
    bannerBody.push(h('strong', null, 'ui.sdk_incompatible: '), `this UI speaks ${SDK_PROTOCOL} / ${SDK_SCHEMA} (SDK ${SDK_VERSION}); the server reports ${sv?.protocol ?? '?'} / ${(sv?.schemas ?? []).join(', ') || '?'} (version ${sv?.version ?? '?'}). Nothing is evaluated.`);
  } else if (S.conn === 'lost') {
    bannerBody.push(h('strong', null, 'ui.connection_lost: '), `${S.connDetail}. Results are read-only and stale; edits are never replayed. `,
      h('button', { onclick: () => connect() }, 'Reconnect'));
  } else if (S.conn === 'unauthorized' || S.conn === 'offline') {
    bannerBody.push(h('strong', null, S.conn === 'unauthorized' ? 'rpc.unauthorized: ' : 'ui.connection_lost: '), S.connDetail, ' ', h('button', { onclick: () => connect() }, 'Retry'));
  }
  banner.hidden = !bannerBody.length;
  banner.replaceChildren(...bannerBody);

  const nav = document.getElementById('nav');
  nav.replaceChildren(...PANELS.map((p) => {
    const st = panelState(p, S.caps);
    return h('button', { class: `nav-item ${S.panel === p.id ? 'active' : ''} ${st.state}`, onclick: () => { S.panel = p.id; render(); } },
      p.title, st.state === 'unavailable' ? h('small', null, unavailableLabel(st)) : null,
      p.id === 'diagnostics' ? h('small', null, `${allDiags().length}`) : null);
  }));

  const main = document.getElementById('main');
  main.classList.toggle('stale', S.conn === 'lost');
  const panel = PANELS.find((p) => p.id === S.panel) ?? PANELS[0];
  let body;
  const pst = panelState(panel, S.caps);
  if (panel.needsServer && S.conn !== 'ready' && S.conn !== 'lost' && !(TAB_PANELS.includes(panel.id) && S.tabs.length)) {
    body = [section(panel.title, h('p', { class: 'muted' }, S.conn === 'connecting' ? 'Connecting to the pob2 server…' : `Unavailable: ${S.connDetail || S.conn}`))];
  } else if (pst.state === 'unavailable') {
    body = viewUnavailable(panel, pst);
  } else {
    body = panel.id === 'import' ? viewImport() : panel.id === 'corpus' ? viewCorpus() : panel.id === 'info' ? viewInfo() : panel.id === 'diagnostics' ? viewDiagnostics()
      : panel.id === 'parity' ? viewParity() : panel.id === 'about' ? viewAbout() : panel.id === 'tree' ? viewTree()
        : panel.id === 'summary' ? viewSummary() : panel.id === 'items' ? viewItems() : panel.id === 'skills' ? viewSkills()
          : panel.id === 'config' ? viewConfig() : panel.id === 'breakdown' ? viewBreakdown() : panel.id === 'history' ? viewHistory()
            : panel.id === 'export' ? viewExport() : panel.id === 'heatmap' ? viewHeatmap() : panel.id === 'upgrade' ? viewUpgrade()
              : panel.id === 'realism' ? viewRealism() : panel.id === 'encyclopedia' ? viewEncyclopedia()
                : panel.id === 'authoring' ? viewAuthoring() : panel.id === 'combo' ? viewCombo() : viewFuture(panel);
    const eb = TAB_PANELS.includes(panel.id) ? elsewhereSection(S.tabs[S.active]) : null;
    if (eb) body = [eb, ...body];
  }
  if (panel.id !== 'tree' && panel.id !== 'heatmap') hideTip();
  main.replaceChildren(...body.flat().filter(Boolean));
  main.setAttribute('data-panel', panel.id);
  if (S.scrollFocus) { S.scrollFocus = false; main.querySelector('.focused')?.scrollIntoView?.({ block: 'center' }); }
}

/** Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z) undo / redo the active tab's edit session, outside text fields. */
// @spec CAP-13#5, CAP-13#6.4
function onGlobalKey(ev) {
  const act = historyShortcut(ev);
  if (!act) return;
  const t = ev.target;
  if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName ?? ''))) return;
  const tab = S.tabs[S.active];
  if (!tab?.session || S.conn !== 'ready') return;
  ev.preventDefault();
  sessionStep(tab, act);
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

/** SDK client for `transport` (`http` / `ws` against this origin with the launch token, or `wasm` on the in-page engine). */
// @spec CAP-13#5, CAP-13#6.6, CAP-11#5.4
function makeClient(transport) {
  const c = transport === 'wasm'
    ? new Pob2Client({ transport: 'wasm', wasm: wasmEngine(), layoutStore: makeLayoutStore(S.storage) })
    : new Pob2Client({ url: location.origin, token: S.token, transport, layoutStore: makeLayoutStore(S.storage) });
  c.on('diagnostic', (d) => { if (d) { S.uiDiags.push({ ...d, origin: 'sdk' }); render(); } });
  c.on('close', () => { if (S.client === c) onLost('WebSocket closed'); });
  return c;
}

// @spec CAP-13#6.6
function main() {
  const { token, params, rest } = parseFragment(location.hash);
  // Remove the token from the address bar and history (CAP-13 §6.6); keep other fragment params.
  history.replaceState(null, '', location.pathname + location.search + (rest ? `#${rest}` : ''));
  S.launch = params;
  const want = params.get('panel');
  if (want && PANELS.some((p) => p.id === want)) { S.panel = want; S.initialPanel = want; }
  let storage = null;
  try { storage = globalThis.localStorage ?? null; } catch { storage = null; }
  S.token = token;
  S.storage = storage;
  S.transport = launchTransport(params);
  if (S.transport === 'wasm' && !wasmEngine()) {
    uiDiag('ui.feature_unavailable', 'info', 'WASM mode', `#transport=wasm requested but ${currentTransportStatus().wasm.reason}; using loopback-http`);
    S.transport = 'http';
  }
  S.client = makeClient(S.transport);
  document.addEventListener('keydown', onGlobalKey);
  render();
  connect();
}

Object.assign(UI, { makeClient, render });

if (typeof document !== 'undefined' && typeof location !== 'undefined') main();
