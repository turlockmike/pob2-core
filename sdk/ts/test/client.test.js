// node --test suite for @pob2/sdk against the in-process mock loopback server.
import { test, describe, before, after } from 'node:test';
import assert from 'node:assert/strict';
import {
  Pob2Client, Pob2Error, checkCompatibility, parseVersionTag, validateParityReport, reportVerdict,
  SDK_SCHEMA, SDK_PROTOCOL, METHOD_FEATURES,
} from '../src/index.js';
import { startMockServer } from './mock-server.js';

// @spec CAP-11#5.5
const deferred = () => { let resolve; const promise = new Promise((r) => { resolve = r; }); return { promise, resolve }; };
// @spec CAP-11#5.5
const tick = (ms = 10) => new Promise((r) => setTimeout(r, ms));

for (const transport of ['http', 'ws']) {
  describe(`Phase 0 over ${transport}`, () => {
    let srv; let client;
    before(async () => {
      srv = await startMockServer();
      client = new Pob2Client({ url: srv.url, token: srv.token, transport });
    });
    after(async () => { client.close(); await srv.close(); });

    // @spec CAP-11#5.1, CAP-11#5.2, CAP-11#15.6
    test('capabilities handshake stores caps', async () => {
      const caps = await client.connect();
      assert.equal(caps.protocol, 'pob2-rpc/1');
      assert.deepEqual(caps.schemas, ['pob2/1']);
      assert.equal(caps.transport, transport === 'ws' ? 'loopback-ws' : 'loopback-http');
      assert.equal(client.caps, caps);
      assert.equal(client.connected, true);
      assert.equal(await client.connect(), caps, 'connect is idempotent');
    });

    // @spec CAP-11#7.2, CAP-11#15.1
    test('ping', async () => {
      const r = await client.ping();
      assert.equal(r.pong, true);
      assert.equal(r.schema, 'pob2/1');
    });

    // @spec CAP-11#7.2, CAP-11#9, README#5.3, CAP-11#15.1
    test('load → info → inspect → groups → builds → drop', async () => {
      const loaded = await client.load({ xml: '<PathOfBuilding2/>', name: 'moonlaif' });
      assert.match(loaded.build_id, /^b\d+$/);
      assert.equal(loaded.name, 'moonlaif');
      assert.equal(loaded.diagnostics.length, 3);
      const info = await client.info(loaded.build_id);
      assert.deepEqual([info.class, info.ascendancy, info.level, info.allocatedNodes], ['Witch', 'Lich', 97, 128]);
      assert.equal(info.snapshot_id, loaded.snapshot_id);
      const inspect = await client.inspect(loaded.build_id);
      assert.equal(inspect.items.length, 2);
      assert.equal(inspect.items[0].status, 'unresolved');
      const groups = await client.groups();
      assert.equal(groups.groups.find((g) => g.main).index, 8);
      const list = await client.builds();
      assert.ok(list.builds.some((b) => b.build_id === loaded.build_id));
      await client.drop(loaded.build_id);
      await assert.rejects(client.info(loaded.build_id), (e) => e instanceof Pob2Error && e.code === 'not_found');
      const sent = srv.state.calls.find((c) => c.method === 'load' && c.transport === `loopback-${transport}`);
      assert.deepEqual(sent.params, { xml: '<PathOfBuilding2/>', name: 'moonlaif' });
    });

    // @spec CAP-11#7.2, CAP-11#9
    test('load accepts code and json, rejects ambiguous input without sending', async () => {
      assert.equal((await client.load({ code: 'eNrtXQ' })).source, 'code');
      assert.equal((await client.load({ json: '{"character":{}}' })).source, 'json');
      const before = srv.state.calls.length;
      await assert.rejects(client.load({ xml: '<x/>', code: 'abc' }), { code: 'bad_args' });
      await assert.rejects(client.load({}), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
    });

    // @spec CAP-11#7.2
    test('selftest', async () => {
      const r = await client.selftest();
      assert.equal(r.failed, 0);
      assert.equal(r.checks.length, 2);
    });

    // @spec CAP-11#9, CAP-11#15.3
    test('server errors surface as Pob2Error with the server code', async () => {
      await assert.rejects(client.drop('nope'), (e) => e.code === 'not_found' && /nope/.test(e.message));
    });

    // @spec CAP-11#5.2, CAP-11#9
    test('batch', async () => {
      const out = await client.batch([{ method: 'ping' }, { method: 'drop', params: { build: 'zzz' } }, { method: 'tree_layout' }]);
      assert.equal(out[0].result.pong, true);
      assert.equal(out[1].error.code, 'not_found');
      assert.equal(out[2].error.code, 'unsupported');
    });
  });
}

describe('token auth', () => {
  let srv;
  before(async () => { srv = await startMockServer(); });
  after(() => srv.close());

  // @spec CAP-11#7.1, CAP-11#9, CAP-11#15.8
  test('HTTP without or with a wrong token → unauthorized (401)', async () => {
    for (const token of [null, 'wrong']) {
      const c = new Pob2Client({ url: srv.url, token });
      await assert.rejects(c.connect(), (e) => e.code === 'unauthorized' && e.status === 401);
      assert.equal(c.caps, null);
    }
  });

  // @spec CAP-11#7.1, README#5.3, CAP-11#15.8
  test('WebSocket with a wrong token fails to open', async () => {
    const c = new Pob2Client({ url: srv.url, token: 'wrong', transport: 'ws' });
    await assert.rejects(c.connect(), (e) => e.code === 'transport' && e.diagnostic.code === 'cli.daemon_unreachable');
  });

  // @spec CAP-11#7.1, CAP-11#15.8
  test('every HTTP request carries Authorization: Bearer <token>', async () => {
    const seen = [];
    const spyFetch = (url, init) => { seen.push(init.headers.Authorization); return fetch(url, init); };
    const c = new Pob2Client({ url: srv.url, token: srv.token, fetch: spyFetch });
    await c.connect();
    await c.ping();
    assert.deepEqual(seen, [`Bearer ${srv.token}`, `Bearer ${srv.token}`]);
  });

  // @spec CAP-11#7.1, CAP-11#15.8
  test('getJson sends the token, returns null on 404', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token });
    assert.equal(await c.getJson('/report.json'), null);
    const bad = new Pob2Client({ url: srv.url, token: 'wrong' });
    await assert.rejects(bad.getJson('/report.json'), { code: 'unauthorized' });
  });
});

