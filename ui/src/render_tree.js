// pob2 UI · M1 passive tree canvas rendering, pointer/keyboard interaction, node detail & search views.

import { fmtNum, fullNum } from './format.js';
import { FILTER_MODE, WEAPON_FILTERS, allocatedBounds, arcSweep, boundsOf, edgeVisual, expandBounds, fetchTreeData, fitView, hitTest, indexState, layoutBounds, localSearch, missingCoordinates, nodeKind, nodeVisual, panBy, parseStatusClass, pointsRows, project, screenRadius, searchResultIds, zoomAt } from './tree.js';
import { canRedo, canUndo, editSessionState, errorDiagnostics } from './calcs.js';
import { HEAT_STEPS, hoverDeltaState, hoverHighlightSets } from './sweeps.js';
import { S, UI, badge, clickEditsOn, h, kvTable, onLost, record, rowsTable, section, sessionPart, sessionStep, treeClickEdit, uiDiag, unavailableChip, wsBadge } from './render_core.js';

// ---------------------------------------------------------------------------
// M1 views: passive tree canvas
// ---------------------------------------------------------------------------

/** Persistent canvas controller (one canvas, bound to the active tab's tree view state). */
export const T = { root: null, wrap: null, canvas: null, tip: null, side: null, colors: null, raf: 0, drag: null, hoverTimer: 0, hoverCtl: null };

const TREE_COLOR_VARS = {
  bg: '--tree-bg', edge: '--tree-edge', unalloc: '--tree-unalloc', alloc: '--tree-alloc', ws1: '--tree-ws1', ws2: '--tree-ws2',
  path: '--tree-path', orphan: '--tree-orphan', hit: '--tree-hit', hover: '--tree-hover', ring: '--tree-ring', label: '--fg',
  granted: '--tree-granted', instilled: '--tree-instilled', jewel: '--tree-jewel', class_start: '--tree-start', partial: '--tree-partial',
};

// @spec CAP-13#5
export function readTreeColors() {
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
export function treeVS(tab) {
  if (!tab.tree) tab.tree = { data: null, loading: false, error: null, filter: 'both', view: null, hover: null, pinned: null, details: new Map(), hovers: new Map(), hits: new Set(), search: '', searchSource: '' };
  if (!tab.tree.hovers) tab.tree.hovers = new Map();
  return tab.tree;
}

// @spec CAP-13#5, CAP-13#6.3
export function ensureTreeDom() {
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
export function fitTo(tab, bounds) {
  if (!bounds) return;
  const v = currentView(tab);
  tab.tree.view = fitView(expandBounds(bounds, 150), v.width, v.height);
  scheduleTreePaint();
}

// @spec CAP-13#5, CAP-13#6.3
export function scheduleTreePaint() {
  if (T.raf || typeof requestAnimationFrame === 'undefined') return;
  T.raf = requestAnimationFrame(() => { T.raf = 0; paintTree(); });
}

// @spec CAP-13#5, CAP-13#7
export function detailKey(tab, id) {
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
export function hideTip() { if (T.tip) T.tip.hidden = true; }

// @spec CAP-13#5, CAP-13#7
export function renderTreeSide(tab) {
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
export async function loadTree(tab) {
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
export function viewTree() {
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
