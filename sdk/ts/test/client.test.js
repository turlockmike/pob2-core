// node --test suite for @pob2/sdk against the in-process mock loopback server.
import { test, describe, before, after } from 'node:test';
import assert from 'node:assert/strict';
import {
  Pob2Client, Pob2Error, checkCompatibility, parseVersionTag, validateParityReport, reportVerdict,
  SDK_SCHEMA, SDK_PROTOCOL, METHOD_FEATURES,
} from '../src/index.js';
import {
  startMockServer, M1_LAYOUT, M1_SUMMARY, M2_METHODS, M2_OFFENCE, M2_GROUPS, M2_CONFIG_SCHEMA, PHASE0_METHODS, M1_METHODS,
} from './mock-server.js';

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
      conn.notify('snapshot_changed', { build_id: 'b9', snapshot_id: 'new#x1.1', session: 'x1', revision: 1, cause: 'session_apply' });
      await tick(20);
      assert.equal(c.latestSnapshot('b9'), 'new', 'uncommitted session snapshot_changed never overwrites committed latestSnapshot');
      assert.equal(seen.length, 2);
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

// @spec CAP-11#5.5
const callsOf = (srv, method) => srv.state.calls.filter((c) => c.method === method);

// @spec CAP-11#5.5
function memoryStore() {
  const m = new Map();
  return { m, get: (k) => (m.has(k) ? JSON.parse(m.get(k)) : undefined), set: (k, v) => { m.set(k, JSON.stringify(v)); } };
}

