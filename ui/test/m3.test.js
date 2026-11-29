// node --test: CAP-13 §6.7 M3 on the built bundle — live hover delta (coalescing, skip, Scorecard, Red Flags), Node Power
// heatmap + Power Report (scale ramp, streaming, cancel, controls, path highlight), swap tester / upgrade ranker,
// snapshot_changed banner, feature gating and a zero-game-math scan.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { startMockServer, M3_SAMPLE_ITEMS } from '../../sdk/ts/test/mock-server.js';

const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');

/** Start an m3 mock, connect a client on `transport`, load a build; `fn(client, build, srv)` runs, then cleanup. */
// @spec CAP-13#5, CAP-11#7.2
async function withM3(transport, opts, fn) {
  const srv = await startMockServer({ m3: true, ...opts });
  const client = new Pob2Client({ url: srv.url, token: srv.token, transport });
  try {
    await client.connect();
    const build = (await client.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(client, build, srv);
  } finally { client.close(); await srv.close(); }
}

/** Every binding is the SDK field at `field` verbatim, formatted only by fmtNum. */
// @spec CAP-13#6.2, CAP-13#10.2
function assertBound(obj, b, prec) {
  assert.ok(Object.is(app.getPath(obj, b.field) ?? null, b.raw), `${b.field} bound verbatim`);
  if (prec !== undefined) assert.equal(b.text, app.fmtNum(b.raw, prec));
  assert.equal(b.title, typeof b.raw === 'number' ? app.fullNum(b.raw) : '');
}

/** Scorecard and Red Flag bindings of a view resolve verbatim against `obj`. */
// @spec CAP-13#6.2, CAP-09#5
function assertWhatIf(obj, dims, flags) {
  assert.equal(dims.length, 5, 'five dimensions');
  for (const d of dims) for (const m of d.metrics) for (const k of ['before', 'after', 'delta', 'pct']) assertBound(obj, m[k]);
  assert.equal(dims[1].metrics.filter((m) => m.weakest).length, 1, 'weakest tag verbatim');
  for (const f of flags) { assertBound(obj, f.value, 2); assertBound(obj, f.limit, 2); }
}

/** App source without comment lines. */
// @spec CAP-13#6.2, CAP-13#10.2
function codeOnly() {
  return fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
}

// @spec CAP-13#5, CAP-13#6.3, CAP-13#7
test('live hover: unreachable / granted / class-start nodes skip hover_delta; plan for allocated vs unallocated', async () => {
  assert.deepEqual(app.hoverPlan({ allocated: false, reachable: false }), { call: false, reason: 'unreachable' });
  assert.deepEqual(app.hoverPlan({ allocated: true, source: 'granted' }), { call: false, reason: 'granted' });
  assert.deepEqual(app.hoverPlan({ allocated: true, source: 'class_start' }, { type: 'class_start' }), { call: false, reason: 'class_start' });
  assert.deepEqual(app.hoverPlan(undefined), { call: false, reason: 'not_in_state' });
  assert.deepEqual(app.hoverPlan({ allocated: true, source: 'allocated' }), { call: true, action: 'remove' });
  assert.deepEqual(app.hoverPlan({ allocated: false, reachable: true }), { call: true, action: 'add' });
  await withM3('http', {}, async (client, build, srv) => {
    const before = srv.state.calls.filter((c) => c.method === 'hover_delta').length;
    const out = await app.fetchHoverDelta(client, { build }, 19, app.hoverPlan({ allocated: false, reachable: false }));
    assert.deepEqual(out, { status: 'skipped', reason: 'unreachable' });
    assert.equal(srv.state.calls.filter((c) => c.method === 'hover_delta').length, before, 'no request for a skipped node');
  });
});

// @spec CAP-13#6.2, CAP-13#6.3, CAP-11#5.3, CAP-09#5
test('live hover: coalesce "hover" supersedes the older request; deltas, Scorecard and Red Flags verbatim; path / orphan sets', async () => {
  for (const transport of ['http', 'ws']) {
    await withM3(transport, { delays: { hover_delta: (p) => (p.node === 13 ? 120 : 5) } }, async (client, build, srv) => {
      const ctx = { build, session: null, mode: 0 };
      const plan = { call: true, action: 'add' };
      const [first, second] = await Promise.all([app.fetchHoverDelta(client, ctx, 13, plan), app.fetchHoverDelta(client, ctx, 14, plan)]);
      assert.equal(first.status, 'superseded');
      assert.equal(first.reason, 'coalesced');
      assert.equal(second.status, 'ok');
      assert.equal(srv.state.calls.filter((c) => c.method === 'hover_delta').at(-1).params.coalesce, 'hover');
      const v = second.view;
      assert.deepEqual([...app.hoverHighlightSets(v).preview], [13, 14], 'path preview');
      for (const c of v.deltas) { assertBound(second.result, c.delta); assertBound(second.result, c.pct); }
      assertWhatIf(second.result, v.scorecard, v.flags);
      const rm = await app.fetchHoverDelta(client, ctx, 10, { call: true, action: 'remove' });
      assert.deepEqual([...app.hoverHighlightSets(rm.view).orphans].sort(), [11, 12], 'orphan set');
      assert.ok(rm.view.flags.some((f) => f.code === 'attribute_unmet'), 'Node 10 removal → attribute_unmet');
      assertWhatIf(rm.result, rm.view.scorecard, rm.view.flags);
    });
  }
  assert.deepEqual(app.hoverDeltaParams('b1', { id: 'S1', revision: 2 }, 1), { coalesce: 'hover', build: 'b1', session: 'S1', revision: 2, mode: 1 });
});

// @spec CAP-13#6.2
test('heatmap colour ramp: monotone over [scale.min, scale.max] (p95 clamp), scale.field selects the row field', () => {
  const scale = { min: 10, max: 90, p50: 40, p95: 50, field: 'value' };
  const xs = [-5, 10, 11, 25, 40, 49, 50, 70, 89, 90, 500];
  for (const clamp of [false, true]) {
    const idx = xs.map((x) => app.heatRampIndex(x, scale, clamp));
    for (let i = 1; i < idx.length; i++) assert.ok(idx[i] >= idx[i - 1], `monotone ${clamp}`);
    assert.equal(idx[0], 0);
    assert.equal(idx.at(-1), app.HEAT_STEPS - 1);
  }
  assert.equal(app.heatRampIndex(50, scale, true), app.HEAT_STEPS - 1, 'p95 clamps');
  assert.equal(app.heatRampIndex(null, scale), -1);
  assert.equal(app.heatField({ field: 'perPoint' }), 'perPoint');
  assert.equal(app.heatField({}, true), 'perPoint');
  const rows = [{ id: 1, value: 90, perPoint: 10 }, { id: 2, value: 10, perPoint: 90 }];
  assert.deepEqual([...app.heatColorMap(rows, { ...scale, field: 'perPoint' })], [[1, 0], [2, app.HEAT_STEPS - 1]], 'colour bound to scale.field');
  assert.deepEqual(app.heatLegend(scale, 'Life').map((x) => [x.key, x.text]), [['min', '10'], ['p50', '40'], ['p95', '50'], ['max', '90']]);
});

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.3, CAP-11#5.3
test('heatmap + Power Report: streamed partial rows, final rows verbatim in engine order, depth / per-point / allocated controls, row path highlight', async () => {
  await withM3('ws', { delays: { heatmap: 5 } }, async (client, build, srv) => {
    const ctl = { ...app.defaultHeat(), stat: 'AllDPS', max_depth: 2, per_point: true, allocated: true };
    const spec = app.sweepSpec(ctl, build, null);
    assert.deepEqual(spec, { stat: 'AllDPS', per_point: true, allocated: true, path: true, build, max_depth: 2 });
    assert.equal(app.sweepSpec({ ...ctl, max_depth: null }, build, null).max_depth, undefined);
    assert.equal(app.sweepMethod(client.caps), 'heatmap');
    const updates = [];
    const out = await app.runSweep(client, 'heatmap', spec, { onUpdate: (u) => updates.push(u) });
    assert.equal(out.status, 'done');
    const sent = srv.state.calls.filter((c) => c.method === 'heatmap').at(-1).params;
    assert.equal(sent.max_depth, 2);
    assert.equal(sent.per_point, true);
    assert.equal(sent.stream, true, 'streamed on ws');
    assert.ok(updates.length >= 1);
    assert.equal(updates.at(-1).rows.length, out.result.rows.length);
    assert.equal(updates.at(-1).progress.text, `${out.result.rows.length} / ${out.result.rows.length}`);
    assert.equal(out.result.scale.field, 'perPoint');
    const rows = app.powerReportRows(out.result);
    assert.deepEqual(rows.map((r) => r.id), out.result.rows.map((r) => r.id), 'engine order, no client re-ranking');
    rows.forEach((r) => {
      for (const k of ['value', 'perPoint', 'pathValue', 'rank']) assertBound(out.result, r[k]);
      for (const st of r.steps) { assertBound(out.result, st.value); assertBound(out.result, st.cumulative); }
    });
    const withPath = rows.find((r) => r.path.length > 1) ?? rows[0];
    assert.deepEqual(app.powerPathIds(withPath), withPath.path.length ? withPath.path : [withPath.id], 'row click highlights its full path');
    assert.deepEqual(app.powerPathIds({ id: 5, path: [] }), [5]);
  });
});

// @spec CAP-13#6.3, CAP-13#7
test('heatmap cancel: AbortController keeps the streamed partial rows; mergePartialRows keeps arrival order', async () => {
  await withM3('ws', { delays: { heatmap: 40 } }, async (client, build) => {
    const ac = new AbortController();
    const p = app.runSweep(client, 'heatmap', app.sweepSpec({ stat: 'Life', allocated: true }, build, null), {
      signal: ac.signal, onUpdate: (u) => { if (u.rows.length >= 1) ac.abort(); },
    });
    const out = await p;
    assert.equal(out.status, 'cancelled');
    assert.ok(out.rows.length >= 1, 'partial rows kept');
  });
  const m = app.mergePartialRows(app.mergePartialRows([], { partial_rows: [{ id: 3 }] }), { partial_rows: [{ id: 1 }, { id: 3, v: 2 }] });
  assert.deepEqual(m, [{ id: 1 }, { id: 3, v: 2 }]);
  assert.equal(app.progressView({ done: 2, total: 7 }).text, '2 / 7');
});

// @spec CAP-13#5, CAP-13#6.2, CAP-09#9
test('swap tester + upgrade ranker: item preview and batch ranking carry all three Red Flags verbatim', async () => {
  assert.deepEqual(app.parseCandidates('item', `${M3_SAMPLE_ITEMS[0]}\n\n${M3_SAMPLE_ITEMS[1]}\n`), M3_SAMPLE_ITEMS.slice(0, 2));
  assert.deepEqual(app.swapEdits('rune', 'Greater Storm Rune', { slot: 'Helmet', index: 1 }), [{ kind: 'replace_rune', slot: 'Helmet', index: 1, rune: 'Greater Storm Rune' }]);
  assert.deepEqual(app.swapEdits('rune', 'Greater Storm Rune', { slot: 'Helmet' }), [{ kind: 'replace_rune', slot: 'Helmet', index: 1, rune: 'Greater Storm Rune' }], 'default rune socket index is 1-based');
  assert.equal(app.upgradeSpec('rune', { slot: 'Helmet' }, 'b1', null).index, 1, 'upgradeSpec rune default index is 1-based');
  assert.deepEqual(app.upgradeCandidates('support', []), undefined, 'server-enumerated');
  await withM3('ws', {}, async (client, build) => {
    const ctx = { build, session: null };
    const ash = await app.previewSwap(client, ctx, app.swapEdits('item', M3_SAMPLE_ITEMS[1], { slot: 'Helmet' }));
    assert.equal(ash.status, 'ok');
    assert.ok(ash.view.flags.some((f) => f.code === 'resist_uncapped'), 'Ash Crown → resist_uncapped');
    assertWhatIf(ash.result, ash.view.scorecard, ash.view.flags);

    const updates = [];
    const items = await app.runUpgrade(client, app.upgradeCandidates('item', M3_SAMPLE_ITEMS), app.upgradeSpec('item', { slot: 'Helmet', stat: 'CombinedDPS' }, build, null), { onUpdate: (u) => updates.push(u) });
    assert.equal(items.status, 'done');
    assert.equal(updates.at(-1).progress.text, '3 / 3');
    const ir = app.upgradeRowsView(items.result.rows, items.result.stat);
    assert.deepEqual(ir.map((r) => r.id), items.result.rows.map((r) => r.id), 'engine order');
    ir.forEach((r, i) => { assertBound(items.result, r.value); assertWhatIf(items.result, r.scorecard, r.flags); assert.deepEqual(r.edits, items.result.rows[i].edits); });
    const codes = new Set(ir.flatMap((r) => r.flags.map((f) => f.code)));
    assert.ok(codes.has('resist_uncapped') && codes.has('attribute_unmet'));

    const sup = await app.runUpgrade(client, undefined, app.upgradeSpec('support', { stat: 'CombinedDPS' }, build, null));
    const sr = app.upgradeRowsView(sup.result.rows, sup.result.stat);
    assert.ok(sr.find((r) => r.label === 'Grim Feast').flags.some((f) => f.code === 'spirit_over_reserved'), 'Grim Feast → spirit_over_reserved');
    const rune = await app.runUpgrade(client, ['Greater Storm Rune'], app.upgradeSpec('rune', { slot: 'Helmet', index: 1 }, build, null));
    assert.ok(app.upgradeRowsView(rune.result.rows).at(0).flags.some((f) => f.code === 'resist_uncapped'), 'Storm rune → resist_uncapped');
    assert.equal(rune.result.rows[0].edits[0].index, 1, '1-based index echoed in row.edits');
    await assert.rejects(
      app.runUpgrade(client, ['Greater Storm Rune'], app.upgradeSpec('rune', { slot: 'Helmet', index: 0 }, build, null)),
      (e) => e.code === 'bad_args' && /1-based/.test(e.message),
      'replace_rune index 0 is rejected with bad_args',
    );
    for (const c of app.RED_FLAG_CODES) assert.ok([...codes, 'spirit_over_reserved'].includes(c));

    const sess = await app.openEditSession(client, build);
    await app.applySessionEdits(client, sess, ir[0].edits);
    assert.equal(sess.revision, 1, 'Apply to Session = one session edit');
  });
});

// @spec CAP-13#6.4, CAP-11#5.3
test('snapshot_changed banner: another client commits during an open session; own commits are ignored', async () => {
  const srv = await startMockServer({ m3: true });
  const a = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
  const other = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
  try {
    await a.connect(); await other.connect();
    const build = (await a.load({ xml: '<PathOfBuilding2/>' })).build_id;
    assert.equal(app.shouldSubscribe(a), true);
    const seen = [];
    const sub = await app.subscribeChanges(a, (n) => seen.push(n));
    assert.ok(sub);
    const tab = { build_id: build, label: 'A', session: await app.openEditSession(a, build) };
    const own = new Set();
    const os = await app.openEditSession(other, build);
    await app.applySessionEdits(other, os, [{ kind: 'set_main', group: 1 }]);
    await app.commitEditSession(other, os);
    for (let i = 0; i < 50 && !seen.length; i++) await new Promise((r) => setTimeout(r, 10));
    assert.equal(seen.length, 1);
    assert.equal(app.foreignChange(seen[0], tab, own), true);
    tab.elsewhere = { snapshot_id: seen[0].snapshot_id, cause: seen[0].cause };
    const b = app.elsewhereBanner(tab);
    assert.equal(b.action, 'Open new session on latest snapshot');
    assert.deepEqual(b.session, { id: tab.session.id, revision: 0 }, 'session untouched, nothing merged');
    own.add('s-own');
    assert.equal(app.foreignChange({ build_id: build, snapshot_id: 's-own' }, tab, own), false, 'own Snapshot ignored');
    assert.equal(app.foreignChange({ build_id: 'other', snapshot_id: 'x' }, tab, own), false);
    // Uncommitted session notifications (session != null) never trigger "Build changed elsewhere" (B5).
    for (const cause of ['session_apply', 'session_undo', 'session_redo']) {
      assert.equal(app.foreignChange({ build_id: build, snapshot_id: 's1#x1.1', session: 'x1', revision: 1, cause }, tab, own), false, `${cause} with session ignored`);
    }
    // Committed build notifications from another client (session null or omitted) still trigger "Build changed elsewhere".
    assert.equal(app.foreignChange({ build_id: build, snapshot_id: 's-other-commit', session: null, cause: 'session_commit' }, tab, own), true, 'foreign session_commit with session:null triggers banner');
    assert.equal(app.foreignChange({ build_id: build, snapshot_id: 's-other-alloc', cause: 'allocate' }, tab, own), true, 'foreign allocate without session triggers banner');
    assert.equal(app.elsewhereBanner({ elsewhere: { snapshot_id: 's9' } }).action, 'Reload latest snapshot');
    assert.equal(app.shouldSubscribe(new Pob2Client({ url: srv.url, token: srv.token })), false, 'http: no subscribe');
  } finally { a.close(); other.close(); await srv.close(); }
});

// @spec CAP-13#6.7, CAP-13#7, CAP-11#5.3
test('feature gating: heatmap / swap panels, hover_delta and subscribe are unavailable(feature) before M3', async () => {
  const probe = async (opts) => {
    const srv = await startMockServer(opts);
    try {
      const caps = await new Pob2Client({ url: srv.url, token: srv.token }).connect();
      return [...['heatmap', 'upgrade'].map((id) => app.unavailableLabel(app.panelState(app.PANELS.find((p) => p.id === id), caps))),
        app.unavailableLabel(app.hoverDeltaState(caps)), app.unavailableLabel(app.subscribeState(caps)), app.sweepMethod(caps)];
    } finally { await srv.close(); }
  };
  const pre = ['unavailable(heatmap)', 'unavailable(upgrade)', 'unavailable(hover_delta)', 'unavailable(subscribe)', null];
  for (const opts of [{}, { m1: true }, { m2: true }, { m2full: true }]) assert.deepEqual(await probe(opts), pre, JSON.stringify(opts));
  assert.deepEqual(await probe({ m3: true }), ['ready', 'ready', 'ready', 'ready', 'heatmap']);
  const p = app.PANELS.find((x) => x.id === 'heatmap');
  assert.deepEqual(app.panelState(p, { features: ['nodepower'], methods: ['nodepower'] }), { state: 'ready' }, 'nodepower alone feeds the report');
  assert.ok(!p.future && p.milestone === 'M3');
});

// @spec CAP-13#6.2, CAP-13#10.2
test('zero game math: no arithmetic on M3 values (value, perPoint, pathValue, delta, pct, before, after, cumulative) in app.js', () => {
  const src = codeOnly();
  const keys = ['value', 'perPoint', 'pathValue', 'delta', 'pct', 'before', 'after', 'cumulative', 'raw', 'offence', 'defence', 'done', 'total'].join('|');
  const bad = [
    new RegExp(`\\.(${keys})\\b\\s*(?:[-+*/%]|\\*\\*)(?!=)`, 'g'),
    new RegExp(`(?:[-*/%]|[^+]\\+)\\s*[\\w$.?]*\\.(${keys})\\b`, 'g'),
    /\.reduce\(\s*\([^)]*\)\s*=>[^)]*\+/g,
    /Math\.(round|floor|ceil|trunc|max|min|abs)\([^)]*\b(raw|delta|pct|value|perPoint|pathValue|done|total)\b/g,
  ];
  const hits = bad.flatMap((re) => [...src.matchAll(re)].map((m) => m[0]));
  assert.deepEqual(hits, [], `arithmetic on engine values: ${hits.join(' | ')}`);
  const m3 = fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('// M3 · ').slice(1).map((x) => x.split('// ----')[1] ?? x).join('\n');
  assert.ok(m3.includes('function heatRampIndex') && m3.includes('function viewHeatmap'), 'M3 sections found');
  assert.doesNotMatch(m3, /\.sort\(/, 'M3 code never re-ranks rows');
  assert.match(src, /h\('progress', \{ class: 'sweep-progress', max: String\(p\.total \?\? 0\), value: p\.done \?\? 0 \}\)/, 'progress bar is a native element');
  for (const v of ['viewHeatmap', 'viewUpgrade']) assert.match(src, new RegExp(`panel\\.id === '\\w+' \\? ${v}\\(\\)`));
  assert.match(src, /coalesce: 'hover'/);
});
