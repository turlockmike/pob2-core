// pob2 Reference & Testing UI — CAP-13 M0 shell + M1 views. Built only on @pob2/sdk (./sdk.js); zero game
// math: every number shown is an SDK response field, formatted for display only (CAP-13 §6.2).
// Views (CAP-13 §5/§6.7): M0 import & fixtures, info & inspect, diagnostics, parity diff, about & self-test;
// M1 passive tree canvas, pools/defences summary, items & runes inspector; M2 part 1 offence & ailment cards,
// per-query combat preset bar (evaluate), skills & socket groups with main-group selector (set_main), config
// inspector (config_schema / config_get); unavailable(…) cards for everything the server does not advertise.

import {
  Pob2Client, validateParityReport, reportVerdict, KNOWN_FEATURES, SDK_SCHEMA, SDK_PROTOCOL, SDK_VERSION,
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
function entryRef(e, i) {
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
export const PANELS = [
  { id: 'import', title: 'Build import & fixtures', feature: null, needsServer: true },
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
  { id: 'heatmap', title: 'Node Power heatmap', feature: 'heatmap', milestone: 'M3', future: true,
    blurb: 'Per-node raw values coloured from the SDK scale, depth filter, streaming progress.' },
  { id: 'breakdown', title: 'Provenance breakdown', feature: 'breakdown', milestone: 'M2', future: true,
    blurb: 'Expandable breakdown_tree with BASE/INC/MORE buckets and linked sources.' },
  { id: 'history', title: 'Edit history & export', feature: 'edit_session', milestone: 'M2', future: true,
    blurb: 'Revision list, undo/redo, diff and commit through CAP-11 edit sessions.' },
];

/**
 * Panel state from capabilities: `ready`, `unavailable` with the missing `feature`, or `unavailable`
 * with the missing `method` (checked only when the server lists methods, as the SDK does).
 */
// @spec CAP-13#6.7, CAP-13#7
export function panelState(panel, caps) {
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
export async function fetchTreeData(client, buildId, treeVersion, mode = 0) {
  const [layout, state] = await Promise.all([client.treeLayout(treeVersion), client.treeState(buildId, { mode })]);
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
  { title: 'Defences', actor: 'player', rows: [['Armour', 'Armour', '', 2], ['Evasion', 'Evasion', '', 2],
    ['PhysicalDamageReduction', 'Physical damage reduction', '%', 2], ['BlockChance', 'Block chance', '%', 2],
    ['SpellBlockChance', 'Spell block chance', '%', 2], ['EffectiveMovementSpeedMod', 'Movement speed modifier', '×', 2]] },
  { title: 'Resistances', actor: 'player', rows: [['FireResist', 'Fire', '%', 2], ['ColdResist', 'Cold', '%', 2],
    ['LightningResist', 'Lightning', '%', 2], ['ChaosResist', 'Chaos', '%', 2]] },
  { title: 'Effective HP', actor: 'player', rows: [['TotalEHP', 'Total EHP', '', 2], ['PhysicalMaximumHitTaken', 'Physical max hit', '', 2],
    ['FireMaximumHitTaken', 'Fire max hit', '', 2], ['ColdMaximumHitTaken', 'Cold max hit', '', 2],
    ['LightningMaximumHitTaken', 'Lightning max hit', '', 2], ['ChaosMaximumHitTaken', 'Chaos max hit', '', 2]] },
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
};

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
  S.busy = label; render();
  try { return await fn(); } catch (e) {
    if (e?.stale) return undefined; // SDK already logged sdk.stale_response
    if (e?.code === 'transport') onLost(e.message);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', label, e?.message ?? String(e), e?.data);
    return undefined;
  } finally { S.busy = ''; render(); }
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
  const [info, inspect, groups] = await Promise.allSettled([c.info(tab.build_id), c.inspect(tab.build_id), c.groups(tab.build_id)]);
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
  render();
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
  render();
}

// @spec CAP-13#7, CAP-13#6.7, CAP-11#5.2
async function connect() {
  S.conn = 'connecting'; render();
  const c = S.client;
  try {
    S.caps = await c.connect();
    S.conn = 'ready';
    S.connDetail = '';
    for (const p of PANELS) {
      const st = panelState(p, S.caps);
      if (st.state === 'unavailable') {
        uiDiag('ui.feature_unavailable', 'info', p.title, st.feature
          ? `panel "${p.title}" needs feature "${st.feature}", which this server does not advertise`
          : `panel "${p.title}" needs method "${st.method}", which is not in capabilities.methods`);
      }
    }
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
  render();
}

// @spec CAP-13#5
async function loadFixtures() {
  try {
    const f = await S.client.getJson('/fixtures');
    const entries = Array.isArray(f) ? f : f?.entries;
    S.fixtures = Array.isArray(entries) ? entries : null;
  } catch { S.fixtures = null; }
}

// @spec CAP-13#5, CAP-13#7
async function loadServerReport() {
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
    const text = await S.client.getText(`/fixtures/${encodeURIComponent(id)}`);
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
  render();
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

// @spec CAP-13#6.5
function trustBadge(tab) {
  const errs = tabDiags(tab).filter((d) => d.severity === 'error');
  return errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok');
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
    uiDiag('ui.explain', 'info', row.path, 'breakdown_tree loaded; the provenance panel renders it from M2', r);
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
// M1 views: passive tree canvas
// ---------------------------------------------------------------------------

/** Persistent canvas controller (one canvas, bound to the active tab's tree view state). */
const T = { root: null, wrap: null, canvas: null, tip: null, side: null, colors: null, raf: 0, drag: null, hoverTimer: 0, hoverCtl: null };

const TREE_COLOR_VARS = {
  bg: '--tree-bg', edge: '--tree-edge', unalloc: '--tree-unalloc', alloc: '--tree-alloc', ws1: '--tree-ws1', ws2: '--tree-ws2',
  path: '--tree-path', orphan: '--tree-orphan', hit: '--tree-hit', hover: '--tree-hover', ring: '--tree-ring', label: '--fg',
  granted: '--tree-granted', instilled: '--tree-instilled', jewel: '--tree-jewel', class_start: '--tree-start',
};

// @spec CAP-13#5
function readTreeColors() {
  const cs = getComputedStyle(document.documentElement);
  const out = {};
  for (const [k, v] of Object.entries(TREE_COLOR_VARS)) out[k] = cs.getPropertyValue(v).trim() || '#888';
  T.colors = out;
  return out;
}

// @spec CAP-13#5
function treeTab() {
  const tab = S.tabs[S.active];
  return S.panel === 'tree' && tab?.tree?.data ? tab : null;
}

// @spec CAP-13#5
function treeVS(tab) {
  if (!tab.tree) tab.tree = { data: null, loading: false, error: null, filter: 'both', view: null, hover: null, pinned: null, details: new Map(), hits: new Set(), search: '', searchSource: '' };
  return tab.tree;
}

// @spec CAP-13#5, CAP-13#6.3
function ensureTreeDom() {
  if (T.root) return T.root;
  T.canvas = h('canvas', { class: 'tree-canvas', tabindex: 0, 'aria-label': 'Passive tree: drag to pan, wheel to zoom, click a node to pin it' });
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
  return {
    hits: tv.hits ?? new Set(),
    preview: ok && !st?.allocated ? new Set(d.path ?? []) : new Set(),
    orphans: ok && st?.allocated ? new Set(d.orphans_if_removed ?? []) : new Set(),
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
    const vis = nodeVisual(stateIdx.get(n.id), filter);
    const kind = nodeKind(n);
    const k = `${vis.fill}|${kind}|${vis.dim || vis.unreachable ? 1 : 0}`;
    if (!nodeBuckets.has(k)) nodeBuckets.set(k, []);
    nodeBuckets.get(k).push([p, r]);
    if (vis.mark && !vis.dim) marks.push([vis.mark, p, r]);
    if (view.scale >= 0.3 && (kind === 'notable' || kind === 'keystone' || kind === 'class_start')) labels.push([n.name, p, r]);
  }
  for (const [k, list] of [...nodeBuckets].sort((x, y) => FILL_ORDER.indexOf(x[0].split('|')[0]) - FILL_ORDER.indexOf(y[0].split('|')[0]))) {
    const [fill, kind, dim] = k.split('|');
    ctx.globalAlpha = dim === '1' ? 0.3 : 1;
    ctx.fillStyle = C[fill];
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
    const d = await S.client.nodeDetail(id, { build: tab.build_id, mode: tv.data.mode }, ctl ? { signal: ctl.signal } : undefined);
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
function wsBadge(ws) {
  return ws === 1 ? badge('Weapon Set I', 'ws1') : ws === 2 ? badge('Weapon Set II', 'ws2') : null;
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
    body.push(h('h2', null, 'Node detail'), h('p', { class: 'muted' }, 'Hover a node for a tooltip; click to pin it here. Drag to pan, wheel to zoom, F fits the build.'));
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
    const data = await fetchTreeData(S.client, tab.build_id, version, FILTER_MODE[tv.filter] ?? 0);
    record(tab, 'tree_layout', data.layout);
    record(tab, 'tree_state', data.state);
    tv.data = data;
    tv.error = null;
    tv.details = new Map();
    if (tv.search) tv.hits = localSearch(data.layout.nodes, tv.search);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tv.error = `${e?.code ?? 'error'}: ${e?.message ?? e}`;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:tree`, e?.message ?? String(e));
    }
  } finally {
    tv.loading = false;
    render();
  }
}

/** Re-read tree_state only (new alloc mode or refresh); the cached layout is untouched (CAP-13 §6.3). */
// @spec CAP-13#5, CAP-13#6.3
async function reloadTreeState(tab) {
  const tv = tab.tree;
  if (!tv.data) return;
  const mode = FILTER_MODE[tv.filter] ?? 0;
  try {
    const state = await S.client.treeState(tab.build_id, { mode });
    record(tab, 'tree_state', state);
    tv.data = { ...tv.data, state, stateIdx: indexState(state), missing: missingCoordinates(tv.data.index, state), mode };
    tv.details = new Map();
  } catch (e) {
    if (!e?.stale) uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:tree_state`, e?.message ?? String(e));
  }
  render();
}

// @spec CAP-13#5
async function runTreeSearch(tab, query) {
  const tv = tab.tree;
  tv.search = query;
  if (!query.trim()) { tv.hits = new Set(); tv.searchSource = ''; render(); return; }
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
  render();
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
    const msg = tv.error ? h('p', null, badge('error', 'bad'), ' ', tv.error, ' ', h('button', { onclick: () => { tv.error = null; render(); } }, 'Retry'))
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
    errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : null);
  const points = h('div', { class: 'row points' }, pointsRows(tv.data.state.points).map((r) =>
    h('span', { class: `point ${r.key}` }, `${r.label}: `, h('strong', { class: 'num', title: typeof r.value === 'number' ? fullNum(r.value) : null }, r.text))));
  renderTreeSide(tab);
  scheduleTreePaint();
  return [section(`Passive tree — ${tab.label} (${tv.data.layout.tree_version ?? ''})`, toolbar, points,
    imbalance.map((d) => h('p', null, badge(d.code, 'warn'), ' ', d.message, ' — the filter changes highlighting only, never allocation.')),
    treeLegend()), T.root];
}

// ---------------------------------------------------------------------------
// M1 views: pools & defences summary, items & runes
// ---------------------------------------------------------------------------

// @spec CAP-13#5, CAP-11#6.4
async function loadSummary(tab) {
  try {
    const r = await S.client.summary(tab.build_id);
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
    render();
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
    queueMicrotask(async () => { await loadEvaluation(tab, preset); render(); });
  }
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.summaryLoading, onclick: () => { tab.summaryLoading = true; tab.evals = null; loadSummary(tab); render(); } }, 'Refresh');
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
  if (Array.isArray(s.fullDPS) && s.fullDPS.length) {
    out.push(section('Full DPS rows', h('table', { class: 'grid' },
      h('thead', null, h('tr', null, ['name', 'part', 'dps', 'count', 'source'].map((c) => h('th', null, c)))),
      h('tbody', null, s.fullDPS.map((r) => h('tr', null, h('td', null, r.name ?? ''), h('td', null, r.part ?? ''),
        h('td', null, num(r.dps, 1)), h('td', null, cell(r.count)), h('td', null, r.source ?? '')))))));
  }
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
  return h('section', { class: `card item${bad ? ' untrusted' : ''}` },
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

/** The tab's current Snapshot: the SDK's latest observation for the build, else the last info. */
// @spec CAP-13#4, CAP-11#5.5
function currentSnapshot(tab) {
  return S.client?.latestSnapshot(tab.build_id) ?? tab.info?.snapshot_id;
}

/** Evaluate `preset` for the tab without mutating the build (CAP-10 §6.7); stale answers are dropped. */
// @spec CAP-13#5, CAP-13#6.3, CAP-10#6.7, CAP-11#7.2
async function loadEvaluation(tab, preset) {
  if (preset === 'saved' || !S.client?.supports('evaluate')) return;
  const snap = currentSnapshot(tab);
  try {
    const r = await S.client.evaluate({ preset }, tab.build_id);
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
    S.busy = `evaluate ${preset}`; render();
    await loadEvaluation(tab, preset);
    S.busy = '';
  }
  render();
}

/** Evaluate every preset for the side-by-side comparison. */
// @spec CAP-13#5, CAP-10#6.7
async function compareAllPresets(tab) {
  S.busy = 'evaluate presets'; render();
  for (const [id] of PRESET_BAR) {
    if (id !== 'saved' && !presetSummary(tab.summary, tab.evals?.by, id, currentSnapshot(tab))) await loadEvaluation(tab, id);
  }
  S.busy = ''; render();
}

/** Make `index` the main socket group via `set_main`; then re-read everything for the new Snapshot. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function chooseMainGroup(tab, index) {
  await guarded(`set_main ${index}`, async () => {
    const r = await S.client.setMain(index, tab.build_id);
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
    render();
  }
}

// @spec CAP-13#6.7
function unavailableChip(st) {
  return st.state === 'unavailable' ? badge(unavailableLabel(st), 'warn') : null;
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
function gemChip(g) {
  return h('span', { class: `gem ${g.support ? 'support' : 'active'}` }, g.name,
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
  const canSet = sm.state === 'ready' && S.conn === 'ready';
  const diags = [...tabDiags(tab), ...(Array.isArray(tab.summary?.unsupported_hooks) ? tab.summary.unsupported_hooks : [])];
  const rows = skillGroupRows(groups, tab.inspect, diags);
  const subjects = untrustworthySubjects(tabDiags(tab));
  const head = section(`Skills & socket groups — ${tab.label}`,
    h('div', { class: 'row' }, trustBadge(tab), badge(`${rows.length} groups`, 'info'), unavailableChip(sm),
      h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh')),
    h('p', { class: 'muted' }, canSet
      ? 'Set main calls set_main, which publishes a new Snapshot of the server build; every panel then re-reads it.'
      : 'Main-group selection needs the "set_main" method in capabilities.methods; groups are shown read-only.'));
  const cards = rows.map((r) => h('section', { class: `card group${r.main ? ' main' : ''}${r.enabled ? '' : ' disabled'}${rowIsUntrustworthy(r, subjects) ? ' untrusted' : ''}`, 'data-group': String(r.index) },
    h('h2', null, `#${r.index} ${r.label}`, ' ',
      badge(r.enabled ? 'enabled' : 'disabled', r.enabled ? 'ok' : 'info'),
      r.main ? [' ', badge('main', 'ok')] : null,
      r.fullDPS ? [' ', badge('Full DPS', 'info')] : null,
      r.weaponSet ? [' ', wsBadge(r.weaponSet)] : null,
      r.hooks.length ? [' ', badge(`${r.hooks.length} unsupported hook${r.hooks.length > 1 ? 's' : ''}`, 'warn')] : null),
    h('p', { class: 'muted' }, r.slot ? `slot ${r.slot}` : 'no slot'),
    h('div', { class: 'gems' }, r.gems.length ? r.gems.map(gemChip) : h('span', { class: 'muted' }, 'no gems')),
    r.hooks.length ? h('ul', { class: 'lines' }, r.hooks.map((d) => h('li', { class: 'line ps-partial' }, badge(d.code, 'warn'), ' ', d.message))) : null,
    h('div', { class: 'row' }, h('button', {
      disabled: !canSet || r.main, title: canSet ? `set_main ${r.index}` : unavailableLabel(sm),
      onclick: () => chooseMainGroup(tab, r.index),
    }, r.main ? 'Main group' : 'Set main'))));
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
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.configLoading, onclick: () => { tab.configLoading = true; loadConfig(tab); render(); } }, 'Refresh');
  const cur = tab.configCur;
  if (!cur || !isCurrentResult(cur, currentSnapshot(tab))) {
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
      h('tbody', null, list.map((r) => h('tr', { 'data-var': r.var, class: r.known ? null : 'untrusted' },
        h('td', null, h('code', null, r.var)), h('td', null, r.label), h('td', null, r.type),
        h('td', null, cell(r.value)), h('td', null, cell(r.default)),
        h('td', null, badge(r.status, r.status === 'input' ? 'ok' : r.status === 'unknown' ? 'warn' : 'info')),
        h('td', null, r.gate ? badge(r.gate, r.gate === 'inactive' ? 'warn' : 'ok') : ''),
        h('td', { class: 'muted' }, r.choices.join(' · '))))))));
  }
  return out;
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

/** Panels that show the active tab (kept when switching tabs). */
const TAB_PANELS = ['info', 'diagnostics', 'tree', 'summary', 'items', 'skills', 'config'];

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
    body = panel.id === 'import' ? viewImport() : panel.id === 'info' ? viewInfo() : panel.id === 'diagnostics' ? viewDiagnostics()
      : panel.id === 'parity' ? viewParity() : panel.id === 'about' ? viewAbout() : panel.id === 'tree' ? viewTree()
        : panel.id === 'summary' ? viewSummary() : panel.id === 'items' ? viewItems() : panel.id === 'skills' ? viewSkills()
          : panel.id === 'config' ? viewConfig() : viewFuture(panel);
  }
  if (panel.id !== 'tree') hideTip();
  main.replaceChildren(...body.flat().filter(Boolean));
  main.setAttribute('data-panel', panel.id);
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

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
  S.client = new Pob2Client({ url: location.origin, token, transport: params.get('transport') === 'ws' ? 'ws' : 'http', layoutStore: makeLayoutStore(storage) });
  S.client.on('diagnostic', (d) => { if (d) { S.uiDiags.push({ ...d, origin: 'sdk' }); render(); } });
  S.client.on('close', () => onLost('WebSocket closed'));
  render();
  connect();
}

if (typeof document !== 'undefined' && typeof location !== 'undefined') main();