for (const transport of ['http', 'ws']) {
  describe(`M1 tree & summary primitives over ${transport}`, () => {
    let srv; let client; let build;
    before(async () => {
      srv = await startMockServer({ m1: true });
      client = new Pob2Client({ url: srv.url, token: srv.token, transport });
      build = (await client.load({ xml: '<PathOfBuilding2/>', name: 'moonlaif' })).build_id;
    });
    after(async () => { client.close(); await srv.close(); });

    // @spec CAP-11#5.3, CAP-11#5.2
    test('M1 capabilities advertise tree_layout and the four methods', () => {
      assert.equal(client.hasFeature('tree_layout'), true);
      for (const m of ['tree_layout', 'tree_state', 'node_detail', 'summary']) assert.equal(client.supports(m), true, m);
    });

    // @spec CAP-11#5.3, CAP-11#5.5
    test('treeLayout returns the layout and caches it by layout_hash', async () => {
      const before = callsOf(srv, 'tree_layout').length;
      const a = await client.treeLayout('0_5');
      assert.equal(a.layout_hash, M1_LAYOUT.layout_hash);
      assert.equal(a.nodes.length, M1_LAYOUT.nodes.length);
      assert.ok(a.edges.some((e) => e.kind === 'arc' && typeof e.arc.r === 'number'));
      const b = await client.treeLayout('0_5');
      assert.equal(b, a, 'second call served from the content-addressed cache');
      assert.equal(client.cachedLayout(a.layout_hash), a);
      assert.equal(callsOf(srv, 'tree_layout').length, before + 1);
      const c = await client.treeLayout('0_5', { refresh: true });
      assert.equal(c.layout_hash, a.layout_hash);
      assert.equal(callsOf(srv, 'tree_layout').length, before + 2, 'refresh bypasses the cache');
    });

    // @spec CAP-11#5.3, CAP-11#9
    test('treeLayout rejects a missing version locally and surfaces not_found', async () => {
      const before = srv.state.calls.length;
      await assert.rejects(client.treeLayout(), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
      await assert.rejects(client.treeLayout('9_9'), { code: 'not_found' });
      assert.equal(client.cachedLayout('nope'), undefined);
    });

    // @spec CAP-11#5.3
    test('treeState: allocation, weapon sets, sources, reachability, points, jewels, diagnostics', async () => {
      const st = await client.treeState(build);
      assert.equal(st.build_id, build);
      const byId = new Map(st.nodes.map((n) => [n.id, n]));
      assert.deepEqual([byId.get(18).weapon_set, byId.get(16).weapon_set, byId.get(10).weapon_set], [1, 2, 0]);
      assert.deepEqual(['class_start', 'granted', 'instilled', 'jewel'].map((s) => st.nodes.some((n) => n.source === s)), [true, true, true, true]);
      assert.equal(byId.get(10).attribute_choice, 'Int');
      assert.deepEqual([byId.get(14).allocated, byId.get(14).dist, byId.get(14).path_cost, byId.get(14).reachable], [false, 2, 2, true]);
      assert.deepEqual(st.points, { normal: 6, ascendancy: 2, secondary: 0, ws1: 1, ws2: 2, available: 3 });
      assert.deepEqual(st.jewels, [{ socket: 15, item: 'Grand Spectrum' }]);
      assert.ok(st.diagnostics.some((d) => d.code === 'tree.weapon_set_imbalance'));
      const sent = callsOf(srv, 'tree_state').at(-1);
      assert.deepEqual(sent.params, { build });
    });

    // @spec CAP-11#5.3, CAP-11#9
    test('treeState mode/revision params are sent; a bad mode is rejected without a request', async () => {
      const st = await client.treeState(build, { mode: 2 });
      assert.equal(st.nodes.find((n) => n.id === 19).reachable, false);
      assert.deepEqual(callsOf(srv, 'tree_state').at(-1).params, { build, mode: 2 });
      await client.treeState(undefined, { mode: 1 });
      assert.deepEqual(callsOf(srv, 'tree_state').at(-1).params, { mode: 1 }, 'build omitted = server default build');
      const before = srv.state.calls.length;
      await assert.rejects(client.treeState(build, { mode: 3 }), (e) => e.code === 'bad_args' && e.data.mode === 3);
      await assert.rejects(client.nodeDetail(12, { mode: '1' }), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
    });

    // @spec CAP-11#5.3
    test('nodeDetail: stat lines with parse status, effective stats, path, path_cost, orphans', async () => {
      const d = await client.nodeDetail(12, { build });
      assert.equal(d.name, 'Arcane Focus');
      assert.deepEqual(d.stats.map((s) => s.parse_status), ['parsed', 'parsed', 'partial']);
      assert.ok(Array.isArray(d.stats[0].mods));
      assert.equal(d.effective_stats.length, 3);
      const add = await client.nodeDetail(14, { build, mode: 0 });
      assert.deepEqual([add.path, add.path_cost], [[13, 14], 2]);
      assert.deepEqual((await client.nodeDetail(10)).orphans_if_removed, [11, 12]);
      assert.deepEqual(callsOf(srv, 'node_detail').at(-1).params, { node: 10 });
      await assert.rejects(client.nodeDetail(), { code: 'bad_args' });
      await assert.rejects(client.nodeDetail(4242, { build }), { code: 'not_found' });
    });

    // @spec CAP-11#6.4, CAP-11#7.2
    test('summary: CAP-11 §6.4 shape (player, minion, fullDPS, unparsed_count, diagnostics)', async () => {
      const s = await client.summary(build);
      for (const k of ['Life', 'Mana', 'EnergyShield', 'Spirit', 'Armour', 'Evasion', 'FireResist', 'ColdResist', 'LightningResist', 'ChaosResist', 'Str', 'Dex', 'Int', 'BlockChance', 'SpellBlockChance']) {
        assert.equal(s.player[k], M1_SUMMARY.player[k], k);
      }
      assert.equal(s.minion.type, 'RaisedSkeletonWarriors');
      assert.equal(s.fullDPS.length, 2);
      assert.equal(s.unparsed_count, 3);
      assert.equal(s.build.class, 'Witch');
      assert.equal(s.diagnostics[0].code, 'parse.unparsed_line');
      assert.deepEqual(callsOf(srv, 'summary').at(-1).params, { build });
      await client.summary(build, { preset: 'pinnacle', main: 5 });
      assert.deepEqual(callsOf(srv, 'summary').at(-1).params, { build, preset: 'pinnacle', main: 5 });
      await client.summary({ build, fulldps: 'all' });
      assert.deepEqual(callsOf(srv, 'summary').at(-1).params, { build, fulldps: 'all' }, 'params-object form');
      await client.summary();
      assert.deepEqual(callsOf(srv, 'summary').at(-1).params, {});
    });
  });
}

describe('M1 tree_layout cache persistence', () => {
  // @spec CAP-11#5.5, CAP-11#5.3
  test('layoutStore persists across clients; concurrent calls share one request', async () => {
    const srv = await startMockServer({ m1: true });
    try {
      const store = memoryStore();
      const c1 = new Pob2Client({ url: srv.url, token: srv.token, layoutStore: store });
      const [a, b] = await Promise.all([c1.treeLayout('0_5'), c1.treeLayout('0_5')]);
      assert.equal(a, b);
      assert.equal(callsOf(srv, 'tree_layout').length, 1, 'in-flight request shared');
      assert.equal(store.get('idx:packmock0001|0_5'), M1_LAYOUT.layout_hash);
      const c2 = new Pob2Client({ url: srv.url, token: srv.token, layoutStore: store });
      const again = await c2.treeLayout('0_5');
      assert.deepEqual(again, a);
      assert.equal(callsOf(srv, 'tree_layout').length, 1, 'served from the store, no request');
      assert.deepEqual(c2.cachedLayout(M1_LAYOUT.layout_hash), a);
    } finally { await srv.close(); }
  });

  // @spec CAP-11#5.5
  test('a different pack_hash is a different cache key; a throwing store never breaks the call', async () => {
    const store = memoryStore();
    const s1 = await startMockServer({ m1: true, packHash: 'packA' });
    const s2 = await startMockServer({ m1: true, packHash: 'packB', handlers: { tree_layout: () => ({ ...M1_LAYOUT, layout_hash: 'layout-B' }) } });
    try {
      await new Pob2Client({ url: s1.url, token: s1.token, layoutStore: store }).treeLayout('0_5');
      const b = await new Pob2Client({ url: s2.url, token: s2.token, layoutStore: store }).treeLayout('0_5');
      assert.equal(b.layout_hash, 'layout-B');
      assert.equal(callsOf(s2, 'tree_layout').length, 1);
      const broken = { get() { throw new Error('blocked'); }, set() { throw new Error('quota'); } };
      const c = new Pob2Client({ url: s1.url, token: s1.token, layoutStore: broken });
      assert.equal((await c.treeLayout('0_5')).layout_hash, M1_LAYOUT.layout_hash);
      assert.equal((await c.treeLayout('0_5')).layout_hash, M1_LAYOUT.layout_hash);
      assert.equal(callsOf(s1, 'tree_layout').length, 2, 'memory cache still serves the second call');
    } finally { await s1.close(); await s2.close(); }
  });

  // @spec CAP-11#5.5
  test('a layout without layout_hash is returned but never cached', async () => {
    const srv = await startMockServer({ m1: true, handlers: { tree_layout: () => ({ tree_version: '0_5', nodes: [], edges: [] }) } });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await c.treeLayout('0_5');
      await c.treeLayout('0_5');
      assert.equal(callsOf(srv, 'tree_layout').length, 2);
    } finally { await srv.close(); }
  });
});

describe('M1 feature gating', () => {
  // @spec CAP-11#5.2, CAP-11#5.3, CAP-11#9
  test('features omit tree_layout → tree methods unsupported, nothing sent; summary still works', async () => {
    const srv = await startMockServer({ m1: true, features: [] });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token, layoutStore: memoryStore() });
      await c.connect();
      const before = srv.state.calls.length;
      await assert.rejects(c.treeLayout('0_5'), (e) => e.code === 'unsupported' && e.data.feature === 'tree_layout');
      await assert.rejects(c.treeState('b1'), (e) => e.code === 'unsupported' && e.data.feature === 'tree_layout');
      await assert.rejects(c.nodeDetail(12), (e) => e.code === 'unsupported' && e.data.feature === 'tree_layout');
      assert.equal(srv.state.calls.length, before);
      assert.equal(c.supports('summary'), true);
      await c.load({ xml: '<x/>' });
      assert.equal((await c.summary()).player.Life, M1_SUMMARY.player.Life);
    } finally { await srv.close(); }
  });

  // @spec CAP-11#5.2, CAP-11#6.4, CAP-11#9
  test('methods omit summary → summary unsupported without a request', async () => {
    const srv = await startMockServer({ features: ['tree_layout'], extraMethods: ['tree_layout', 'tree_state', 'node_detail'], handlers: {} });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await c.connect();
      const before = srv.state.calls.length;
      await assert.rejects(c.summary('b1'), (e) => e.code === 'unsupported' && e.data.method === 'summary');
      assert.equal(srv.state.calls.length, before);
      assert.equal(c.supports('tree_state'), true);
    } finally { await srv.close(); }
  });
});

