// pob2 UI · M3 live hover/heatmap/upgrade/subscription & M4 corpus/round-trip/clipboard/transport views.

import { reportVerdict } from '../../sdk/ts/src/index.js';
import { PANELS, fmtNum, panelState, unavailableLabel } from './format.js';
import { boundsOf, normNodeId } from './tree.js';
import { EXPORT_FORMATS, editSessionState, editSummary, errorDiagnostics, isCurrentResult, openEditSession } from './calcs.js';
import { CORPUS_SCHEMA, HEAT_STATS, HEAT_STEPS, RED_FLAG_LABELS, SWAP_KINDS, UPGRADE_STATS, corpusArchetypes, corpusGateStatus, defaultHeat, elsewhereBanner, featureState, fetchHoverDelta, filterCorpus, foreignChange, gateBadge, heatColorMap, heatField, heatLegend, hoverDeltaState, hoverPlan, itemCandidateLabel, mergeCorpus, parseCandidates, parseClipboardItem, powerPathIds, powerReportRows, powerRowsView, previewSwap, redFlagClass, roundTripView, runRoundTrip, runSweep, runUpgrade, shouldSubscribe, splitItemCandidates, subscribeChanges, subscribeState, swapEdits, sweepMethod, sweepSpec, transportStatus, upgradeCandidates, upgradeRowsView, upgradeSpec, validateManifest } from './sweeps.js';
import { S, UI, afterRevisionChange, badge, connect, currentSnapshot, deltaList, guarded, h, loadFixture, loadFixtures, onLost, readFile, record, refreshServerBuilds, refreshTab, section, sessionEdit, uiDiag, unavailableChip } from './render_core.js';
import { T, detailKey, ensureTreeDom, fitTo, loadTree, readTreeColors, renderTreeSide, scheduleTreePaint, treeVS } from './render_tree.js';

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
export function redFlagBadges(flags) {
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
export function viewHeatmap() {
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
export function viewUpgrade() {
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
export function elsewhereSection(tab) {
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
export function viewCorpus() {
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
export function wasmEngine() {
  const e = globalThis.pob2Engine;
  return e && typeof e.call === 'function' ? e : null;
}

// @spec CAP-13#6.6
export function currentTransportStatus() {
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
export function transportBar() {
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
