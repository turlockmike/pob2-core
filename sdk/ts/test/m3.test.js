// node --test: CAP-13 M3 SDK surface against the m3 mock — whatif, hover_delta (coalescing, stale drop), nodepower,
// heatmap (streamed progress, AbortSignal cancel), upgrade, search and subscribe over HTTP and WebSocket, plus
// `unsupported` gating on Phase 0 / M1 / M2 / M2-complete servers.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Pob2Client } from '../src/index.js';
import { startMockServer, M3_METHODS, M3_FEATURES, M3_SAMPLE_ITEMS, M3_SCORECARD, M3_ANOINTS, M3_SUPPORTS } from './mock-server.js';

/** Resolve after `ms` milliseconds. */
// @spec CAP-11#5.5
const tick = (ms) => new Promise((r) => setTimeout(r, ms));

/** Start an m3 mock (plus `opts`), connect a client on `transport`, load a build; `fn(c, build, srv)` runs, then cleanup. */
// @spec CAP-11#7.1, CAP-11#7.2
async function withM3(transport, opts, fn) {
  const srv = await startMockServer({ m3: true, ...opts });
  const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
  try {
    await c.connect();
    const build = (await c.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(c, build, srv);
  } finally { c.close(); await srv.close(); }
}

/** Params of the last call to `method` the mock received. */
// @spec CAP-11#7.2
function lastParams(srv, method) { return srv.state.calls.filter((x) => x.method === method).at(-1)?.params; }

/** A Scorecard has the five dimensions in order, each with metrics and an engine verdict. */
// @spec CAP-09#5, CAP-13#6.7
function assertScorecard(sc) {
  assert.deepEqual(sc.dimensions.map((d) => d.dimension), M3_SCORECARD.map((d) => d[0]));
  for (const d of sc.dimensions) {
    assert.equal(typeof d.label, 'string');
    assert.ok(d.metrics.length >= 2, `${d.dimension} has metrics`);
    for (const m of d.metrics) for (const k of ['stat', 'before', 'after', 'delta', 'pct']) assert.ok(k in m, `${d.dimension}.${m.stat}.${k}`);
    assert.ok(['better', 'worse', 'same', 'mixed'].includes(d.verdict));
  }
  assert.equal(sc.dimensions[1].metrics.filter((m) => m.weakest).length, 1, 'exactly one weakest max hit');
}

for (const transport of ['http', 'ws']) {
  // @spec CAP-11#8, CAP-11#7.2, CAP-11#9
  test(`search(query, opts) sends {query, in, limit, build}; rejects bad args locally (${transport})`, async () => {
    const srv = await startMockServer({
      extraMethods: ['search'],
      handlers: { search: (p) => ({ query: p.query, in: p.in ?? 'nodes', results: [{ id: 12, name: 'Arcane Focus', match_spans: [{ field: 'name', start: 0, end: 6 }] }] }) },
    });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
      await c.connect();
      const r = await c.search('Arcane', { in: 'nodes', limit: 5, build: 'b1' });
      assert.deepEqual(srv.state.calls.filter((x) => x.method === 'search').at(-1).params, { in: 'nodes', limit: 5, build: 'b1', query: 'Arcane' });
      assert.deepEqual(r.results[0].match_spans, [{ field: 'name', start: 0, end: 6 }]);
      await c.search({ query: 'x', limit: 1 });
      assert.deepEqual(srv.state.calls.filter((x) => x.method === 'search').at(-1).params, { query: 'x', limit: 1 });
      const before = srv.state.calls.length;
      await assert.rejects(c.search(''), { code: 'bad_args' });
      await assert.rejects(c.search('x', { limit: 0 }), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before, 'nothing sent for local bad_args');
      c.close();
    } finally { await srv.close(); }
  });

  // @spec CAP-11#8, CAP-11#7.2
  test(`search against the m3 mock: node hits with match_spans, gem / rune domains (${transport})`, async () => {
    await withM3(transport, {}, async (c, b) => {
      const r = await c.search('spell', { build: b, in: 'nodes', limit: 10 });
      assert.deepEqual(r.results.map((x) => x.id), [11, 12]);
      assert.deepEqual(r.results[0].match_spans[0], { field: 'name', start: 0, end: 5 });
      assert.equal(r.results[0].alloc, true);
      assert.deepEqual((await c.search('storm', { in: 'runes' })).results.map((x) => x.name), ['Greater Storm Rune']);
      assert.ok((await c.search('focus', { in: 'gems' })).results.some((x) => x.name === 'Elemental Focus'));
    });
  });

  // @spec CAP-11#7.2, CAP-09#4, CAP-09#5
  test(`whatif: DeltaResult + 5-Dimension Scorecard + Red Flags; params object and local bad_args (${transport})`, async () => {
    await withM3(transport, {}, async (c, b, srv) => {
      const r = await c.whatif([{ kind: 'add_nodes', ids: [13], mode: 0 }], { build: b, stats: ['EnergyShield', 'TotalEHP'] });
      assert.deepEqual(lastParams(srv, 'whatif'), { build: b, stats: ['EnergyShield', 'TotalEHP'], edits: [{ kind: 'add_nodes', ids: [13], mode: 0 }] });
      assert.deepEqual(r.stats, ['EnergyShield', 'TotalEHP']);
      assert.deepEqual([r.before.EnergyShield, r.after.EnergyShield, r.delta.EnergyShield], [4021, 4063, 42]);
      assert.equal(r.pct.EnergyShield, (42 / 4021) * 100);
      assertScorecard(r.scorecard);
      assert.deepEqual(r.red_flags, []);
      assert.equal(r.build_id, b);
      const rm = await c.whatif({ build: b, remove: [10, 11, 12] });
      assert.deepEqual(rm.red_flags.map((f) => [f.code, f.subject, f.value, f.limit]), [['attribute_unmet', 'Int', 392, 400]]);
      const rune = await c.whatif([{ kind: 'replace_rune', slot: 'Helmet', index: 1, rune: 'Greater Storm Rune' }], { build: b });
      assert.deepEqual(rune.red_flags.map((f) => [f.code, f.subject, f.value]), [['resist_uncapped', 'FireResist', 60]]);
      await assert.rejects(
        c.whatif([{ kind: 'replace_rune', slot: 'Helmet', index: 0, rune: 'Greater Storm Rune' }], { build: b }),
        (e) => e.code === 'bad_args' && /1-based/.test(e.message),
        'replace_rune index 0 is rejected as bad_args (1-based)',
      );
      const n = srv.state.calls.length;
      await assert.rejects(c.whatif([]), { code: 'bad_args' });
      await assert.rejects(c.whatif([{ ids: [1] }]), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, n, 'nothing sent for local bad_args');
      await assert.rejects(c.whatif([{ kind: 'add_nodes', ids: [424242] }], { build: b }), (e) => e.code === 'bad_args' && e.data.diagnostic === 'tree.unknown_node');
    });
  });

  // @spec CAP-11#5.3, CAP-13#6.3, CAP-09#5
  test(`hoverDelta: path for an unallocated node, orphans for an allocated one, swap preview, unreachable (${transport})`, async () => {
    await withM3(transport, {}, async (c, b, srv) => {
      const add = await c.hoverDelta(14, { build: b, coalesce: 'hover' });
      assert.deepEqual(lastParams(srv, 'hover_delta'), { build: b, coalesce: 'hover', node: 14 });
      assert.deepEqual([add.action, add.path, add.path_cost, add.orphans], ['add', [13, 14], 2, []]);
      assert.deepEqual([add.delta.CombinedDPS, add.delta.FullDPS], [120.5, 240.75]);
      assertScorecard(add.scorecard);
      assert.deepEqual(add.scorecard.dimensions[0].verdict, 'better');
      assert.equal(add.scorecard.dimensions[1].verdict, 'mixed', 'EHP down, max hits up');
      const rm = await c.hoverDelta(10, { build: b });
      assert.deepEqual([rm.action, rm.path, rm.orphans], ['remove', [], [11, 12]]);
      assert.deepEqual(rm.red_flags.map((f) => f.code), ['attribute_unmet']);
      const swap = await c.hoverDelta([{ kind: 'replace_item', slot: 'Helmet', item: M3_SAMPLE_ITEMS[1] }], { build: b });
      assert.equal(swap.action, 'edits');
      assert.deepEqual(swap.red_flags.map((f) => [f.code, f.subject, f.value]), [['resist_uncapped', 'FireResist', 50]]);
      assert.equal(swap.delta.CombinedDPS, 400);
      await assert.rejects(c.hoverDelta(19, { build: b, mode: 2 }), (e) => e.code === 'bad_args' && e.data.diagnostic === 'tree.unreachable');
      await assert.rejects(c.hoverDelta(1, { build: b }), (e) => e.code === 'bad_args' && e.data.diagnostic === 'tree.not_removable');
      const n = srv.state.calls.length;
      await assert.rejects(c.hoverDelta(null), { code: 'bad_args' });
      await assert.rejects(c.hoverDelta([]), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, n);
    });
  });

  // @spec CAP-11#5.3, CAP-11#5.5, CAP-13#6.3
  test(`hoverDelta coalesce "hover": a newer hover cancels the older in-flight one (${transport})`, async () => {
    await withM3(transport, { delays: { hover_delta: (p) => (p.node === 13 ? 120 : 5) } }, async (c, b, srv) => {
      const first = c.hoverDelta(13, { build: b, coalesce: 'hover' });
      await tick(10);
      const second = c.hoverDelta(14, { build: b, coalesce: 'hover' });
      await assert.rejects(first, (e) => e.code === 'cancelled' && e.data.reason === 'coalesced');
      assert.equal((await second).node, 14);
      const other = c.hoverDelta(13, { build: b, coalesce: 'other-key' });
      const unrelated = c.hoverDelta(14, { build: b, coalesce: 'hover' });
      assert.equal((await other).node, 13, 'a different coalesce key is not cancelled');
      assert.equal((await unrelated).node, 14);
      if (transport === 'ws') {
        const firstId = srv.state.calls.find((x) => x.method === 'hover_delta' && x.params.node === 13 && x.params.coalesce === 'hover');
        assert.ok(firstId, 'first hover reached the server');
        assert.equal(srv.state.cancels.length, 1, 'cancel {id} sent once on the WebSocket');
        assert.equal(srv.state.calls.filter((x) => x.method === 'cancel').length, 1);
      } else {
        assert.equal(srv.state.calls.filter((x) => x.method === 'cancel').length, 0, 'HTTP aborts the fetch instead');
      }
    });
  });

  // @spec CAP-11#5.5, CAP-13#6.3, README#5.3
  test(`hoverDelta: an answer for a superseded session revision is dropped as stale (${transport})`, async () => {
    await withM3(transport, { delays: { hover_delta: (p) => (p.node === 14 ? 80 : 0) } }, async (c, b) => {
      const diags = [];
      c.on('diagnostic', (d) => diags.push(d));
      const s = await c.sessionOpen(b);
      const slow = c.hoverDelta(14, { build: b, session: s.session });
      await tick(10);
      const r1 = await c.sessionApply(s.session, 0, [{ kind: 'add_nodes', ids: [19], mode: 0 }]);
      assert.equal(r1.revision, 1);
      await assert.rejects(slow, (e) => e.code === 'stale' && e.diagnostic.code === 'sdk.stale_response' && e.data.revision === 0);
      assert.ok(diags.some((d) => d?.code === 'sdk.stale_response'));
      const pinned = c.hoverDelta(13, { build: b, session: s.session, revision: 0 });
      await assert.rejects(pinned, { code: 'stale' }, 'an explicit older revision is dropped too');
      const fresh = await c.hoverDelta(14, { build: b, session: s.session });
      assert.deepEqual([fresh.revision, fresh.path], [1, [13, 14]]);
    });
  });

  // @spec CAP-11#7.2, CAP-11#5.3, CAP-09#5, CAP-09#7.1
  test(`nodepower: ranked rows, per_point, max_depth, allocated, limit, Power Report path_steps (${transport})`, async () => {
    await withM3(transport, {}, async (c, b, srv) => {
      const r = await c.nodepower({ build: b, stat: 'FullDPS', path: true });
      assert.deepEqual(lastParams(srv, 'nodepower'), { build: b, stat: 'FullDPS', path: true }, 'no stream flag without onProgress');
      assert.deepEqual(r.rows.map((x) => [x.id, x.value, x.perPoint, x.pathValue, x.dist, x.rank]), [[14, 240.75, 120.375, 240.75, 2, 1], [19, 30.5, 30.5, 30.5, 1, 2], [13, 0, 0, 0, 1, 3]]);
      assert.deepEqual(r.rows[0].path_steps, [
        { id: 13, name: 'Energy Shield', value: 0, cumulative: 0, dist: 1 },
        { id: 14, name: 'Eldritch Battery', value: 240.75, cumulative: 240.75, dist: 2 },
      ]);
      assert.deepEqual([r.stat, r.candidates, r.evals], ['FullDPS', 3, 3]);
      assert.deepEqual((await c.nodepower({ build: b, stat: 'FullDPS', max_depth: 1 })).rows.map((x) => x.id), [19, 13]);
      const pp = await c.nodepower({ build: b, stat: 'CombinedDPS', per_point: true });
      assert.deepEqual(pp.rows.map((x) => x.id), [14, 19, 13]);
      const al = await c.nodepower({ build: b, stat: 'FullDPS', allocated: true, limit: 4 });
      assert.equal(al.rows.length, 4);
      assert.equal(al.candidates, 12, 'allocated user nodes are candidates (removal)');
      const od = await c.nodepower({ build: b });
      assert.equal(od.stat, 'offence/defence');
      assert.ok(od.rows.every((x) => 'offence' in x && 'defence' in x));
      await assert.rejects(c.nodepower({ build: b, stat: 'Bogus' }), (e) => e.code === 'bad_args' && e.data.diagnostic === 'sweep.unknown_stat');
      const n = srv.state.calls.length;
      await assert.rejects(c.nodepower({ max_depth: -1 }), { code: 'bad_args' });
      await assert.rejects(c.nodepower({ limit: 0 }), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, n);
    });
  });

  // @spec CAP-11#5.3, CAP-09#9, CAP-09#5
  test(`upgrade: item / anoint / support / rune ranking with Scorecard + Red Flags (${transport})`, async () => {
    await withM3(transport, {}, async (c, b, srv) => {
      const it = await c.upgrade(M3_SAMPLE_ITEMS, { kind: 'item', stat: 'CombinedDPS', slot: 'Helmet', build: b });
      assert.deepEqual(lastParams(srv, 'upgrade'), { kind: 'item', stat: 'CombinedDPS', slot: 'Helmet', build: b, candidates: M3_SAMPLE_ITEMS });
      assert.deepEqual(it.rows.map((r) => [r.rank, r.label, r.value, r.red_flags.map((f) => f.code)]),
        [[1, 'Ash Crown', 400, ['resist_uncapped']], [2, 'Gale Crown', 200, []], [3, 'Iron Visage', 0, ['attribute_unmet']]]);
      assert.deepEqual(it.rows[2].requirements_failed, ['Str']);
      for (const r of it.rows) { assertScorecard(r.scorecard); assert.equal(r.edits[0].kind, 'replace_item'); }
      const an = await c.upgrade(null, { kind: 'anoint', stat: 'CombinedDPS', build: b });
      assert.equal(an.candidates, M3_ANOINTS.length);
      assert.equal(an.rows[0].label, 'Mystic Talents');
      assert.deepEqual(an.rows[0].edits, [{ kind: 'grant_passive', notable: 'Mystic Talents' }]);
      const sp = await c.upgrade(undefined, { kind: 'support', stat: 'CombinedDPS', build: b });
      assert.equal(sp.skipped, M3_SUPPORTS.filter((s) => s.minion).length, 'ineligible supports are skipped, never ranked as zero');
      assert.deepEqual(sp.rows.map((r) => r.label), ['Elemental Focus', 'Magnified Effect', 'Grim Feast']);
      assert.deepEqual(sp.rows[2].red_flags.map((f) => [f.code, f.value]), [['spirit_over_reserved', -5]]);
      const ru = await c.upgrade(['Greater Storm Rune', 'Greater Desert Rune'], { kind: 'rune', stat: 'FireResist', build: b });
      assert.deepEqual(ru.rows.map((r) => [r.label, r.value, r.red_flags.map((f) => f.code)]), [['Greater Desert Rune', 1, []], ['Greater Storm Rune', -15, ['resist_uncapped']]]);
      assert.deepEqual(ru.rows[0].edits, [{ kind: 'replace_rune', slot: 'Helmet', index: 1, rune: 'Greater Desert Rune' }]);
      const ru1 = await c.upgrade(['Greater Storm Rune'], { kind: 'rune', slot: 'Helmet', index: 1, stat: 'FireResist', build: b });
      assert.deepEqual(ru1.rows[0].edits, [{ kind: 'replace_rune', slot: 'Helmet', index: 1, rune: 'Greater Storm Rune' }]);
      assert.equal(ru1.rows[0].value, -15);
      await assert.rejects(
        c.upgrade(['Greater Storm Rune'], { kind: 'rune', slot: 'Helmet', index: 0, stat: 'FireResist', build: b }),
        (e) => e.code === 'bad_args' && /1-based/.test(e.message),
        'upgrade rune index 0 is rejected as bad_args (1-based)',
      );
      const ov = await c.upgrade({ kind: 'config', stat: 'CombinedDPS', build: b, candidates: [{ label: 'focus', edits: [{ kind: 'add_support', group: 8, gem: 'Elemental Focus' }] }] });
      assert.deepEqual([ov.rows[0].label, ov.rows[0].value], ['focus', 380.5]);
      const n = srv.state.calls.length;
      await assert.rejects(c.upgrade(null, { kind: 'item' }), { code: 'bad_args' });
      await assert.rejects(c.upgrade(['x'], { kind: 'bogus' }), { code: 'bad_args' });
      await assert.rejects(c.upgrade([42], { kind: 'item' }), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, n);
    });
  });
}