describe('M1 stale-response dropping', () => {
  // @spec CAP-11#5.5, CAP-11#5.3, CAP-11#6.4
  test('tree_state, node_detail and summary answered after a newer snapshot are dropped', async () => {
    let gate = null;
    let snap = 's1';
    const slow = (fn) => async (p) => { const at = snap; if (gate) await gate.promise; return fn(p, at); };
    const srv = await startMockServer({
      m1: true, extraMethods: ['allocate'],
      handlers: {
        tree_state: slow((p, at) => ({ build_id: 'b1', snapshot_id: at, nodes: [], points: {} })),
        node_detail: slow((p, at) => ({ build_id: 'b1', snapshot_id: at, id: p.node, name: 'x', stats: [], path: [], path_cost: 0, orphans_if_removed: [] })),
        summary: slow((p, at) => ({ build_id: 'b1', snapshot_id: at, player: {} })),
        allocate: (p) => { snap = p.to; return { build_id: 'b1', snapshot_id: p.to }; },
      },
    });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      const diags = [];
      c.on('diagnostic', (d) => diags.push(d));
      assert.equal((await c.treeState('b1')).snapshot_id, 's1');
      gate = deferred();
      const seen = srv.state.calls.length;
      const reads = [c.treeState('b1'), c.nodeDetail(12, { build: 'b1' }), c.summary('b1')]
        .map((r) => r.then((v) => ({ ok: v }), (e) => ({ err: e }))); // outcomes captured now: no unhandled rejection
      for (let i = 0; i < 200 && srv.state.calls.length < seen + 3; i++) await tick(5);
      assert.equal(srv.state.calls.length, seen + 3, 'all three reads reached the server before the mutation');
      await c.allocate({ build: 'b1', to: 's2' });
      gate.resolve(); gate = null;
      for (const r of await Promise.all(reads)) assert.ok(r.err?.stale && r.err.code === 'stale', JSON.stringify(r.ok ?? r.err?.code));
      assert.equal(diags.filter((d) => d.code === 'sdk.stale_response').length, 3);
      assert.equal((await c.summary('b1')).snapshot_id, 's2', 'fresh reads pass');
      assert.equal((await c.treeState('b1', { revision: 0 })).snapshot_id, 's2');
    } finally { await srv.close(); }
  });
});

