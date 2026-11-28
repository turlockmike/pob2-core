// Tiny zero-dependency mock of the pob2 loopback HTTP + WebSocket server (CAP-11 §7.1) for SDK/UI tests.
// Usage: const srv = await startMockServer({ features: [], handlers: {...} }); ... await srv.close();
// Run standalone (serves ui/dist for manual/headless checks): node test/mock-server.js [--static DIR] [--port N]

import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

export const PHASE0_METHODS = ['capabilities', 'hello', 'ping', 'load', 'info', 'inspect', 'groups', 'builds', 'drop', 'selftest', 'cancel'];

export const MOCK_DIAGNOSTICS = [
  { code: 'tree.unknown_node', severity: 'warning', cap: 'CAP-04', subject: 'node:99999', message: 'node 99999 is not in tree 0_5', location: 'passives.hashes[3]' },
  { code: 'import.unknown_base', severity: 'error', cap: 'CAP-02', subject: 'item:Weapon 1', message: 'unknown base "Mystery Sceptre"', location: 'items[0]' },
  { code: 'parse.unparsed_line', severity: 'info', cap: 'CAP-03', subject: 'item:Helmet', message: 'line not parsed: "+1 to nothing"' },
];

// @spec CAP-11#7.1
function frame(text) {
  const payload = Buffer.from(text, 'utf8');
  const n = payload.length;
  let head;
  if (n < 126) head = Buffer.from([0x81, n]);
  else if (n < 65536) { head = Buffer.alloc(4); head[0] = 0x81; head[1] = 126; head.writeUInt16BE(n, 2); }
  else { head = Buffer.alloc(10); head[0] = 0x81; head[1] = 127; head.writeBigUInt64BE(BigInt(n), 2); }
  return Buffer.concat([head, payload]);
}

/** Parse complete client frames from `buf`; returns {frames:[{op, data}], rest}. */
// @spec CAP-11#7.1
function parseFrames(buf) {
  const frames = [];
  let off = 0;
  while (buf.length - off >= 2) {
    const b0 = buf[off]; const b1 = buf[off + 1];
    let len = b1 & 0x7f; let p = off + 2;
    if (len === 126) { if (buf.length - p < 2) break; len = buf.readUInt16BE(p); p += 2; }
    else if (len === 127) { if (buf.length - p < 8) break; len = Number(buf.readBigUInt64BE(p)); p += 8; }
    const masked = (b1 & 0x80) !== 0;
    const maskLen = masked ? 4 : 0;
    if (buf.length - p < maskLen + len) break;
    const mask = masked ? buf.subarray(p, p + 4) : null;
    p += maskLen;
    const data = Buffer.from(buf.subarray(p, p + len));
    if (mask) for (let i = 0; i < data.length; i++) data[i] ^= mask[i & 3];
    frames.push({ op: b0 & 0x0f, fin: (b0 & 0x80) !== 0, data });
    off = p + len;
  }
  return { frames, rest: buf.subarray(off) };
}

// @spec CAP-11#7.2
function defaultState() {
  return { builds: new Map(), nextBuild: 1, nextSnap: 1, calls: [] };
}

// @spec CAP-11#7.2
function buildInfo(b) {
  return {
    build_id: b.id, snapshot_id: b.snapshot_id, name: b.name, class: 'Witch', ascendancy: 'Lich', level: 97,
    treeVersion: '0_5', allocatedNodes: 128, mainSocketGroup: 8, source: b.source, load_ms: 12.5,
  };
}