describe('schema / protocol handshake', () => {
  // @spec CAP-11#5.2
  test('parseVersionTag', () => {
    assert.deepEqual(parseVersionTag('pob2/1'), { name: 'pob2', major: 1 });
    assert.deepEqual(parseVersionTag('pob2-rpc/12'), { name: 'pob2-rpc', major: 12 });
    assert.equal(parseVersionTag('pob2'), null);
    assert.equal(parseVersionTag(7), null);
  });

  // @spec CAP-11#5.2
  test('checkCompatibility accepts pob2/1 alongside other schemas', () => {
    assert.equal(checkCompatibility({ protocol: SDK_PROTOCOL, schemas: ['pob2/2', SDK_SCHEMA] }), null);
  });

  for (const [label, patch] of [
    ['newer schema major', { schemas: ['pob2/2'] }],
    ['no schemas', { schemas: [] }],
    ['newer protocol major', { protocol: 'pob2-rpc/2' }],
  ]) {
    // @spec CAP-11#5.2, CAP-11#9, README#5.3, CAP-11#15.4
    test(`rejects ${label} with sdk.schema_mismatch`, async () => {
      const srv = await startMockServer({ capabilities: patch });
      try {
        for (const transport of ['http', 'ws']) {
          const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
          const diags = [];
          c.on('diagnostic', (d) => diags.push(d));
          await assert.rejects(c.connect(), (e) => {
            assert.equal(e.code, 'version');
            assert.equal(e.diagnostic.code, 'sdk.schema_mismatch');
            assert.equal(e.diagnostic.severity, 'error');
            assert.equal(e.data.sdk.schema, 'pob2/1');
            assert.ok(e.data.capabilities, 'server capabilities attached for the UI to show both versions');
            return true;
          });
          assert.equal(c.caps, null);
          assert.equal(diags[0].code, 'sdk.schema_mismatch');
          const before = srv.state.calls.length;
          await assert.rejects(c.ping(), { code: 'version' });
          assert.equal(srv.state.calls.filter((x) => x.method === 'ping').length, 0, 'nothing evaluated after mismatch');
          assert.ok(srv.state.calls.length > before, 'retried handshake only');
          c.close();
        }
      } finally { await srv.close(); }
    });
  }

  // @spec CAP-11#5.2, CAP-11#15.4
  test('a result carrying a different schema major is rejected', async () => {
    const srv = await startMockServer({ handlers: { ping: () => ({ schema: 'pob2/2', pong: true }) } });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await assert.rejects(c.ping(), (e) => e.code === 'version' && e.diagnostic.code === 'sdk.schema_mismatch');
    } finally { await srv.close(); }
  });
});

