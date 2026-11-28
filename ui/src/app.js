// pob2 Reference & Testing UI — CAP-13 M0 shell. Built only on @pob2/sdk (./sdk.js); zero game math:
// every number shown is an SDK response field, formatted for display only (CAP-13 §6.2).
// Views (CAP-13 §5/§6.7 M0): import & fixtures, info & inspect, diagnostics, parity diff, about & self-test,
// plus unavailable(feature) cards for the Phase 1+ panels.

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

/** Panels and the features that enable them (CAP-13 §6.7). `feature: null` = always on in M0. */
export const PANELS = [
  { id: 'import', title: 'Build import & fixtures', feature: null, needsServer: true },
  { id: 'info', title: 'Info & inspect', feature: null, needsServer: true },
  { id: 'diagnostics', title: 'Diagnostics', feature: null },
  { id: 'parity', title: 'Parity diff', feature: null },
  { id: 'about', title: 'About & self-test', feature: null },
  { id: 'tree', title: 'Passive tree canvas', feature: 'tree_layout', milestone: 'M1', future: true,
    blurb: 'Nodes and edges at layout coordinates, allocation, Weapon Set I/II highlighting, node tooltips.' },
  { id: 'heatmap', title: 'Node Power heatmap', feature: 'heatmap', milestone: 'M3', future: true,
    blurb: 'Per-node raw values coloured from the SDK scale, depth filter, streaming progress.' },
  { id: 'breakdown', title: 'Provenance breakdown', feature: 'breakdown', milestone: 'M2', future: true,
    blurb: 'Expandable breakdown_tree with BASE/INC/MORE buckets and linked sources.' },
  { id: 'history', title: 'Edit history & export', feature: 'edit_session', milestone: 'M2', future: true,
    blurb: 'Revision list, undo/redo, diff and commit through CAP-11 edit sessions.' },
];

/** Panel state from capabilities: `ready` or `unavailable(feature)`. */
// @spec CAP-13#6.7, CAP-13#7
export function panelState(panel, caps) {
  if (!panel.feature) return { state: 'ready' };
  const ok = !!caps && Array.isArray(caps.features) && caps.features.includes(panel.feature);
  return ok ? { state: 'ready' } : { state: 'unavailable', feature: panel.feature };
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
    tab = { build_id: buildId, label: label ?? buildId, info: null, inspect: null, groups: null, diagsBy: {}, errors: {} };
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
      if (st.state === 'unavailable') uiDiag('ui.feature_unavailable', 'info', p.title, `panel "${p.title}" needs feature "${st.feature}", which this server does not advertise`);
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
function viewFuture(p) {
  const st = panelState(p, S.caps);
  if (st.state === 'unavailable') {
    return [h('section', { class: 'card unavailable' }, h('h2', null, p.title), h('p', null, badge(`unavailable(${p.feature})`, 'warn')),
      h('p', null, `This panel lands with ${p.milestone}. It is enabled when the server advertises the "${p.feature}" feature in capabilities.features.`),
      h('p', { class: 'muted' }, p.blurb))];
  }
  return [h('section', { class: 'card' }, h('h2', null, p.title), h('p', null, badge(`feature ${p.feature} advertised`, 'ok')),
    h('p', null, `This M0 bundle does not draw this view yet (${p.milestone}); the server is ready for it.`), h('p', { class: 'muted' }, p.blurb))];
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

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
    h('button', { class: 'tab-label', onclick: () => { S.active = i; if (!['info', 'diagnostics'].includes(S.panel)) S.panel = 'info'; render(); } }, tabLabel(t),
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
      p.title, st.state === 'unavailable' ? h('small', null, `unavailable(${st.feature})`) : null,
      p.id === 'diagnostics' ? h('small', null, `${allDiags().length}`) : null);
  }));

  const main = document.getElementById('main');
  main.classList.toggle('stale', S.conn === 'lost');
  const panel = PANELS.find((p) => p.id === S.panel) ?? PANELS[0];
  let body;
  if (panel.needsServer && S.conn !== 'ready' && S.conn !== 'lost' && !(panel.id === 'info' && S.tabs.length)) {
    body = [section(panel.title, h('p', { class: 'muted' }, S.conn === 'connecting' ? 'Connecting to the pob2 server…' : `Unavailable: ${S.connDetail || S.conn}`))];
  } else {
    body = panel.id === 'import' ? viewImport() : panel.id === 'info' ? viewInfo() : panel.id === 'diagnostics' ? viewDiagnostics()
      : panel.id === 'parity' ? viewParity() : panel.id === 'about' ? viewAbout() : viewFuture(panel);
  }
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
  S.client = new Pob2Client({ url: location.origin, token, transport: params.get('transport') === 'ws' ? 'ws' : 'http' });
  S.client.on('diagnostic', (d) => { if (d) { S.uiDiags.push({ ...d, origin: 'sdk' }); render(); } });
  S.client.on('close', () => onLost('WebSocket closed'));
  render();
  connect();
}

if (typeof document !== 'undefined' && typeof location !== 'undefined') main();