/** Default Phase 0 method implementations; `ctx` = {state, transport, notify}. */
export const DEFAULT_HANDLERS = {
  capabilities: (_p, ctx) => ({
    protocol: 'pob2-rpc/1', schemas: ['pob2/1'], methods: [...PHASE0_METHODS, ...(ctx.opts.extraMethods ?? [])],
    features: ctx.opts.features ?? [], version: '0.0.0-mock', pack_hash: ctx.opts.packHash ?? 'packmock0001',
    tree_versions: ['0_4', '0_5'], platform: { os: 'linux', arch: 'x86_64', target: 'x86_64-unknown-linux-gnu' },
    transport: ctx.transport, limits: { max_request_bytes: 67108864, max_batch: 64 },
    ...(ctx.opts.capabilities ?? {}),
  }),
  hello: (p, ctx) => DEFAULT_HANDLERS.capabilities(p, ctx),
  ping: () => ({ pong: true, version: '0.0.0-mock', boot_ms: 3, workers: 4 }),
  load: (p, ctx) => {
    const src = ['xml', 'code', 'json'].find((k) => typeof p[k] === 'string');
    if (!src) return { error: { code: 'bad_args', message: 'load needs xml, code or json' } };
    const b = { id: `b${ctx.state.nextBuild++}`, snapshot_id: `s${ctx.state.nextSnap++}`, name: p.name ?? `build-${src}`, source: src };
    ctx.state.builds.set(b.id, b);
    ctx.state.last = b.id;
    return { ...buildInfo(b), diagnostics: MOCK_DIAGNOSTICS };
  },
  info: (p, ctx) => withBuild(p, ctx, (b) => buildInfo(b)),
  inspect: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    items: [
      { slot: 'Weapon 1', name: 'Mystery Sceptre', base: 'Mystery Sceptre', status: 'unresolved' },
      { slot: 'Helmet', name: 'Doom Crown', base: 'Hubris Circlet', status: 'resolved' },
    ],
    runes: [{ slot: 'Helmet', index: 0, name: 'Greater Iron Rune', status: 'resolved' }],
    gems: [{ group: 8, id: 'Metadata/Items/Gems/SkillGemInfernalLegionSupportThree', name: 'Infernal Legion', status: 'resolved' }],
    tree: { version: '0_5', allocated: 128, ws1: 4, ws2: 3, unknown: [99999] },
    config: [{ var: 'enemyIsBoss', value: 'Pinnacle', status: 'resolved' }],
    diagnostics: [MOCK_DIAGNOSTICS[1]],
  })),
  groups: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    groups: [
      { index: 1, label: 'Raise Spectre', slot: 'Body Armour', enabled: true, includeInFullDPS: true, gems: ['Raise Spectre', 'Infernal Legion'], main: false },
      { index: 8, label: 'Contagion', slot: 'Gloves', enabled: true, includeInFullDPS: true, gems: ['Contagion'], main: true },
    ],
  })),
  builds: (_p, ctx) => ({ builds: [...ctx.state.builds.values()].map((b) => ({ build_id: b.id, snapshot_id: b.snapshot_id, name: b.name })) }),
  drop: (p, ctx) => {
    if (!ctx.state.builds.delete(p.build)) return { error: { code: 'not_found', message: `no build ${p.build}` } };
    return { dropped: p.build };
  },
  selftest: () => ({
    passed: 2, failed: 0, platform: { os: 'linux', arch: 'x86_64', target: 'x86_64-unknown-linux-gnu' },
    checks: [{ name: 'format sniffing', ok: true, detail: 'xml/json/code' }, { name: 'loopback round trip', ok: true }],
  }),
  cancel: () => ({ ok: true }),
};

// @spec CAP-11#7.2, CAP-11#9
function withBuild(p, ctx, fn) {
  const id = p.build ?? ctx.state.last;
  const b = ctx.state.builds.get(id);
  if (!b) return id ? { error: { code: 'not_found', message: `no build ${id}` } } : { error: { code: 'no_build', message: 'no build loaded' } };
  return fn(b);
}

const MIME = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.json': 'application/json' };

/**
 * Start the mock. Options: token, features[], capabilities{} (patched into the capabilities result),
 * handlers{method: (params, ctx) => result | {error} | Promise}, staticDir, report (object served at
 * /report.json), fixtures ([{id, label, format, content}] served at /fixtures and /fixtures/<id>), port.
 */