describe('feature gating for later-phase methods', () => {
  // @spec CAP-11#5.2, CAP-11#5.3, CAP-11#9
  test('absent feature/method → unsupported without a request', async () => {
    const srv = await startMockServer();
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await c.connect();
      const before = srv.state.calls.length;
      await assert.rejects(c.treeLayout('0_5'), (e) => e.code === 'unsupported' && e.data.feature === 'tree_layout');
      await assert.rejects(c.breakdownTree({ stat: 'Life' }), (e) => e.data.feature === 'breakdown');
      await assert.rejects(c.sessionOpen('b1'), (e) => e.data.feature === 'edit_session');
      await assert.rejects(c.summary(), (e) => e.code === 'unsupported' && e.data.method === 'summary');
      assert.equal(srv.state.calls.length, before);
      assert.equal(c.supports('info'), true);
      assert.equal(c.supports('heatmap'), false);
      assert.equal(c.hasFeature('heatmap'), false);
      await assert.rejects(c.subscribe({ build: 'b1' }), { code: 'unsupported' });
    } finally { await srv.close(); }
  });

  // @spec CAP-11#5.2, CAP-11#5.3
  test('advertised feature + method → sent', async () => {
    const srv = await startMockServer({
      features: ['tree_layout'], extraMethods: ['tree_layout'],
      handlers: { tree_layout: (p) => ({ tree_version: p.tree_version, layout_hash: 'L1', nodes: [], edges: [] }) },
    });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await c.connect();
      assert.equal(c.supports('tree_layout'), true);
      const r = await c.treeLayout('0_5');
      assert.equal(r.layout_hash, 'L1');
      assert.equal(r.tree_version, '0_5');
    } finally { await srv.close(); }
  });

  // @spec CAP-11#5.2
  test('every gated method maps to a known feature', () => {
    for (const f of Object.values(METHOD_FEATURES)) assert.match(f, /^[a-z_]+$/);
  });
});

describe('stale-response dropping keyed by (build_id, snapshot_id)', () => {
  let srv; let gate;
  const snaps = { b1: 's1' };
  before(async () => {
    srv = await startMockServer({
      extraMethods: ['allocate', 'summary', 'session_open', 'session_apply', 'session_undo', 'tree_state'],
      features: ['edit_session', 'tree_layout'],
      handlers: {
        // `info` answers from the snapshot current when it *started*, optionally after a gate.
        info: async (p) => { const snap = snaps[p.build]; if (gate) await gate.promise; return { build_id: p.build, snapshot_id: snap }; },
        summary: (p) => ({ build_id: p.build, snapshot_id: p.as ?? snaps[p.build] }),
        allocate: (p) => { snaps[p.build] = p.to; return { build_id: p.build, snapshot_id: p.to }; },
        session_open: () => ({ session: 'x1', revision: 0, snapshot_id: 'r0' }),
        session_apply: (p) => ({ session: p.session, revision: p.rev }),
        session_undo: (p) => ({ session: p.session, revision: p.rev }),
        tree_state: (p) => ({ session: 'x1', revision: p.revision ?? p.as }),
      },
    });
  });
  after(() => srv.close());

  // @spec CAP-11#5.5, CAP-11#5.2
  test('a read issued before a mutation but answered after it is dropped (HTTP, out of order)', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token });
    const diags = [];
    c.on('diagnostic', (d) => diags.push(d));
    await c.connect();
    snaps.b1 = 's1';
    assert.equal((await c.info('b1')).snapshot_id, 's1');
    gate = deferred();
    const slowRead = c.info('b1'); // started on s1, held by the gate
    await tick(20);
    const mut = await c.allocate({ build: 'b1', to: 's2' });
    assert.equal(mut.snapshot_id, 's2');
    gate.resolve(); gate = null;
    await assert.rejects(slowRead, (e) => e instanceof Pob2Error && e.stale && e.code === 'stale');
    assert.equal(diags.at(-1).code, 'sdk.stale_response');
    assert.equal(diags.at(-1).severity, 'info');
    assert.equal(c.latestSnapshot('b1'), 's2');
    assert.equal((await c.info('b1')).snapshot_id, 's2', 'fresh reads still pass');
  });

  // @spec CAP-11#5.5
  test('a later read that returns a superseded snapshot is dropped', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token });
    await c.connect();
    snaps.b1 = 's2';
    await c.summary({ build: 'b1' });
    await c.allocate({ build: 'b1', to: 's3' });
    await assert.rejects(c.summary({ build: 'b1', as: 's2' }), { code: 'stale' });
    assert.equal((await c.summary({ build: 'b1' })).snapshot_id, 's3');
  });

  // @spec CAP-11#5.5, CAP-11#5.3, CAP-11#7.1
  test('snapshot_changed notification supersedes in-flight reads (WebSocket)', async () => {
    let conn;
    const s2 = await startMockServer({
      onConnection: (k) => { conn = k; },
      handlers: { info: async (p) => { await gate.promise; return { build_id: p.build, snapshot_id: 'old' }; } },
    });
    try {
      const c = new Pob2Client({ url: s2.url, token: s2.token, transport: 'ws' });
      const seen = [];
      c.on('snapshot_changed', (n) => seen.push(n));
      await c.connect();
      gate = deferred();
      const read = c.info('b9');
      await tick(20);
      conn.notify('snapshot_changed', { build_id: 'b9', snapshot_id: 'new', cause: 'commit' });
      await tick(20);
      gate.resolve(); gate = null;
      await assert.rejects(read, { code: 'stale' });
      assert.deepEqual(seen, [{ build_id: 'b9', snapshot_id: 'new', cause: 'commit' }]);
      assert.equal(c.latestSnapshot('b9'), 'new');
      c.close();
    } finally { await s2.close(); }
  });

  // @spec CAP-11#5.5, CAP-11#5.3
  test('session revisions: undo (a mutation) may move backwards; superseded reads are dropped; pinned reads pass', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token });
    await c.connect();
    await c.sessionOpen('b1');
    await c.sessionApply({ session: 'x1', rev: 1 });
    await c.sessionApply({ session: 'x1', rev: 2 });
    assert.equal(c.latestRevision('x1'), 2);
    const undo = await c.call('session_undo', { session: 'x1', rev: 1 });
    assert.equal(undo.revision, 1);
    assert.equal(c.latestRevision('x1'), 1);
    await assert.rejects(c.treeState({ as: 2 }), { code: 'stale' });
    assert.equal((await c.treeState({ revision: 2 })).revision, 2, 'explicitly pinned revision is never dropped');
  });

  // @spec CAP-11#5.5
  test('dropStale: false delivers everything', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token, dropStale: false });
    await c.connect();
    snaps.b1 = 's3';
    await c.summary({ build: 'b1' });
    await c.allocate({ build: 'b1', to: 's4' });
    assert.equal((await c.summary({ build: 'b1', as: 's3' })).snapshot_id, 's3');
  });
});

