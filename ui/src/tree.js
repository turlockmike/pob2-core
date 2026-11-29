// pob2 UI · passive tree geometry, viewport/canvas math, hit-test, and layout store (pure; zero DOM access).

import { fmtNum } from './format.js';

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