// @spec CAP-11#5.3, CAP-13#6.3, CAP-09#5
test('heatmap streams progress with partial rows on the WebSocket; the final result equals a non-streamed HTTP run', async () => {
  const srv = await startMockServer({ m3: true });
  const ws = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
  const http = new Pob2Client({ url: srv.url, token: srv.token });
  try {
    await ws.connect();
    await http.connect();
    const b = (await http.load({ xml: '<PathOfBuilding2/>' })).build_id;
    const spec = { build: b, stat: 'FullDPS', allocated: true, path: true };
    const progress = [];
    const events = [];
    ws.on('progress', (p) => events.push(p.done));
    const streamed = await ws.heatmap(spec, { onProgress: (p) => progress.push(p) });
    assert.equal(lastParams(srv, 'heatmap').stream, true, 'SDK sets stream:true when onProgress is given on ws');
    assert.equal(progress.length, 12);
    assert.deepEqual(progress.map((p) => p.done), [...Array(12).keys()].map((i) => i + 1));
    assert.ok(progress.every((p) => p.total === 12 && p.partial_rows.length === 1));
    assert.deepEqual(events, progress.map((p) => p.done), 'progress also emitted as an event');
    assert.deepEqual(new Set(progress.map((p) => p.partial_rows[0].id)), new Set(streamed.rows.map((r) => r.id)), 'partial rows cover the final rows');
    const plain = await http.heatmap(spec, { onProgress: () => assert.fail('no progress over HTTP') });
    assert.equal(lastParams(srv, 'heatmap').stream, undefined, 'no stream flag over HTTP');
    assert.deepEqual(streamed, plain, 'streamed and non-streamed results are identical');
    assert.deepEqual(streamed.scale, { min: -403.875, max: 240.75, p50: 0, p95: 240.75, field: 'value' });
    const pp = await http.heatmap({ build: b, stat: 'FullDPS', per_point: true });
    assert.equal(pp.scale.field, 'perPoint', 'scale.field names the row field that drives colour');
    assert.deepEqual([pp.scale.min, pp.scale.max], [0, 120.375]);
    await assert.rejects(http.heatmap({ max_depth: 1.5 }), { code: 'bad_args' });
  } finally { ws.close(); await srv.close(); }
});

