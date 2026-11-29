// pob2 UI · DOM helpers, shared app state (S), late-bound UI hook bus, and core SDK / edit-session actions.

import { validateParityReport } from '../../sdk/ts/src/index.js';
import { PANELS, SEVERITIES, fmtNum, fullNum, panelState, rowIsUntrustworthy, sniffFormat, unavailableLabel, untrustworthySubjects } from './format.js';
import { applySessionEdits, canRedo, canUndo, clickEdit, commitEditSession, editSessionState, fullDpsSelection, openEditSession, sendFullDps, sessionReadParams, stepSession } from './calcs.js';

// ---------------------------------------------------------------------------
// DOM helpers
// ---------------------------------------------------------------------------

// @spec CAP-13#6.1
export function h(tag, attrs, ...children) {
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
export const badge = (text, kind) => h('span', { class: `badge ${kind ?? ''}` }, text);
// @spec CAP-13#6.1, CAP-13#6.2
export const num = (v, prec = 2) => h('span', { class: 'num', title: typeof v === 'number' ? fullNum(v) : null }, fmtNum(v, prec));

// @spec CAP-13#6.1, CAP-13#6.2
export function cell(v, key) {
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
export function kvTable(obj, keys) {
  const ks = keys ?? Object.keys(obj);
  return h('table', { class: 'kv' }, h('tbody', null, ks.filter((k) => obj[k] !== undefined).map((k) => h('tr', null, h('th', null, k), h('td', null, cell(obj[k], k))))));
}

// @spec CAP-13#6.1, CAP-13#6.5
export function rowsTable(rows, opts = {}) {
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
export function section(title, ...body) {
  return h('section', { class: 'card' }, h('h2', null, title), ...body);
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

/** Late-bound UI hooks registered by higher modules so module imports stay strictly acyclic. */
export const UI = {};

export const S = {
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
export function ownSnapshot(r) {
  if (r && r.snapshot_id !== undefined && r.snapshot_id !== null) S.own.add(r.snapshot_id);
}

// @spec CAP-13#6.5
export function uiDiag(code, severity, subject, message, data) {
  const d = { code, severity, cap: 'CAP-13', subject, message, origin: 'ui' };
  if (data !== undefined) d.data = data;
  const key = `${code}|${subject}|${message}`;
  if (!S.uiDiags.some((x) => `${x.code}|${x.subject}|${x.message}` === key)) S.uiDiags.push(d);
  (severity === 'error' ? console.error : console.info)(`[${code}] ${subject}: ${message}`);
}

// @spec CAP-13#5
export function tabLabel(t) {
  const i = t.info ?? {};
  const who = [i.class, i.ascendancy].filter(Boolean).join('/');
  return `${t.label}${who ? ` · ${who}` : ''}${i.level !== undefined ? ` ${i.level}` : ''}`;
}

// @spec CAP-13#6.5
export function tabDiags(t) {
  return Object.entries(t.diagsBy).flatMap(([method, list]) => list.map((d) => ({ ...d, origin: `${t.label} · ${method}` })));
}

// @spec CAP-13#6.5
export function allDiags() {
  const tabs = S.diagF.scope === 'active' && S.tabs[S.active] ? [S.tabs[S.active]] : S.tabs;
  return [...S.uiDiags, ...tabs.flatMap(tabDiags)];
}

// @spec CAP-13#6.5
export function record(tab, method, result) {
  tab.diagsBy[method] = Array.isArray(result?.diagnostics) ? result.diagnostics : [];
}

// ---------------------------------------------------------------------------
// SDK interactions
// ---------------------------------------------------------------------------

// @spec CAP-13#6.5, CAP-11#5.5
export async function guarded(label, fn) {
  S.busy = label; UI.render();
  try { return await fn(); } catch (e) {
    if (e?.stale) return undefined; // SDK already logged sdk.stale_response
    if (e?.code === 'transport') onLost(e.message);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', label, e?.message ?? String(e), e?.data);
    return undefined;
  } finally { S.busy = ''; UI.render(); }
}

// @spec CAP-13#5
export async function refreshTab(tab) {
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
export function openTab(buildId, label, loadResult) {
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
export async function loadBuild(text, format, name) {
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
export async function refreshServerBuilds() {
  if (!S.client?.supports('builds')) return;
  try { S.serverBuilds = (await S.client.builds()).builds ?? []; } catch (e) { if (!e?.stale) S.serverBuilds = []; }
}

// @spec CAP-13#5
export async function closeTab(i) {
  const tab = S.tabs[i];
  if (!tab) return;
  if (S.conn === 'ready') await guarded(`drop ${tab.label}`, () => S.client.drop(tab.build_id));
  S.tabs.splice(i, 1);
  S.active = Math.min(S.active, S.tabs.length - 1);
  await refreshServerBuilds();
  UI.render();
}

// @spec CAP-13#5
export async function runSelftest() {
  await guarded('selftest', async () => { S.selftest = await S.client.selftest(); });
}

// @spec CAP-13#7
export function onLost(detail) {
  if (S.conn === 'lost') return;
  S.conn = 'lost';
  S.connDetail = detail;
  uiDiag('ui.connection_lost', 'error', 'connection', `server connection lost: ${detail}. Results below are kept read-only and marked stale.`);
  uiDiag('ui.stale_view', 'info', 'connection', 'results kept from a lost connection');
  UI.render();
}

// @spec CAP-13#7, CAP-13#6.7, CAP-11#5.2
export async function connect() {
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
export async function loadFixtures() {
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
export async function loadFixture(entry) {
  const id = entry.id ?? entry.path ?? entry.file;
  await guarded(`fixture ${id}`, async () => {
    const text = await S.client.fixtureText(String(id));
    if (text === null) throw new Error(`fixture ${id} not found`);
    S.busy = '';
    await loadBuild(text, entry.format ?? 'auto', entry.label ?? id);
  });
}

// @spec CAP-13#5, CAP-13#7, CAP-12#12
export function setParityReport(report, source) {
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
export function packMismatch(report) {
  const rh = report?.header?.pack_hash;
  if (!S.caps || !rh || rh === S.caps.pack_hash) return null;
  return `report pack ${rh} ≠ loaded pack ${S.caps.pack_hash}; Explain links disabled`;
}

// @spec CAP-13#5
export function readFile(file) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(r.error);
    r.readAsText(file);
  });
}

// @spec CAP-13#6.5
export function trustBadge(tab) {
  const errs = tabDiags(tab).filter((d) => d.severity === 'error');
  return errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok');
}

// @spec CAP-13#6.5
export function diagTable(list, withOrigin = true) {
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
export function wsBadge(ws) {
  return ws === 1 ? badge('Weapon Set I', 'ws1') : ws === 2 ? badge('Weapon Set II', 'ws2') : null;
}

/** The tab's committed Snapshot: the SDK's latest observation for the build, else the last info. */
// @spec CAP-13#4, CAP-11#5.5
export function committedSnapshot(tab) {
  return S.client?.latestSnapshot(tab.build_id) ?? tab.info?.snapshot_id;
}

/** The Snapshot the tab shows: the open edit session's current revision, else the committed Snapshot (CAP-13 §4). */
// @spec CAP-13#4, CAP-13#6.4, CAP-11#5.5
export function currentSnapshot(tab) {
  return tab.session ? tab.session.snapshot_id : committedSnapshot(tab);
}

/** `{session, revision}` of the tab's open edit session (empty without one): added to every read. */
// @spec CAP-13#6.4, CAP-11#7.3
export function sessionPart(tab) {
  return tab.session ? { session: tab.session.id, revision: tab.session.revision } : {};
}

// @spec CAP-13#6.7
export function unavailableChip(st) {
  return st.state === 'unavailable' ? badge(unavailableLabel(st), 'warn') : null;
}

/** Re-read everything the tab shows for its current revision (session) or committed Snapshot. */
// @spec CAP-13#4, CAP-13#6.3, CAP-13#6.4
export async function afterRevisionChange(tab) {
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
export async function sessionEdit(tab, edits, label) {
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
export async function openSessionFor(tab) {
  await guarded(`session_open ${tab.label}`, async () => {
    tab.session = await openEditSession(S.client, tab.build_id);
    tab.diff = null;
    await afterRevisionChange(tab);
  });
}

/** Undo / redo one revision (buttons and Ctrl+Z / Ctrl+Y). */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export async function sessionStep(tab, dir) {
  if (!tab.session || (dir === 'undo' ? !canUndo(tab.session) : !canRedo(tab.session))) return;
  await guarded(`session_${dir}`, async () => {
    const r = await stepSession(S.client, tab.session, dir);
    record(tab, `session_${dir}`, r);
    await afterRevisionChange(tab);
  });
}

/** Commit the current revision to the server build (CAP-13 §6.4: the only way the committed build changes). */
// @spec CAP-13#6.4, CAP-11#5.3
export async function sessionCommitFor(tab) {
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
export async function closeSession(tab) {
  tab.session = null;
  tab.diff = null;
  await guarded(`close session ${tab.label}`, () => afterRevisionChange(tab));
}

/** Diff two revisions of the open session. */
// @spec CAP-13#5, CAP-11#5.3
export async function sessionDiffFor(tab, from, to) {
  await guarded(`session_diff ${from}→${to}`, async () => {
    tab.diff = { from, to, result: await S.client.sessionDiff(tab.session.id, from, to) };
  });
}

/** Skills panel Full DPS checkbox: session edit or `set_fulldps` along fullDpsRoute. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
export async function toggleFullDps(tab, rows, index, on) {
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
export function clickEditsOn(tab) {
  return S.conn === 'ready' && tab.tree?.clickEdits !== false && editSessionState(S.caps).state === 'ready';
}

/** Canvas click: allocate the path to an unallocated node / deallocate a node with its orphans as a session edit. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export async function treeClickEdit(tab, id) {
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
export function focusSource(tab, target) {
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
export function isFocused(tab, kind, a, b) {
  const f = tab?.focus;
  if (!f || f.panel !== kind) return false;
  if (kind === 'items') return f.slot === String(a);
  if (kind === 'skills') return f.group === a && (b === undefined || f.index === b);
  if (kind === 'config') return f.var === a;
  return false;
}

// @spec CAP-13#5, CAP-11#5.3
export function bdState(tab) {
  if (!tab.bd) tab.bd = { choice: 'Life', actor: 'player', result: undefined, open: new Set(), tried: '', loading: false };
  return tab.bd;
}

// @spec CAP-13#5, CAP-13#6.2
export function deltaList(cells) {
  return cells.length ? cells.map((c) => h('span', { class: 'chip delta', 'data-stat': c.stat }, `${c.stat} `,
    h('strong', { class: 'num', title: c.delta.title || null }, c.delta.text), ' ', h('span', { class: 'muted', title: c.pct.title || null }, `(${c.pct.text}%)`))) : '';
}

// @spec CAP-13#5
export async function copyText(text, ta) {
  try { await navigator.clipboard.writeText(text); return true; } catch {
    try { ta?.select(); return document.execCommand('copy'); } catch { return false; }
  }
}

// @spec CAP-13#5
export function downloadText(text, name, format) {
  const url = URL.createObjectURL(new Blob([text], { type: format === 'code' || format === 'build' ? 'text/plain' : format === 'json' ? 'application/json' : 'application/xml' }));
  const a = h('a', { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}
