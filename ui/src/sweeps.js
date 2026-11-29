// pob2 UI · M3 hover delta, Node Power heatmap, swap/upgrade ranker & M4 corpus, round-trip, clipboard, transport helpers (pure; zero DOM access).

import { makeEdit } from '../../sdk/ts/src/index.js';
import { entryRef, fmtNum, fullNum, panelState } from './format.js';
import { nodeKind, normNodeId } from './tree.js';
import { EXPORT_FORMATS, bindValue, deltaCells, sessionReadParams, statPrec } from './calcs.js';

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