// @spec CAP-11#5.3, CAP-11#7.2, CAP-11#9
test('heatmap AbortSignal cancel: rejects cancelled, sends cancel {id}, the server stops and the client stays usable', async () => {
  await withM3('ws', { delays: { heatmap: 25 } }, async (c, b, srv) => {
    const ctl = new AbortController();
    const seen = [];
    const p = c.heatmap({ build: b, stat: 'FullDPS', allocated: true }, { signal: ctl.signal, onProgress: (x) => { seen.push(x.done); if (x.done === 2) ctl.abort(); } });
    await assert.rejects(p, (e) => e.code === 'cancelled' && e.data.reason === 'aborted');
    const reqId = srv.state.calls.filter((x) => x.method === 'heatmap').length;
    assert.equal(reqId, 1);
    await tick(80);
    assert.equal(srv.state.calls.filter((x) => x.method === 'cancel').length, 1, 'cancel sent on the WebSocket');
    assert.ok(seen.length <= 3, `progress stops after cancel (saw ${seen.length})`);
    const ok = await c.heatmap({ build: b, stat: 'FullDPS', max_depth: 1 });
    assert.deepEqual(ok.rows.map((r) => r.id), [19, 13]);
    const pre = new AbortController();
    pre.abort();
    await assert.rejects(c.heatmap({ build: b }, { signal: pre.signal }), (e) => e.code === 'cancelled');
  });
});