// ---- Phase 2 / CAP-13 M2: set_main, evaluate, config_schema, config_get --------------------------

/** Offence keys every M2 summary carries (CAP-11 §6.4). */
const OFFENCE_KEYS = ['AverageHit', 'Speed', 'CritChance', 'CritMultiplier', 'HitChance', 'TotalDPS', 'TotalDotDPS', 'CombinedDPS'];

for (const transport of ['http', 'ws']) {
  describe(`M2 offence, main group & config over ${transport}`, () => {
    let srv; let client; let build;
    before(async () => {
      srv = await startMockServer({ m2: true });
      client = new Pob2Client({ url: srv.url, token: srv.token, transport });
      build = (await client.load({ xml: '<PathOfBuilding2/>', name: 'moonlaif' })).build_id;
    });
    after(async () => { client.close(); await srv.close(); });

    // @spec CAP-11#5.2, CAP-11#7.2
    test('M2 capabilities list set_main, evaluate, config_schema, config_get on top of Phase 0 + M1', () => {
      for (const m of [...PHASE0_METHODS, ...M1_METHODS, ...M2_METHODS]) assert.equal(client.supports(m), true, m);
      assert.deepEqual(client.caps.features, ['tree_layout'], 'M2 adds no CAP-11 §5.2 feature');
    });

    // @spec CAP-11#6.4, CAP-11#7.2
    test('summary carries the main skill offence fields verbatim (Contagion DoT by default)', async () => {
      const s = await client.summary(build);
      assert.equal(s.build.mainSocketGroup, 8);
      assert.equal(s.build.mainSkill, 'Contagion');
      for (const k of OFFENCE_KEYS) assert.equal(s.player[k], M2_OFFENCE[8][k], k);
      assert.equal(s.player.IgniteDPS, M2_OFFENCE[8].IgniteDPS);
      assert.equal(s.player.PoisonDPS, M2_OFFENCE[8].PoisonDPS);
      assert.equal('BleedDPS' in s.player, false, 'ailments only when present');
      assert.equal(s.config.preset, null);
      assert.equal(s.unsupported_hooks[0].code, 'skill.unsupported_hook');
    });

    // @spec CAP-11#7.2, CAP-11#5.5
    test('setMain(group, build) sends {group, build}, publishes a new snapshot and switches the main skill', async () => {
      const s0 = client.latestSnapshot(build);
      const r = await client.setMain(4, build);
      assert.deepEqual(callsOf(srv, 'set_main').at(-1).params, { group: 4, build });
      assert.equal(r.mainSocketGroup, 4);
      assert.equal(r.build_id, build);
      assert.notEqual(r.snapshot_id, s0);
      assert.equal(client.latestSnapshot(build), r.snapshot_id);
      const g = await client.groups(build);
      assert.deepEqual(g.groups.filter((x) => x.main).map((x) => x.index), [4]);
      assert.equal(g.groups.length, M2_GROUPS.length);
      const s = await client.summary(build);
      assert.equal(s.snapshot_id, r.snapshot_id);
      assert.equal(s.build.mainSkill, 'Frost Bomb');
      for (const k of OFFENCE_KEYS) assert.equal(s.player[k], M2_OFFENCE[4][k], k);
    });

    // @spec CAP-11#7.2, CAP-11#9
    test('setMain: label substring, params-object form, default build; bad input rejected locally or not_found', async () => {
      assert.equal((await client.setMain('slam')).mainSocketGroup, 6);
      assert.deepEqual(callsOf(srv, 'set_main').at(-1).params, { group: 'slam' }, 'build omitted = server default');
      assert.equal((await client.setMain({ group: 8, build })).mainSocketGroup, 8);
      assert.deepEqual(callsOf(srv, 'set_main').at(-1).params, { group: 8, build });
      const before = srv.state.calls.length;
      await assert.rejects(client.setMain(), { code: 'bad_args' });
      await assert.rejects(client.setMain(''), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before, 'nothing sent');
      await assert.rejects(client.setMain('no such gem', build), { code: 'not_found' });
    });

    // @spec CAP-11#7.2, CAP-11#6.4, CAP-10#6.7
    test('evaluate with preset overrides answers per query and never mutates the build', async () => {
      const saved = await client.summary(build);
      const out = {};
      for (const preset of ['mapping', 'boss', 'pinnacle', 'uber']) {
        const e = await client.evaluate({ preset }, build);
        assert.deepEqual(callsOf(srv, 'evaluate').at(-1).params, { preset, build });
        assert.equal(e.config.preset, preset);
        assert.equal(e.snapshot_id, saved.snapshot_id, 'same Snapshot: nothing committed');
        for (const k of OFFENCE_KEYS) assert.equal(typeof e.player[k], 'number', k);
        out[preset] = e.player.CombinedDPS;
      }
      assert.ok(out.mapping > out.pinnacle && out.pinnacle > out.uber, 'presets give distinct engine numbers');
      const again = await client.summary(build);
      assert.equal(again.snapshot_id, saved.snapshot_id);
      assert.equal(again.config.preset, null, 'saved config untouched');
      assert.equal(again.player.CombinedDPS, saved.player.CombinedDPS);
      const ov = await client.evaluate({ preset: 'boss', overrides: { enemyLevel: 84 } }, { timeoutMs: 5000 });
      assert.deepEqual(callsOf(srv, 'evaluate').at(-1).params, { preset: 'boss', overrides: { enemyLevel: 84 } }, '(params, opts) form');
      assert.deepEqual(ov.config.overrides, { enemyLevel: 84 });
      await client.evaluate();
      assert.deepEqual(callsOf(srv, 'evaluate').at(-1).params, {});
      await assert.rejects(client.evaluate({ preset: 'nightmare' }, build), (e) => e.code === 'bad_args' && e.data.diagnostic === 'config.preset_unknown');
    });

    // @spec CAP-11#7.2
    test('configSchema lists ConfigOptions; configGet(build) returns current values with status and gate', async () => {
      const sc = await client.configSchema();
      assert.deepEqual(callsOf(srv, 'config_schema').at(-1).params, {});
      assert.equal(sc.options.length, M2_CONFIG_SCHEMA.options.length);
      const boss = sc.options.find((o) => o.var === 'enemyIsBoss');
      assert.deepEqual([boss.type, boss.default, boss.list.length], ['list', 'Pinnacle', 4]);
      assert.deepEqual(sc.presets, ['mapping', 'boss', 'pinnacle', 'uber']);
      const g = await client.configGet(build);
      assert.deepEqual(callsOf(srv, 'config_get').at(-1).params, { build });
      assert.equal(g.build_id, build);
      const by = Object.fromEntries(g.values.map((v) => [v.var, v]));
      assert.deepEqual([by.enemyIsBoss.value, by.enemyIsBoss.status], ['Pinnacle', 'input']);
      assert.deepEqual([by.multiplierNearbyEnemies.value, by.multiplierNearbyEnemies.status], [0, 'default']);
      assert.equal(by.demonFormStacks.gate, 'inactive');
      assert.equal(by.legacyMysteryToggle.status, 'unknown');
      assert.deepEqual(g.diagnostics.map((d) => d.code), ['config.inactive_option', 'config.unknown_option']);
      await client.configGet();
      assert.deepEqual(callsOf(srv, 'config_get').at(-1).params, {});
      await client.configGet({ build });
      assert.deepEqual(callsOf(srv, 'config_get').at(-1).params, { build }, 'params-object form');
    });

    // @spec CAP-11#5.5, CAP-11#7.2
    test('inspect gems carry level, quality and support for the skills panel', async () => {
      const ins = await client.inspect(build);
      const fb = ins.gems.filter((x) => x.group === 4);
      assert.deepEqual(fb.map((x) => [x.name, x.level, x.quality, x.support]),
        [['Frost Bomb', 21, 20, false], ['Concentrated Effect', 1, 0, true], ['Controlled Destruction', 1, 0, true]]);
    });
  });
}