// @spec CAP-11#7.1, CAP-11#7.2
export async function startMockServer(opts = {}) {
  const token = opts.token ?? crypto.randomBytes(16).toString('hex');
  const state = defaultState();
  const handlers = { ...DEFAULT_HANDLERS, ...(opts.handlers ?? {}) };
  const sockets = new Set();

  // @spec CAP-11#5.2, CAP-11#9
  async function dispatch(msg, transport, notify) {
    state.calls.push({ transport, method: msg?.method, params: msg?.params });
    if (!msg || typeof msg !== 'object' || typeof msg.method !== 'string') {
      return { id: msg?.id ?? null, error: { code: 'parse', message: 'bad request' } };
    }
    const h = handlers[msg.method];
    const base = { id: msg.id };
    if (msg.jsonrpc === '2.0') base.jsonrpc = '2.0';
    if (!h) return { ...base, error: { code: 'no_method', message: `unknown method ${msg.method}` } };
    try {
      const out = await h(msg.params ?? {}, { state, transport, notify, opts, id: msg.id });
      if (out && out.error) return { ...base, error: out.error };
      const result = out && typeof out === 'object' && !Array.isArray(out) && !('schema' in out) ? { schema: 'pob2/1', ...out } : out;
      return { ...base, result, ms: 0.1 };
    } catch (e) {
      return { ...base, error: { code: 'engine', message: String(e?.message ?? e) } };
    }
  }

  const authed = (req) => req.headers.authorization === `Bearer ${token}`;
  const loopbackHost = (req) => /^(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/.test(req.headers.host ?? '');

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const send = (status, body, type = 'application/json') => {
      res.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' });
      res.end(typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body));
    };
    if (!loopbackHost(req)) return send(403, { error: { code: 'unauthorized', message: 'host rejected' } });
    if (url.pathname === '/rpc' && req.method === 'POST') {
      if (!authed(req)) return send(401, { error: { code: 'unauthorized', message: 'missing or wrong token' } });
      const chunks = [];
      for await (const c of req) chunks.push(c);
      let body;
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch {
        return send(200, { id: null, error: { code: 'parse', message: 'invalid JSON' } });
      }
      const noop = () => {};
      const out = Array.isArray(body) ? await Promise.all(body.map((m) => dispatch(m, 'loopback-http', noop))) : await dispatch(body, 'loopback-http', noop);
      return send(200, out);
    }
    if (url.pathname === '/report.json' || url.pathname === '/fixtures' || url.pathname.startsWith('/fixtures/')) {
      if (!authed(req)) return send(401, { error: { code: 'unauthorized', message: 'missing or wrong token' } });
      if (url.pathname === '/report.json') return opts.report ? send(200, opts.report) : send(404, { error: 'no report' });
      if (!opts.fixtures) return send(404, { error: 'no corpus' });
      if (url.pathname === '/fixtures') return send(200, { entries: opts.fixtures.map(({ content, ...e }) => e) });
      const id = decodeURIComponent(url.pathname.slice('/fixtures/'.length));
      const f = opts.fixtures.find((x) => x.id === id);
      return f ? send(200, f.content, 'text/plain; charset=utf-8') : send(404, { error: 'no fixture' });
    }
    if (opts.staticDir && req.method === 'GET') {
      const rel = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
      const file = path.resolve(opts.staticDir, rel);
      if (file.startsWith(path.resolve(opts.staticDir)) && fs.existsSync(file) && fs.statSync(file).isFile()) {
        return send(200, fs.readFileSync(file), MIME[path.extname(file)] ?? 'application/octet-stream');
      }
    }
    return send(404, { error: 'not found' });
  });

  server.on('upgrade', (req, socket) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const reject = (status, text) => { socket.end(`HTTP/1.1 ${status} ${text}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`); };
    if (url.pathname !== '/ws') return reject(404, 'Not Found');
    if (!loopbackHost(req)) return reject(403, 'Forbidden');
    if (url.searchParams.get('token') !== token) return reject(401, 'Unauthorized');
    const key = req.headers['sec-websocket-key'];
    const accept = crypto.createHash('sha1').update(key + WS_GUID).digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    sockets.add(socket);
    let buf = Buffer.alloc(0);
    let partial = [];
    const write = (obj) => { if (!socket.destroyed) socket.write(frame(JSON.stringify(obj))); };
    const notify = (method, params) => write({ method, params });
    const conn = { notify, write, socket };
    opts.onConnection?.(conn);
    socket.on('data', async (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      const { frames, rest } = parseFrames(buf);
      buf = rest;
      for (const f of frames) {
        if (f.op === 0x8) { try { socket.end(Buffer.from([0x88, 0])); } catch { /* closed */ } return; }
        if (f.op === 0x9) { socket.write(Buffer.concat([Buffer.from([0x8a, f.data.length]), f.data])); continue; }
        if (f.op === 0x1 || f.op === 0x0) {
          partial.push(f.data);
          if (!f.fin) continue;
          const text = Buffer.concat(partial).toString('utf8');
          partial = [];
          let msg;
          try { msg = JSON.parse(text); } catch { write({ id: null, error: { code: 'parse', message: 'invalid JSON' } }); continue; }
          if (Array.isArray(msg)) Promise.all(msg.map((m) => dispatch(m, 'loopback-ws', notify))).then(write);
          else dispatch(msg, 'loopback-ws', notify).then(write);
        }
      }
    });
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => sockets.delete(socket));
  });

  await new Promise((resolve) => server.listen(opts.port ?? 0, '127.0.0.1', resolve));
  const { port } = server.address();
  const url = `http://127.0.0.1:${port}`;
  return {
    url, token, port, state,
    /** Abruptly drop every WebSocket (simulates the server exiting). */
    killSockets() { for (const s of sockets) s.destroy(); sockets.clear(); },
    close() {
      for (const s of sockets) s.destroy();
      return new Promise((resolve) => server.close(() => resolve()));
    },
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const arg = (name) => { const i = process.argv.indexOf(name); return i > 0 ? process.argv[i + 1] : undefined; };
  const reportPath = arg('--report');
  const fixtureDir = arg('--corpus');
  const fixtures = fixtureDir ? fs.readdirSync(fixtureDir).filter((f) => /\.(json|xml|txt)$/.test(f)).map((f) => ({
    id: f, label: f, format: f.endsWith('.xml') ? 'xml' : f.endsWith('.json') ? 'json' : 'code',
    content: fs.readFileSync(path.join(fixtureDir, f), 'utf8'),
  })) : undefined;
  const srv = await startMockServer({
    staticDir: arg('--static'), port: Number(arg('--port') ?? 0), token: arg('--token'),
    features: (arg('--features') ?? '').split(',').filter(Boolean),
    report: reportPath ? JSON.parse(fs.readFileSync(reportPath, 'utf8')) : undefined,
    fixtures,
  });
  process.stderr.write(JSON.stringify({ ready: true, transport: 'loopback-http', token: srv.token, url: `${srv.url}/#token=${srv.token}` }) + '\n');
}
