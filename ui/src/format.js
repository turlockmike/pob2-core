// pob2 UI · formatting, diagnostics, parity diff, and panel capability gating (pure; zero DOM access).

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