describe('M2 gating and stale responses', () => {
  // @spec CAP-11#5.2, CAP-11#7.2, CAP-11#9
  test('Phase 0 / M1 servers: setMain, evaluate, configSchema, configGet are unsupported without a request', async () => {
    for (const opts of [{}, { m1: true }]) {
      const srv = await startMockServer(opts);
      try {
        const c = new Pob2Client({ url: srv.url, token: srv.token });
        await c.connect();
        const before = srv.state.calls.length;
        await assert.rejects(c.setMain(4, 'b1'), (e) => e.code === 'unsupported' && e.data.method === 'set_main');
        await assert.rejects(c.evaluate({ preset: 'uber' }, 'b1'), (e) => e.code === 'unsupported' && e.data.method === 'evaluate');
        await assert.rejects(c.configSchema(), (e) => e.code === 'unsupported' && e.data.method === 'config_schema');
        await assert.rejects(c.configGet('b1'), (e) => e.code === 'unsupported' && e.data.method === 'config_get');
        assert.equal(srv.state.calls.length, before);
        for (const m of M2_METHODS) assert.equal(c.supports(m), false, m);
      } finally { await srv.close(); }
    }
  });

  // @spec CAP-11#5.5, CAP-11#7.2, CAP-10#6.7
  test('an evaluate answered after set_main published a newer snapshot is dropped as stale', async () => {
    let gate = null;
    const srv = await startMockServer({
      m2: true,
      handlers: {
        evaluate: async (p, ctx) => {
          const b = ctx.state.builds.get(p.build);
          const at = b.snapshot_id;
          if (gate) await gate.promise;
          return { build_id: b.id, snapshot_id: at, player: { CombinedDPS: 1 }, config: { preset: p.preset, context_hash: 'x', overrides: {} } };
        },
      },
    });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      const diags = [];
      c.on('diagnostic', (d) => diags.push(d));
      const b = (await c.load({ xml: '<x/>' })).build_id;
      assert.equal((await c.evaluate({ preset: 'uber' }, b)).config.preset, 'uber');
      gate = deferred();
      const seen = srv.state.calls.length;
      const pending = c.evaluate({ preset: 'mapping' }, b).then((v) => ({ ok: v }), (e) => ({ err: e }));
      for (let i = 0; i < 200 && srv.state.calls.length < seen + 1; i++) await tick(5);
      const moved = await c.setMain(4, b);
      gate.resolve(); gate = null;
      const r = await pending;
      assert.ok(r.err?.stale && r.err.code === 'stale', JSON.stringify(r.ok ?? r.err?.code));
      assert.equal(diags.filter((d) => d.code === 'sdk.stale_response' && d.subject === 'evaluate').length, 1);
      const fresh = await c.evaluate({ preset: 'mapping' }, b);
      assert.equal(fresh.snapshot_id, moved.snapshot_id, 'a fresh evaluate after the mutation passes');
    } finally { await srv.close(); }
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