describe('timeouts, cancellation, progress, connection loss', () => {
  let srv; let conn; let hang;
  before(async () => {
    srv = await startMockServer({
      onConnection: (k) => { conn = k; },
      handlers: {
        ping: () => hang.promise,
        selftest: async (_p, ctx) => {
          ctx.notify('progress', { id: ctx.id, done: 1, total: 2 });
          ctx.notify('progress', { id: ctx.id, done: 2, total: 2 });
          return { passed: 1, failed: 0, checks: [] };
        },
      },
    });
  });
  after(() => srv.close());

  // @spec CAP-11#9, CAP-11#7.2
  test('timeout rejects with cancelled/timeout and sends cancel over WebSocket', async () => {
    hang = deferred();
    const c = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
    await c.connect();
    await assert.rejects(c.ping({ timeoutMs: 50 }), (e) => e.code === 'cancelled' && e.data.reason === 'timeout');
    await tick(30);
    const cancel = srv.state.calls.filter((x) => x.method === 'cancel').at(-1);
    assert.ok(cancel && typeof cancel.params.id === 'number');
    hang.resolve({ pong: true });
    c.close();
  });

  // @spec CAP-11#9, CAP-11#7.1
  test('timeout over HTTP', async () => {
    hang = deferred();
    const c = new Pob2Client({ url: srv.url, token: srv.token, timeoutMs: 50 });
    await c.connect();
    await assert.rejects(c.ping(), (e) => e.code === 'cancelled' && e.data.reason === 'timeout');
    hang.resolve({ pong: true });
  });

  // @spec CAP-11#9
  test('AbortSignal cancels', async () => {
    hang = deferred();
    const c = new Pob2Client({ url: srv.url, token: srv.token });
    await c.connect();
    const ctl = new AbortController();
    const p = c.ping({ signal: ctl.signal });
    ctl.abort();
    await assert.rejects(p, (e) => e.code === 'cancelled' && e.data.reason === 'aborted');
    hang.resolve({ pong: true });
  });

  // @spec CAP-11#5.3, CAP-11#9
  test('hoverDelta coalesce: a newer hover aborts the older one', async () => {
    const s3 = await startMockServer({
      features: ['hover_delta'], extraMethods: ['hover_delta'],
      handlers: { hover_delta: async (p) => { await tick(p.node === 1 ? 80 : 5); return { node: p.node, delta: {} }; } },
    });
    try {
      const c = new Pob2Client({ url: s3.url, token: s3.token });
      await c.connect();
      const first = c.hoverDelta({ node: 1, coalesce: 'hover' });
      const second = c.hoverDelta({ node: 2, coalesce: 'hover' });
      await assert.rejects(first, { code: 'cancelled' });
      assert.equal((await second).node, 2);
    } finally { await s3.close(); }
  });

  // @spec CAP-11#5.3
  test('progress notifications route to onProgress', async () => {
    const c = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
    await c.connect();
    const progress = [];
    const r = await c.selftest({ onProgress: (p) => progress.push(`${p.done}/${p.total}`) });
    assert.equal(r.passed, 1);
    assert.deepEqual(progress, ['1/2', '2/2']);
    c.close();
  });

  // @spec CAP-11#5.5, README#5.3
  test('server exit rejects in-flight requests with cli.daemon_unreachable and never replays', async () => {
    hang = deferred();
    const c = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
    await c.connect();
    const closed = new Promise((r) => c.on('close', r));
    const p = c.ping();
    await tick(20);
    const pings = srv.state.calls.filter((x) => x.method === 'ping').length;
    srv.killSockets();
    await assert.rejects(p, (e) => e.code === 'transport' && e.diagnostic.code === 'cli.daemon_unreachable');
    await closed;
    assert.equal(c.connected, false);
    await assert.rejects(c.call('info', {}), { code: 'transport' });
    assert.equal(srv.state.calls.filter((x) => x.method === 'ping').length, pings, 'no replay');
    hang.resolve({ pong: true });
  });

  // @spec CAP-11#5.2
  test('jsonrpc 2.0 member is sent and echoed', async () => {
    const s4 = await startMockServer();
    try {
      const c = new Pob2Client({ url: s4.url, token: s4.token, jsonrpc: true });
      const r = await c.call('capabilities', {}, { envelope: true });
      assert.equal(r.result.protocol, 'pob2-rpc/1');
      assert.equal(r.ms, 0.1);
      assert.equal(typeof r.id, 'number');
    } finally { await s4.close(); }
  });
});