// @spec CAP-11#5.3, CAP-09#9
test('upgrade streams progress over the WebSocket; explicit cancel(id) is accepted', async () => {
  await withM3('ws', {}, async (c, b) => {
    const done = [];
    const r = await c.upgrade(M3_SAMPLE_ITEMS, { kind: 'item', stat: 'CombinedDPS', build: b }, { onProgress: (p) => done.push([p.done, p.total, p.partial_rows[0].label]) });
    assert.deepEqual(done.map((x) => x.slice(0, 2)), [[1, 3], [2, 3], [3, 3]]);
    assert.deepEqual(done.map((x) => x[2]), ['Gale Crown', 'Ash Crown', 'Iron Visage'], 'partial rows arrive in evaluation order');
    assert.deepEqual(r.rows.map((x) => x.label), ['Ash Crown', 'Gale Crown', 'Iron Visage'], 'final rows are ranked');
    assert.deepEqual(await c.cancel(9999), { schema: 'pob2/1', ok: true });
  });
});

// @spec CAP-11#5.3, CAP-13#6.4, CAP-11#5.5
test('subscribe: another client\'s commit broadcasts snapshot_changed; unsubscribe; HTTP is unsupported', async () => {
  const srv = await startMockServer({ m3: true });
  const a = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
  const other = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
  const http = new Pob2Client({ url: srv.url, token: srv.token });
  try {
    await a.connect(); await other.connect(); await http.connect();
    const b = (await a.load({ xml: '<PathOfBuilding2/>' })).build_id;
    const s0 = (await a.info(b)).snapshot_id;
    const got = [];
    const sub = await a.subscribe(b, (n) => got.push(n));
    assert.deepEqual({ ...sub }, { schema: 'pob2/1', subscribed: true, build_id: b, events: ['snapshot_changed'] });
    assert.equal(typeof sub.unsubscribe, 'function');
    assert.deepEqual(lastParams(srv, 'subscribe'), { build: b });
    const s = await other.sessionOpen(b);
    await other.sessionApply(s.session, 0, [{ kind: 'add_nodes', ids: [13], mode: 0 }]);
    assert.equal(got.length, 0, 'session edits never publish');
    const commit = await other.sessionCommit(s.session);
    await tick(30);
    assert.deepEqual(got, [{ build_id: b, snapshot_id: commit.snapshot_id, cause: 'session_commit' }]);
    assert.notEqual(commit.snapshot_id, s0);
    assert.equal(a.latestSnapshot(b), commit.snapshot_id, 'the subscriber tracks the new Snapshot');
    const ev = [];
    a.on('snapshot_changed', (n) => ev.push(n.cause));
    await other.setMain(4, b);
    await tick(30);
    assert.deepEqual(got.map((n) => n.cause), ['session_commit', 'set_main']);
    sub.unsubscribe();
    await other.setMain(8, b);
    await tick(30);
    assert.equal(got.length, 2, 'unsubscribe removes the callback');
    assert.deepEqual(ev, ['set_main', 'set_main'], 'on("snapshot_changed") still sees every broadcast');
    const n = srv.state.calls.length;
    await assert.rejects(http.subscribe(b), { code: 'unsupported' });
    assert.equal(srv.state.calls.length, n, 'nothing sent over HTTP');
    await assert.rejects(a.subscribe(42), { code: 'bad_args' });
    await assert.rejects(a.subscribe('nope'), { code: 'not_found' });
  } finally { a.close(); other.close(); await srv.close(); }
});

// @spec CAP-11#5.2, CAP-11#5.3, CAP-11#9, CAP-13#6.7
test('M3 methods reject unsupported without a request on Phase 0, M1, M2 and M2-complete servers', async () => {
  for (const opts of [{}, { m1: true }, { m2: true }, { m2full: true }]) {
    for (const transport of ['http', 'ws']) {
      const srv = await startMockServer(opts);
      const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
      try {
        await c.connect();
        const n = srv.state.calls.length;
        for (const m of M3_METHODS) assert.equal(c.supports(m), false, `${m} unsupported on ${JSON.stringify(opts)}`);
        const gated = [
          [c.hoverDelta(13, { build: 'b1', coalesce: 'hover' }), 'hover_delta'],
          [c.heatmap({ stat: 'FullDPS' }), 'heatmap'],
          [c.nodepower({ stat: 'FullDPS' }), 'nodepower'],
          [c.upgrade(null, { kind: 'anoint' }), 'upgrade'],
        ];
        for (const [p, feature] of gated) await assert.rejects(p, (e) => e.code === 'unsupported' && e.data.feature === feature);
        await assert.rejects(c.whatif([{ kind: 'add_nodes', ids: [13] }]), (e) => e.code === 'unsupported' && e.data.method === 'whatif');
        await assert.rejects(c.search('spell'), (e) => e.code === 'unsupported' && e.data.method === 'search');
        await assert.rejects(c.subscribe('b1', () => {}), { code: 'unsupported' });
        assert.equal(srv.state.calls.length, n, 'nothing sent');
      } finally { c.close(); await srv.close(); }
    }
  }
  const srv = await startMockServer({ m3: true });
  try {
    const caps = await new Pob2Client({ url: srv.url, token: srv.token }).connect();
    for (const f of ['hover_delta', 'heatmap', 'nodepower', 'upgrade', 'subscribe']) assert.ok(caps.features.includes(f));
    for (const m of M3_METHODS) assert.ok(caps.methods.includes(m));
    assert.deepEqual(caps.features, M3_FEATURES);
  } finally { await srv.close(); }
});