describe('ParityReport validation (CAP-12 §12)', () => {
  const good = () => ({
    header: { schema: 'pob2-parity/1', pack_hash: 'p1' },
    verdict: { status: 'red', counts: { pass: 1, fail: 1, divergence: 0, oracle_error: 0 } },
    entries: [{
      corpus_id: 'moonlaif', variant: 'saved', query: 'summary',
      metrics: [
        { path: 'player.Life', class: 'exact', rust: 100, oracle: 100, abs_err: 0, rel_err: 0, verdict: 'pass' },
        { path: 'minion.CombinedDPS', class: 'float', rust: 1.5, oracle: 1.4, abs_err: 0.1, rel_err: 0.0714, verdict: 'fail' },
      ],
      rust_diagnostics: [], oracle_diagnostics: [],
    }],
    platforms: [{ target: 'x86_64-unknown-linux-gnu', verdict: 'green', hashes: {} }],
    coverage: { unparsed_lines: 3 },
  });

  // @spec CAP-12#12, CAP-12#16.5
  test('accepts a well-formed report and tolerates unknown fields', () => {
    const r = good(); r.future_section = { x: 1 };
    assert.deepEqual(validateParityReport(r), { ok: true });
    assert.equal(reportVerdict(r.verdict), 'red');
    assert.equal(reportVerdict('green'), 'green');
  });

  // @spec CAP-12#12
  test('rejects a newer major with the schema error path', () => {
    const r = good(); r.header.schema = 'pob2-parity/2';
    const v = validateParityReport(r);
    assert.equal(v.ok, false);
    assert.equal(v.errors[0].path, '$.header.schema');
  });

  // @spec CAP-12#12
  test('rejects malformed metrics with precise paths', () => {
    const r = good();
    r.entries[0].metrics[1].class = 'fuzzy';
    r.entries[0].metrics[0].verdict = 3;
    const v = validateParityReport(r);
    assert.deepEqual(v.errors.map((e) => e.path).sort(), ['$.entries[0].metrics[0].verdict', '$.entries[0].metrics[1].class']);
  });

  // @spec CAP-12#12
  test('rejects non-objects and missing sections', () => {
    assert.equal(validateParityReport(null).ok, false);
    assert.deepEqual(validateParityReport({}).errors.map((e) => e.path), ['$.header', '$.verdict', '$.entries']);
  });
});
