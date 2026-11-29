// @pob2/sdk — zero-dependency ESM client for the pob2 loopback HTTP/WebSocket JSON-RPC server.
// Contract: docs/specs/CAP-11-agent-interfaces-lib-cli-server.md §5 (SDK), §7 (server), §9 (errors).
// Types: ./index.d.ts. Runs unchanged in browsers and Node >= 22 (global fetch + WebSocket).

export const SDK_VERSION = '0.0.1';
/** Wire schema major this SDK speaks (CAP-11 §5.2). */
export const SDK_SCHEMA = 'pob2/1';
/** RPC protocol major this SDK speaks (CAP-11 §5.2). */
export const SDK_PROTOCOL = 'pob2-rpc/1';
/** CAP-12 §12 parity report schema the validator accepts. */
export const PARITY_SCHEMA = 'pob2-parity/1';

/** Optional features a server may advertise in `capabilities.features` (CAP-11 §5.2). */
export const KNOWN_FEATURES = Object.freeze([
  'breakdown', 'tree_layout', 'edit_session', 'hover_delta', 'heatmap',
  'nodepower', 'upgrade', 'subscribe', 'export', 'combo', 'optimize',
]);

/** Method → feature that must be advertised before the SDK will send it. */
export const METHOD_FEATURES = Object.freeze({
  breakdown: 'breakdown',
  breakdown_tree: 'breakdown',
  tree_layout: 'tree_layout',
  tree_state: 'tree_layout',
  node_detail: 'tree_layout',
  hover_delta: 'hover_delta',
  heatmap: 'heatmap',
  nodepower: 'nodepower',
  upgrade: 'upgrade',
  subscribe: 'subscribe',
  export: 'export',
  session_open: 'edit_session',
  session_apply: 'edit_session',
  session_undo: 'edit_session',
  session_redo: 'edit_session',
  session_diff: 'edit_session',
  session_commit: 'edit_session',
  combo: 'combo',
  optimize: 'optimize',
});

/** Methods whose response publishes a new build Snapshot or session revision (CAP-11 §7.3). */
const MUTATIONS = new Set([
  'load', 'set_main', 'set_fulldps', 'set_config', 'allocate', 'deallocate',
  'session_open', 'session_apply', 'session_undo', 'session_redo', 'session_commit',
]);

/** Methods that are always callable, before and regardless of the handshake. */
const UNGATED = new Set(['capabilities', 'hello']);

const SUPERSEDED_LIMIT = 256;

/** Error raised for every failed call. `code` is a CAP-11 §9 code, or `transport` / `stale`. */
export class Pob2Error extends Error {
  // @spec CAP-11#9
  constructor(code, message, extra = {}) {
    super(message);
    this.name = 'Pob2Error';
    this.code = code;
    if (extra.data !== undefined) this.data = extra.data;
    if (extra.diagnostic !== undefined) this.diagnostic = extra.diagnostic;
    if (extra.status !== undefined) this.status = extra.status;
    if (extra.method !== undefined) this.method = extra.method;
    if (extra.id !== undefined) this.id = extra.id;
  }
  /** True when the SDK dropped a response for a superseded snapshot/revision (`sdk.stale_response`). */
  // @spec CAP-11#5.5
  get stale() { return this.code === 'stale'; }
}

/** Build a CAP-wide diagnostic record (docs/specs/README.md §5.3). */
// @spec README#5.3
export function makeDiagnostic(code, severity, subject, message, data) {
  const d = { code, severity, cap: 'CAP-11', subject, message };
  if (data !== undefined) d.data = data;
  return d;
}

/** Parse `"name/MAJOR"` (e.g. `pob2/1`) → `{name, major}` or null. */
// @spec CAP-11#5.2
export function parseVersionTag(tag) {
  if (typeof tag !== 'string') return null;
  const m = /^([A-Za-z0-9_.-]+)\/(\d+)(?:\.\d+)*$/.exec(tag);
  return m ? { name: m[1], major: Number(m[2]) } : null;
}

// @spec CAP-11#5.2
function sameMajor(tag, want) {
  const a = parseVersionTag(tag);
  const b = parseVersionTag(want);
  return !!a && !!b && a.name === b.name && a.major === b.major;
}

/**
 * Check a `capabilities` result against this SDK's schema/protocol majors.
 * Returns null when compatible, else a Pob2Error(code `version`) carrying `sdk.schema_mismatch`.
 */
// @spec CAP-11#5.2, README#5.3
export function checkCompatibility(caps) {
  const schemas = Array.isArray(caps?.schemas) ? caps.schemas
    : typeof caps?.schema === 'string' ? [caps.schema] : [];
  const protoOk = caps?.protocol === undefined || sameMajor(caps.protocol, SDK_PROTOCOL);
  const schemaOk = schemas.some((s) => sameMajor(s, SDK_SCHEMA));
  if (protoOk && schemaOk) return null;
  const message = `server speaks protocol ${caps?.protocol ?? '(none)'} / schemas [${schemas.join(', ') || 'none'}]; ` +
    `this SDK requires ${SDK_PROTOCOL} / ${SDK_SCHEMA}`;
  const data = {
    sdk: { version: SDK_VERSION, schema: SDK_SCHEMA, protocol: SDK_PROTOCOL },
    server: { version: caps?.version ?? null, schemas, protocol: caps?.protocol ?? null },
  };
  return new Pob2Error('version', message, {
    data,
    diagnostic: makeDiagnostic('sdk.schema_mismatch', 'error', 'capabilities', message, data),
  });
}

// @spec CAP-11#7.1
function trimSlash(s) { return s.endsWith('/') ? s.slice(0, -1) : s; }

// @spec CAP-11#7.1
function defaultBaseUrl() {
  const loc = globalThis.location;
  if (loc && typeof loc.origin === 'string' && /^https?:/.test(loc.origin)) return loc.origin;
  return 'http://127.0.0.1';
}

// @spec CAP-11#5.5, README#5.3
function transportError(message, extra = {}) {
  return new Pob2Error('transport', message, {
    ...extra,
    diagnostic: makeDiagnostic('cli.daemon_unreachable', 'error', 'transport', message),
  });
}

/**
 * Client for one pob2 engine. Transports: `http` (POST /rpc), `ws` (GET /ws) or `wasm` (in-memory).
 * Construct, then `await client.connect()` (performs the capabilities handshake).
 */
export class Pob2Client {
  // @spec CAP-11#5.1, CAP-11#5.4, CAP-11#7.1
  constructor(opts = {}) {
    this.baseUrl = trimSlash(opts.url ?? defaultBaseUrl());
    this.token = opts.token ?? null;
    this.transport = opts.transport ?? 'http';
    if (this.transport !== 'http' && this.transport !== 'ws' && this.transport !== 'wasm') {
      throw new Pob2Error('bad_args', `unknown transport ${this.transport}; expected http, ws or wasm`);
    }
    if (this.transport === 'wasm' && !(opts.wasm && typeof opts.wasm.call === 'function')) {
      throw new Pob2Error('bad_args', 'wasm transport needs opts.wasm with a call() method');
    }
    this._wasm = opts.wasm ?? null;
    this.timeoutMs = opts.timeoutMs ?? 30000;
    this.jsonrpc = !!opts.jsonrpc;
    this.dropStale = opts.dropStale !== false;
    this.autoConnect = opts.autoConnect !== false;
    this._fetch = opts.fetch ?? (globalThis.fetch ? globalThis.fetch.bind(globalThis) : null);
    this._WebSocket = opts.WebSocket ?? globalThis.WebSocket ?? null;
    this._nextId = 1;
    this._seq = 0;
    this._pending = new Map();
    this._identity = new Map();
    this._coalesce = new Map();
    this._listeners = new Map();
    this._layouts = new Map();
    this._layoutIndex = new Map();
    this._layoutInflight = new Map();
    this._layoutStore = opts.layoutStore ?? null;
    this._ws = null;
    this._wsOpening = null;
    this._connecting = null;
    /** Last accepted `capabilities` result, or null before the handshake. */
    this.caps = null;
  }

  // ---- events -------------------------------------------------------------

  /** Subscribe to `notification`, `progress`, `snapshot_changed`, `diagnostic` or `close`. Returns an unsubscribe fn. */
  // @spec CAP-11#5.3, CAP-11#5.5
  on(event, fn) {
    if (!this._listeners.has(event)) this._listeners.set(event, new Set());
    this._listeners.get(event).add(fn);
    return () => this._listeners.get(event)?.delete(fn);
  }

  // @spec CAP-11#5.3, CAP-11#5.5
  _emit(event, payload) {
    for (const fn of this._listeners.get(event) ?? []) {
      try { fn(payload); } catch { /* listener errors never break the client */ }
    }
  }

  // ---- connection ---------------------------------------------------------

  /** Open the transport and run the capabilities handshake. Idempotent. */
  // @spec CAP-11#5.2
  connect() {
    if (this.caps && (this.transport !== 'ws' || this._ws)) return Promise.resolve(this.caps);
    if (!this._connecting) {
      this._connecting = (async () => {
        if (this.transport === 'ws') await this._openWs();
        return this.capabilities();
      })().finally(() => { this._connecting = null; });
    }
    return this._connecting;
  }

  /** Close the WebSocket (if any) and reject in-flight requests. */
  // @spec CAP-11#5.5
  close() {
    const ws = this._ws;
    this._ws = null;
    if (ws) { try { ws.close(1000, 'client close'); } catch { /* already closed */ } }
    this._failAll(transportError('client closed the connection'));
  }

  // @spec CAP-11#5.2
  get connected() { return !!this.caps && (this.transport !== 'ws' || !!this._ws); }

  /** True when `capabilities.features` lists `feature`. */
  // @spec CAP-11#5.2
  hasFeature(feature) {
    return !!this.caps && Array.isArray(this.caps.features) && this.caps.features.includes(feature);
  }

  /** True when the handshake advertised `method` (and its feature, if gated). */
  // @spec CAP-11#5.2
  supports(method) {
    if (UNGATED.has(method)) return true;
    if (!this.caps) return false;
    return this._unavailable(method) === null;
  }

  // @spec CAP-11#5.2, CAP-11#9
  _unavailable(method) {
    const feature = METHOD_FEATURES[method];
    if (feature && !this.hasFeature(feature)) {
      return new Pob2Error('unsupported', `${method} needs feature "${feature}", which this server does not advertise`,
        { method, data: { method, feature } });
    }
    if (Array.isArray(this.caps?.methods) && !this.caps.methods.includes(method)) {
      return new Pob2Error('unsupported', `${method} is not in capabilities.methods`, { method, data: { method } });
    }
    return null;
  }

  // @spec CAP-11#7.1
  _wsUrl() {
    const u = new URL(this.baseUrl + '/ws');
    u.protocol = u.protocol === 'https:' ? 'wss:' : 'ws:';
    if (this.token) u.searchParams.set('token', this.token);
    return u.toString();
  }

  // @spec CAP-11#7.1, CAP-11#5.5
  _openWs() {
    if (this._ws) return Promise.resolve();
    if (this._wsOpening) return this._wsOpening;
    if (!this._WebSocket) return Promise.reject(transportError('no WebSocket implementation available'));
    this._wsOpening = new Promise((resolve, reject) => {
      let opened = false;
      let ws;
      try { ws = new this._WebSocket(this._wsUrl()); } catch (e) {
        reject(transportError(`WebSocket open failed: ${e?.message ?? e}`));
        return;
      }
      ws.onopen = () => { opened = true; this._ws = ws; resolve(); };
      ws.onmessage = (ev) => this._onWsMessage(typeof ev.data === 'string' ? ev.data : String(ev.data));
      ws.onerror = () => { if (!opened) reject(transportError('WebSocket connection failed (token rejected or server unreachable)')); };
      ws.onclose = (ev) => {
        if (!opened) { reject(transportError(`WebSocket closed during open (code ${ev?.code ?? '?'})`)); return; }
        if (this._ws === ws) this._ws = null;
        this._failAll(transportError(`connection lost (code ${ev?.code ?? '?'})`));
        this._emit('close', { code: ev?.code, reason: ev?.reason });
      };
    }).finally(() => { this._wsOpening = null; });
    return this._wsOpening;
  }

  // @spec CAP-11#5.5
  _failAll(err) {
    const pending = [...this._pending.values()];
    this._pending.clear();
    for (const p of pending) p.fail(err);
    if (pending.length) this._emit('diagnostic', err.diagnostic);
  }

  // @spec CAP-11#7.1
  _onWsMessage(text) {
    let msg;
    try { msg = JSON.parse(text); } catch { return; }
    for (const m of Array.isArray(msg) ? msg : [msg]) {
      if (m === null || typeof m !== 'object') continue;
      if (m.id === undefined || m.id === null) { this._onNotification(m); continue; }
      const p = this._pending.get(m.id);
      if (p) { this._pending.delete(m.id); p.settle(m); }
    }
  }

  // @spec CAP-11#5.3, CAP-11#5.5
  _onNotification(m) {
    const method = m.method ?? Object.keys(m)[0];
    const params = m.params ?? m[method] ?? {};
    this._emit('notification', { method, params });
    if (method === 'progress') {
      const p = params.id !== undefined ? this._pending.get(params.id) : undefined;
      if (p && p.onProgress) { try { p.onProgress(params); } catch { /* ignore */ } }
      this._emit('progress', params);
    } else if (method === 'snapshot_changed') {
      if (params.session == null && params.build_id != null && params.snapshot_id != null) {
        // Ordered after every request already issued: their differing answers are stale.
        this._observe('b:' + params.build_id, params.snapshot_id, this._seq + 0.5, true);
      }
      this._emit('snapshot_changed', params);
    }
  }

  // ---- stale-response tracking (CAP-11 §5.5) ------------------------------

  /**
   * Record that `value` (snapshot_id or revision) was observed for `key` by a request issued at `seq`.
   * Returns false when the observation is stale. Mutation responses are authoritative; a read is stale
   * when it returns a value already superseded, or a different value than a mutation issued after it.
   */
  // @spec CAP-11#5.5
  _observe(key, value, seq, authoritative) {
    const st = this._identity.get(key);
    if (!st) { this._identity.set(key, { current: value, seq, superseded: new Set() }); return true; }
    if (value === st.current) { if (seq > st.seq) st.seq = seq; return true; }
    if (seq < st.seq) return false;
    if (!authoritative && st.superseded.has(value)) return false;
    st.superseded.add(st.current);
    st.superseded.delete(value);
    if (st.superseded.size > SUPERSEDED_LIMIT) st.superseded.delete(st.superseded.values().next().value);
    st.current = value;
    st.seq = seq;
    return true;
  }

  // @spec CAP-11#5.5, CAP-11#5.2
  _isFresh(method, params, result, seq) {
    if (result === null || typeof result !== 'object') return true;
    const auth = MUTATIONS.has(method);
    // A session-scoped result carries the revision's snapshot_id: it is keyed by (session, revision) only and
    // never moves the build's committed Snapshot, except `session_commit`, which publishes it (CAP-13 §4).
    const sessionScoped = result.session != null && result.revision != null;
    let ok = true;
    if (result.build_id != null && result.snapshot_id != null && params?.snapshot_id == null && (!sessionScoped || method === 'session_commit')) {
      ok = this._observe('b:' + result.build_id, result.snapshot_id, seq, auth) && ok;
    }
    if (sessionScoped && params?.revision == null) {
      ok = this._observe('s:' + result.session, result.revision, seq, auth) && ok;
    }
    return ok;
  }

  /** Latest `snapshot_id` seen for a build, or undefined. */
  // @spec CAP-11#5.5
  latestSnapshot(buildId) { return this._identity.get('b:' + buildId)?.current; }

  /** Latest revision seen for an edit session, or undefined. */
  // @spec CAP-11#5.5
  latestRevision(session) { return this._identity.get('s:' + session)?.current; }

  // ---- core call path -----------------------------------------------------

  /**
   * Send one request. Options: `signal` (AbortSignal), `timeoutMs`, `onProgress`, `envelope`
   * (resolve with `{id, result, ms}` instead of the bare result).
   */
  // @spec CAP-11#5.2
  async call(method, params, opts = {}) {
    if (!UNGATED.has(method)) {
      if (!this.caps) {
        if (!this.autoConnect) throw new Pob2Error('version', 'call connect() before other methods');
        await this.connect();
      }
      const missing = this._unavailable(method);
      if (missing) throw missing;
    }
    return this._send(method, params, opts);
  }

  // @spec CAP-11#5.2
  _envelope(id, method, params) {
    const msg = { id, method, params: params ?? {} };
    if (this.jsonrpc) msg.jsonrpc = '2.0';
    return msg;
  }

  // @spec CAP-11#5.2, CAP-11#7.2, CAP-11#9
  _send(method, params, opts) {
    const id = this._nextId++;
    const seq = ++this._seq;
    const timeoutMs = opts.timeoutMs ?? this.timeoutMs;
    const msg = this._envelope(id, method, params);
    return new Promise((resolve, reject) => {
      let done = false;
      let timer = null;
      const ctl = new AbortController();
      const cleanup = () => {
        done = true;
        if (timer) clearTimeout(timer);
        if (opts.signal) opts.signal.removeEventListener('abort', onAbort);
      };
      const fail = (err) => { if (done) return; cleanup(); reject(err); };
      const settle = (resp) => {
        if (done) return;
        cleanup();
        try { resolve(this._accept(method, params, resp, seq, opts)); } catch (e) { reject(e); }
      };
      const cancelWith = (reason, message) => {
        if (done) return;
        this._pending.delete(id);
        ctl.abort();
        if (this.transport === 'ws' && this._ws && this.caps?.methods?.includes?.('cancel')) {
          try { this._ws.send(JSON.stringify(this._envelope(this._nextId++, 'cancel', { id }))); } catch { /* best effort */ }
        }
        fail(new Pob2Error('cancelled', message, { method, id, data: { reason } }));
      };
      const onAbort = () => (opts.signal?.reason === 'coalesced'
        ? cancelWith('coalesced', `${method} superseded by a newer coalesced request`)
        : cancelWith('aborted', `${method} aborted by caller`));
      if (opts.signal) {
        if (opts.signal.aborted) { onAbort(); return; }
        opts.signal.addEventListener('abort', onAbort, { once: true });
      }
      if (timeoutMs > 0 && Number.isFinite(timeoutMs)) {
        timer = setTimeout(() => cancelWith('timeout', `${method} timed out after ${timeoutMs} ms`), timeoutMs);
      }
      if (this.transport === 'ws') {
        if (!this._ws) { fail(transportError('WebSocket is not connected')); return; }
        this._pending.set(id, { settle, fail, onProgress: opts.onProgress });
        try { this._ws.send(JSON.stringify(msg)); } catch (e) {
          this._pending.delete(id);
          fail(transportError(`send failed: ${e?.message ?? e}`));
        }
      } else if (this.transport === 'wasm') {
        Promise.resolve()
          .then(() => this._wasm.call(msg))
          .then(
            (body) => settle(Array.isArray(body) ? (body.find((r) => r?.id === id) ?? body[0]) : body),
            (err) => fail(err instanceof Pob2Error ? err : transportError(`wasm call failed: ${err?.message ?? err}`)),
          );
      } else {
        this._postRpc(msg, ctl.signal).then(
          (body) => settle(Array.isArray(body) ? (body.find((r) => r?.id === id) ?? body[0]) : body),
          (err) => fail(err),
        );
      }
    });
  }

  // @spec CAP-11#7.1
  _headers(json) {
    const h = {};
    if (json) h['Content-Type'] = 'application/json';
    if (this.token) h.Authorization = `Bearer ${this.token}`;
    return h;
  }

  // @spec CAP-11#7.1, CAP-11#9
  async _postRpc(body, signal) {
    if (!this._fetch) throw transportError('no fetch implementation available');
    let res;
    try {
      res = await this._fetch(this.baseUrl + '/rpc', {
        method: 'POST', headers: this._headers(true), body: JSON.stringify(body), signal,
      });
    } catch (e) {
      if (signal?.aborted) throw new Pob2Error('cancelled', 'request aborted', { data: { reason: 'aborted' } });
      throw transportError(`POST /rpc failed: ${e?.message ?? e}`);
    }
    if (res.status === 401 || res.status === 403) {
      throw new Pob2Error('unauthorized', `server refused the request (HTTP ${res.status})`, { status: res.status });
    }
    if (res.status === 413) throw new Pob2Error('bad_args', 'request exceeds server limits (HTTP 413)', { status: 413 });
    if (!res.ok) throw transportError(`POST /rpc returned HTTP ${res.status}`, { status: res.status });
    try { return await res.json(); } catch {
      throw new Pob2Error('parse', 'server response is not valid JSON');
    }
  }

  // @spec CAP-11#5.2, CAP-11#5.5, CAP-11#9
  _accept(method, params, resp, seq, opts) {
    if (!resp || typeof resp !== 'object') throw new Pob2Error('parse', `malformed response to ${method}`);
    if (resp.error) {
      const e = resp.error;
      throw new Pob2Error(e.code ?? 'engine', e.message ?? String(e.code ?? 'error'), { data: e.data, method, id: resp.id });
    }
    const result = resp.result;
    if (result && typeof result === 'object' && typeof result.schema === 'string' && !sameMajor(result.schema, SDK_SCHEMA)) {
      const message = `${method} result carries schema ${result.schema}; this SDK requires ${SDK_SCHEMA}`;
      const diagnostic = makeDiagnostic('sdk.schema_mismatch', 'error', method, message);
      this._emit('diagnostic', diagnostic);
      throw new Pob2Error('version', message, { method, diagnostic });
    }
    if (this.dropStale && !this._isFresh(method, params, result, seq)) throw this._staleError(method, result);
    return opts.envelope ? { id: resp.id, result, ms: resp.ms } : result;
  }

  /** `stale` error carrying `sdk.stale_response` (also emitted as a `diagnostic` event). */
  // @spec CAP-11#5.5, README#5.3
  _staleError(method, result) {
    const message = `dropped ${method} response for superseded snapshot/revision`;
    const diagnostic = makeDiagnostic('sdk.stale_response', 'info', method, message, {
      build_id: result.build_id, snapshot_id: result.snapshot_id, session: result.session, revision: result.revision,
    });
    this._emit('diagnostic', diagnostic);
    return new Pob2Error('stale', message, { method, diagnostic, data: diagnostic.data });
  }

  /**
   * Drop an M3 read answered for a revision (or Snapshot) other than the latest this client has seen, even when the
   * request named its `revision` explicitly: hover and sweep answers for an older revision are never shown (CAP-13 §6.3).
   */
  // @spec CAP-11#5.5, CAP-13#6.3
  _dropSuperseded(method, result) {
    if (!this.dropStale || result === null || typeof result !== 'object') return result;
    let current;
    let got;
    if (result.session != null && result.revision != null) { current = this.latestRevision(result.session); got = result.revision; }
    else if (result.build_id != null && result.snapshot_id != null) { current = this.latestSnapshot(result.build_id); got = result.snapshot_id; }
    if (current !== undefined && got !== undefined && current !== got) throw this._staleError(method, result);
    return result;
  }

  /** `call` + {@link _dropSuperseded} (on `result` of an `envelope` answer). */
  // @spec CAP-11#5.5, CAP-13#6.3
  async _m3Call(method, params, opts = {}) {
    const r = await this.call(method, params, opts);
    if (opts.envelope) { this._dropSuperseded(method, r?.result); return r; }
    return this._dropSuperseded(method, r);
  }

  /**
   * Sweep call (`nodepower` / `heatmap` / `upgrade`): with `opts.onProgress` on the WebSocket transport the request sets
   * `stream: true` so the server emits `progress {id, done, total, partial_rows?}`; the final result is identical either way.
   */
  // @spec CAP-11#5.3, CAP-13#6.3
  _sweep(method, params, opts = {}) {
    const p = {};
    for (const [k, v] of Object.entries(params ?? {})) if (v !== undefined && v !== null) p[k] = v;
    if (opts.onProgress && this.transport === 'ws' && p.stream === undefined) p.stream = true;
    return this._m3Call(method, p, opts);
  }

  /**
   * Send several requests as one JSON array (CAP-11 §5.2 batches). Resolves with one
   * `{method, result}` or `{method, error}` per call, in input order.
   */
  // @spec CAP-11#5.2
  async batch(calls, opts = {}) {
    if (!this.caps && this.autoConnect) await this.connect();
    const out = calls.map((c) => ({ method: c.method }));
    const items = [];
    calls.forEach((c, i) => {
      if (!UNGATED.has(c.method)) {
        const missing = this._unavailable(c.method);
        if (missing) { out[i].error = missing; return; }
      }
      items.push({ i, id: this._nextId++, seq: ++this._seq, c });
    });
    if (!items.length) return out;
    const body = items.map((it) => this._envelope(it.id, it.c.method, it.c.params));
    const settleOne = (it, resp) => {
      try { out[it.i].result = this._accept(it.c.method, it.c.params, resp, it.seq, {}); } catch (e) { out[it.i].error = e; }
    };
    if (this.transport === 'ws') {
      if (!this._ws) throw transportError('WebSocket is not connected');
      const timeoutMs = opts.timeoutMs ?? this.timeoutMs;
      await new Promise((resolve) => {
        let left = items.length;
        const timer = timeoutMs > 0 ? setTimeout(() => {
          for (const it of items) {
            if (this._pending.delete(it.id)) {
              out[it.i].error = new Pob2Error('cancelled', `${it.c.method} timed out`, { data: { reason: 'timeout' } });
              if (--left === 0) resolve();
            }
          }
        }, timeoutMs) : null;
        const finish = () => { if (--left === 0) { if (timer) clearTimeout(timer); resolve(); } };
        for (const it of items) {
          this._pending.set(it.id, {
            settle: (resp) => { settleOne(it, resp); finish(); },
            fail: (err) => { out[it.i].error = err; finish(); },
          });
        }
        this._ws.send(JSON.stringify(body));
      });
    } else if (this.transport === 'wasm') {
      const resps = await this._wasm.call(body);
      const byId = new Map((Array.isArray(resps) ? resps : [resps]).map((r) => [r?.id, r]));
      for (const it of items) {
        const r = byId.get(it.id);
        if (r) settleOne(it, r);
        else out[it.i].error = new Pob2Error('parse', `batch response missing id ${it.id}`);
      }
    } else {
      const resps = await this._postRpc(body, opts.signal);
      const byId = new Map((Array.isArray(resps) ? resps : [resps]).map((r) => [r?.id, r]));
      for (const it of items) {
        const r = byId.get(it.id);
        if (r) settleOne(it, r);
        else out[it.i].error = new Pob2Error('parse', `batch response missing id ${it.id}`);
      }
    }
    return out;
  }

  /**
   * GET a same-origin JSON asset (e.g. `/report.json`, `/fixtures`) with the session token.
   * Resolves null on 404; this is not an RPC method and carries no game data.
   */
  // @spec CAP-11#7.1
  async getJson(path, opts = {}) {
    const text = await this.getText(path, opts);
    if (text === null) return null;
    try { return JSON.parse(text); } catch {
      throw new Pob2Error('parse', `${path} is not valid JSON`);
    }
  }

  /** GET a same-origin text asset with the session token; null on 404. */
  // @spec CAP-11#7.1
  async getText(path, opts = {}) {
    if (!this._fetch) throw transportError('no fetch implementation available');
    let res;
    try {
      res = await this._fetch(this.baseUrl + (path.startsWith('/') ? path : '/' + path), {
        method: 'GET', headers: this._headers(false), signal: opts.signal,
      });
    } catch (e) {
      throw transportError(`GET ${path} failed: ${e?.message ?? e}`);
    }
    if (res.status === 404) return null;
    if (res.status === 401 || res.status === 403) {
      throw new Pob2Error('unauthorized', `server refused GET ${path} (HTTP ${res.status})`, { status: res.status });
    }
    if (!res.ok) throw transportError(`GET ${path} returned HTTP ${res.status}`, { status: res.status });
    return res.text();
  }

  // ---- Phase 0 methods ----------------------------------------------------

  /** Capabilities handshake (alias `hello`). Rejects a major mismatch with `sdk.schema_mismatch`. */
  // @spec CAP-11#5.2
  async capabilities(opts = {}) {
    const caps = await this._send('capabilities', {}, opts);
    const err = checkCompatibility(caps);
    if (err) {
      this.caps = null;
      err.data.capabilities = caps;
      this._emit('diagnostic', err.diagnostic);
      throw err;
    }
    this.caps = caps;
    return caps;
  }

  // @spec CAP-11#5.2
  hello(opts) { return this.capabilities(opts); }
  // @spec CAP-11#7.2
  ping(opts) { return this.call('ping', {}, opts); }

  /** Import a build: exactly one of `xml`, `code` or `json` (string), plus optional `name`. */
  // @spec CAP-11#7.2
  load(input, opts) {
    const members = ['xml', 'code', 'json', ...(this.loadFormats().includes('build') ? ['build'] : [])];
    const keys = members.filter((k) => input?.[k] !== undefined && input[k] !== null);
    if (keys.length !== 1) {
      return Promise.reject(new Pob2Error('bad_args', members.length > 3 ? `load needs exactly one of ${members.join(', ')}` : 'load needs exactly one of xml, code or json'));
    }
    const params = { [keys[0]]: input[keys[0]] };
    if (input.name !== undefined) params.name = input.name;
    return this.call('load', params, opts);
  }

  // @spec CAP-11#7.2
  info(build, opts) { return this.call('info', buildParams(build), opts); }
  // @spec CAP-11#7.2
  inspect(build, opts) { return this.call('inspect', buildParams(build), opts); }
  /** `groups` of `build`; a params object (`{build?, session?, revision?}`) reads an edit-session revision. */
  // @spec CAP-11#7.2, CAP-11#7.3
  groups(build, opts) { return this.call('groups', isPlainObject(build) ? { ...build } : buildParams(build), opts); }
  // @spec CAP-11#7.2
  builds(opts) { return this.call('builds', {}, opts); }

  // @spec CAP-11#7.2
  async drop(build, opts) {
    const r = await this.call('drop', { build }, opts);
    this._identity.delete('b:' + build);
    return r;
  }

  // @spec CAP-11#7.2
  selftest(opts) { return this.call('selftest', {}, opts); }

  // ---- later-phase methods (gated on capabilities.methods / features) -----

  /**
   * CAP-11 §6.4 summary of `build` (default: the server's last build). `params` adds v0 flags
   * (`main`, `fulldps`, `config`, `preset`, `fields`). A params object as the first argument is accepted.
   */
  // @spec CAP-11#6.4, CAP-11#7.2
  summary(build, params, opts) {
    const a = buildArgs(build, params, opts);
    return this.call('summary', a.params, a.opts);
  }
  /**
   * `evaluate`: a summary with per-query overrides (`preset`, `config`, `main`, `fulldps`, `overrides`)
   * that never mutates the build (CAP-10 §6.7). `build` (string) may be given as the second argument;
   * an object there is taken as the call options.
   */
  // @spec CAP-11#7.2, CAP-11#6.4, CAP-10#6.7
  evaluate(params = {}, build, opts) {
    const a = withBuildArg(params, build, opts);
    return this.call('evaluate', a.params, a.opts);
  }
  /**
   * `set_main`: choose the main socket group (1-based index or gem/label substring) of `build`
   * (default: the last build). A params object (`{group, build?}`) as the first argument is accepted.
   */
  // @spec CAP-11#7.2
  setMain(group, build, opts) {
    if (group !== null && typeof group === 'object' && !Array.isArray(group)) return this.call('set_main', group, build);
    if (group === undefined || group === null || group === '') {
      return Promise.reject(new Pob2Error('bad_args', 'setMain needs a group index or label', { method: 'set_main' }));
    }
    const a = withBuildArg({ group }, build, opts);
    return this.call('set_main', a.params, a.opts);
  }
  /**
   * `set_fulldps`: choose the socket groups counted in Full DPS — an array of 1-based group indices,
   * `"all"` or `"none"` — on `build` (default: the last build). Publishes a new Snapshot.
   * A params object (`{groups, build?}`) as the first argument is accepted.
   */
  // @spec CAP-11#7.2, CAP-11#5.3
  setFullDps(groups, build, opts) {
    if (isPlainObject(groups)) return this.call('set_fulldps', groups, build);
    const bad = checkFullDpsGroups(groups, 'set_fulldps');
    if (bad) return Promise.reject(bad);
    const a = withBuildArg({ groups: Array.isArray(groups) ? [...groups] : groups }, build, opts);
    return this.call('set_fulldps', a.params, a.opts);
  }
  /** Older spelling of {@link setFullDps}; takes the params object (`{groups, build?}`). */
  // @spec CAP-11#7.2
  setFulldps(params, opts) { return isPlainObject(params) ? this.call('set_fulldps', params, opts) : this.setFullDps(params, undefined, opts); }
  // @spec CAP-11#7.2
  setConfig(params, opts) { return this.call('set_config', params, opts); }
  /**
   * `whatif`: CAP-09 DeltaResult (+ `scorecard`, `red_flags`) of `edits` (a non-empty Edit list) on the build or a
   * session revision, without committing. `opts` carries wire params (`build`, `session`, `revision`, `stats`, `fulldps`,
   * …) next to the call options. A params object (`{edits | add | remove, …}`) as the first argument is accepted.
   */
  // @spec CAP-11#7.2, CAP-09#5
  whatif(edits, opts = {}) {
    if (isPlainObject(edits)) return this._m3Call('whatif', { ...edits }, opts);
    const bad = checkEdits(edits, 'whatif');
    if (bad) return Promise.reject(bad);
    const { params, call } = splitCallOpts(opts);
    return this._m3Call('whatif', { ...params, edits: [...edits] }, call);
  }
  /**
   * `nodepower` (feature `nodepower`): CAP-09 SweepResult for `spec` (`stat`, `max_depth`, `per_point`, `allocated`,
   * `limit`, `path`, filters, …). `opts.onProgress` streams `progress` (WebSocket); `opts.signal` cancels.
   */
  // @spec CAP-11#7.2, CAP-11#5.3, CAP-09#5
  nodepower(spec = {}, opts = {}) {
    const bad = checkSweepSpec(spec, 'nodepower');
    return bad ? Promise.reject(bad) : this._sweep('nodepower', spec, opts);
  }
  /**
   * `allocate`: allocate passive nodes `ids` (array of pack node ids, or one id) on the committed build.
   * `params` is a build id string or `{build?, …}`. A params object (`{ids, build?}`) as the first argument is accepted.
   */
  // @spec CAP-11#7.2
  allocate(ids, params, opts) { return this._allocCall('allocate', ids, params, opts); }
  /** `deallocate`: the inverse of {@link allocate}, same arguments. */
  // @spec CAP-11#7.2
  deallocate(ids, params, opts) { return this._allocCall('deallocate', ids, params, opts); }
  // @spec CAP-11#7.2, CAP-11#9
  _allocCall(method, ids, params, opts) {
    if (isPlainObject(ids)) return this.call(method, ids, params);
    const list = Array.isArray(ids) ? ids : [ids];
    if (!list.length || !list.every(isNodeId)) {
      return Promise.reject(new Pob2Error('bad_args', `${method} needs a non-empty list of node ids`, { method, data: { ids } }));
    }
    const p = typeof params === 'string' ? { build: params } : { ...(params ?? {}) };
    return this.call(method, { ...p, ids: [...list] }, opts);
  }
  /**
   * `search` for `query` (CAP-11 §8); `opts` carries `in` (nodes | gems | items | uniques | bases | mods | runes | config),
   * `limit`, `build` next to the call options. Hits carry `match_spans`. A params object (`{query, …}`) is accepted.
   */
  // @spec CAP-11#7.2, CAP-11#8
  search(query, opts = {}) {
    if (isPlainObject(query)) return this.call('search', { ...query }, opts);
    if (typeof query !== 'string' || !query.trim()) {
      return Promise.reject(new Pob2Error('bad_args', 'search needs a non-empty query string', { method: 'search', data: { query: query ?? null } }));
    }
    const { params, call } = splitCallOpts(opts);
    if (params.limit !== undefined && !(Number.isInteger(params.limit) && params.limit >= 1)) {
      return Promise.reject(new Pob2Error('bad_args', `search: limit must be an integer >= 1, got ${JSON.stringify(params.limit)}`, { method: 'search', data: { limit: params.limit } }));
    }
    return this.call('search', { ...params, query }, call);
  }
  /**
   * `encyclopedia` (Phase 9, ungated, pack-free): offline PoE2 0.5.5 mechanics lookup. A string is a ranked
   * search; a params object takes exactly one of `query`, `topic` (one entry, `not_found` with `suggestions`)
   * or `check_trap` (PoE1-trap check: `traps`, `ok`), plus the search filters `status`
   * (live | redesigned | 1.0 | poe1-only | unconfirmed), `category` and `limit` (0 = all, default 20).
   */
  // @spec CAP-11#7.2
  encyclopedia(query, opts = {}) {
    const p = isPlainObject(query) ? { ...query } : { query };
    const fail = (message, data) => Promise.reject(new Pob2Error('bad_args', message, { method: 'encyclopedia', data }));
    for (const k of ['query', 'topic', 'check_trap', 'status', 'category']) {
      if (p[k] === undefined || p[k] === null) { delete p[k]; continue; }
      if (typeof p[k] !== 'string' || !p[k].trim()) return fail(`encyclopedia: ${k} must be a non-empty string`, { [k]: p[k] });
    }
    const modes = ['query', 'topic', 'check_trap'].filter((k) => k in p);
    if (modes.length > 1) return fail(`encyclopedia takes one of query, topic or check_trap, got ${modes.join(', ')}`, { modes });
    if (!modes.length && !('status' in p) && !('category' in p)) return fail('encyclopedia needs query, topic, check_trap, status or category', {});
    const norm = (x) => x.toLowerCase().replace(/[^a-z0-9]/g, '');
    if (p.status !== undefined && !ENCYCLOPEDIA_STATUSES.some((x) => norm(x) === norm(p.status))) {
      return fail(`encyclopedia: status must be one of ${ENCYCLOPEDIA_STATUSES.join(', ')}, got ${JSON.stringify(p.status)}`, { status: p.status });
    }
    if (p.limit !== undefined && !(Number.isInteger(p.limit) && p.limit >= 0)) {
      return fail(`encyclopedia: limit must be an integer >= 0, got ${JSON.stringify(p.limit)}`, { limit: p.limit });
    }
    return this.call('encyclopedia', p, opts);
  }
  /** `encyclopedia` `check_trap`: does `text` rely on a PoE1 rule, a known false claim or a PoE1-only mechanic? */
  // @spec CAP-11#7.2
  checkTrap(text, opts) {
    if (typeof text !== 'string' || !text.trim()) {
      return Promise.reject(new Pob2Error('bad_args', 'checkTrap needs a non-empty term or statement', { method: 'encyclopedia', data: { check_trap: text ?? null } }));
    }
    return this.encyclopedia({ check_trap: text }, opts);
  }
  /**
   * `realism` (Phase 10, CAP-08 §6.11): deterministic PoE2-Native Realism Layer — 4-Profile Survival Matrix,
   * Sustained Resource Economy & verified 0.5.5 Remnants, Hit Geometry & Cumulative Ailments, and Realism Red Flags.
   * Accepts `(params?, opts?)` or `(build, params?, opts?)`.
   */
  // @spec CAP-08#6.11, CAP-11#7.2
  realism(build, params, opts) {
    const a = buildArgs(build, params, opts);
    const p = a.params;
    const fail = (message, data) => Promise.reject(new Pob2Error('bad_args', message, { method: 'realism', data }));
    if (p.scenario !== undefined && p.scenario !== null && !REALISM_SCENARIOS.includes(p.scenario)) {
      return fail(`realism: scenario must be one of ${REALISM_SCENARIOS.join(', ')}, got ${JSON.stringify(p.scenario)}`, { scenario: p.scenario });
    }
    if (p.pack_size !== undefined && p.pack_size !== null && !(Number.isInteger(p.pack_size) && p.pack_size >= 1)) {
      return fail(`realism: pack_size must be an integer >= 1, got ${JSON.stringify(p.pack_size)}`, { pack_size: p.pack_size });
    }
    if (p.slam_interval !== undefined && p.slam_interval !== null && !(typeof p.slam_interval === 'number' && Number.isFinite(p.slam_interval) && p.slam_interval > 0)) {
      return fail(`realism: slam_interval must be a positive finite number, got ${JSON.stringify(p.slam_interval)}`, { slam_interval: p.slam_interval });
    }
    if (p.slam_raw !== undefined && p.slam_raw !== null && !(typeof p.slam_raw === 'number' && Number.isFinite(p.slam_raw) && p.slam_raw > 0)) {
      return fail(`realism: slam_raw must be a positive finite number, got ${JSON.stringify(p.slam_raw)}`, { slam_raw: p.slam_raw });
    }
    return this.call('realism', p, a.opts);
  }
  /**
   * `combo` (feature `combo`, CAP-08 §6.10): Auto-Combo Producer → Consumer graph and APL timeline
   * returning SustainedRotationDPS, BurstWindowDPS, and per-skill Direct vs Enabled DPS attribution.
   * Accepts `(params?, opts?)` or `(build, params?, opts?)`.
   */
  // @spec CAP-08#6.10, CAP-11#7.2
  combo(build, params, opts) {
    const a = buildArgs(build, params, opts);
    if (a.params.apl !== undefined && a.params.apl !== null && typeof a.params.apl !== 'string' && !Array.isArray(a.params.apl)) {
      return Promise.reject(new Pob2Error('bad_args', 'combo: apl must be a DSL string or AplRule[]', { method: 'combo', data: { apl: a.params.apl } }));
    }
    return this.call('combo', a.params, a.opts);
  }
  /**
   * `optimize` (feature `optimize`, CAP-09 §14): support-gem links optimizer (`kind: "links"`) or
   * K-point passive respec optimizer (`kind: "respec"`), returning CAP-09 edits, deltas, and red flags.
   */
  // @spec CAP-09#14, CAP-11#7.2
  optimize(params = {}, opts) {
    if (!isPlainObject(params)) {
      return Promise.reject(new Pob2Error('bad_args', 'optimize needs a params object', { method: 'optimize', data: { params } }));
    }
    const p = {};
    for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== null) p[k] = v;
    if (p.points !== undefined && !(Number.isInteger(p.points) && p.points >= 1)) {
      return Promise.reject(new Pob2Error('bad_args', `optimize: points must be an integer >= 1, got ${JSON.stringify(p.points)}`, { method: 'optimize', data: { points: p.points } }));
    }
    if (p.budget !== undefined && !(Number.isInteger(p.budget) && p.budget >= 1)) {
      return Promise.reject(new Pob2Error('bad_args', `optimize: budget must be an integer >= 1, got ${JSON.stringify(p.budget)}`, { method: 'optimize', data: { budget: p.budget } }));
    }
    if (p.limit !== undefined && !(Number.isInteger(p.limit) && p.limit >= 1)) {
      return Promise.reject(new Pob2Error('bad_args', `optimize: limit must be an integer >= 1, got ${JSON.stringify(p.limit)}`, { method: 'optimize', data: { limit: p.limit } }));
    }
    return this.call('optimize', p, opts);
  }
  // @spec CAP-11#7.2
  export(params = {}, opts) { return this.call('export', params, opts); }
  /**
   * `export` (feature `export`): the PoB2 XML (`format: "xml"`, default) or share code (`format: "code"`) of
   * the committed build, or of an edit-session revision (`session`, optional `revision`) without committing.
   */
  // @spec CAP-11#7.2, CAP-13#6.4
  exportBuild(params = {}, opts) {
    const p = {};
    for (const [k, v] of Object.entries(params ?? {})) if (v !== undefined && v !== null) p[k] = v;
    const formats = this.exportFormats();
    const allowed = formats.length ? formats : ['xml', 'code'];
    if (p.format !== undefined && !allowed.includes(p.format)) {
      return Promise.reject(new Pob2Error('bad_args', `export format must be one of ${allowed.map((f) => JSON.stringify(f)).join(', ')}, got ${JSON.stringify(p.format)}`, { method: 'export', data: { format: p.format, formats: allowed } }));
    }
    if (p.revision !== undefined && p.session === undefined) {
      return Promise.reject(new Pob2Error('bad_args', 'export: revision needs a session', { method: 'export', data: { revision: p.revision } }));
    }
    return this.call('export', p, opts);
  }
  /**
   * Export formats the server advertises: `capabilities.export_formats` when present (e.g. `["xml", "code", "json",
   * "build"]` once GGG JSON / `.build` export lands), otherwise `["xml", "code"]` when feature `export` is advertised.
   */
  // @spec CAP-13#6.7, CAP-11#5.2, CAP-11#7.2
  exportFormats() {
    const f = this.caps?.export_formats;
    if (Array.isArray(f) && f.length) return f.filter((x) => typeof x === 'string');
    return this.hasFeature('export') ? ['xml', 'code'] : [];
  }
  /** `load` input members the server advertises in `capabilities.load_formats` (default xml / code / json; e.g. plus `build`). */
  // @spec CAP-13#5, CAP-11#7.2
  loadFormats() {
    const f = this.caps?.load_formats;
    return Array.isArray(f) && f.length ? f.filter((x) => typeof x === 'string') : ['xml', 'code', 'json'];
  }
  /**
   * Export round-trip check (CAP-13 §6.7 M4, §10 item 4): `export` the committed build or a session revision, read its
   * `summary`, re-import the exported text with `load` as a temporary build, read that build's `summary`, drop it
   * (unless `keep`), and compare both summaries leaf by leaf with {@link compareSummaries}. Every read names its build
   * or session explicitly, so the temporary build becoming the server's "last build" never leaks into a read.
   * Resolves `{format, text, member, export, original, reimported, loaded, comparison, ok, kept}`.
   */
  // @spec CAP-13#6.7, CAP-13#10.4, CAP-11#7.2
  async roundTrip(params = {}, opts) {
    const { format = 'xml', build, session, revision, keep = false, ignore, name } = params ?? {};
    if ((build === undefined || build === null) && (session === undefined || session === null)) {
      throw new Pob2Error('bad_args', 'roundTrip needs an explicit build (or session)', { method: 'export' });
    }
    const exp = await this.exportBuild({ format, build, session, revision }, opts);
    const fmt = exp?.format ?? format;
    const text = exportPayload(exp);
    if (!text) throw new Pob2Error('engine', `export returned no ${fmt} payload`, { method: 'export', data: { format: fmt } });
    const read = session !== undefined && session !== null ? { session } : { build: exp?.build_id ?? build };
    const rev = exp?.revision ?? revision;
    if (read.session !== undefined && rev !== undefined && rev !== null) read.revision = rev;
    const original = await this.summary(read, opts);
    const member = loadMemberFor(fmt, this.loadFormats());
    const loaded = await this.load({ [member]: text, name: name ?? `round-trip ${fmt}` }, opts);
    let reimported;
    try {
      reimported = await this.summary({ build: loaded.build_id }, opts);
    } finally {
      if (!keep) { try { await this.drop(loaded.build_id); } catch { /* already gone */ } }
    }
    const comparison = compareSummaries(original, reimported, ignore === undefined ? undefined : { ignore });
    return { format: fmt, text, member, export: exp, original, reimported, loaded, comparison, ok: comparison.ok, kept: !!keep };
  }
  /**
   * Corpus fixtures served by `pob2 ui --corpus DIR` (`GET /fixtures`): `{entries: [{id, label, format, …}]}` with any
   * extra manifest fields kept verbatim, or null when no corpus is mounted. Not an RPC method; carries no game data.
   */
  // @spec CAP-13#5, CAP-12#6.1
  async fixtures(opts) {
    const f = await this.getJson('/fixtures', opts);
    if (f === null) return null;
    const entries = Array.isArray(f) ? f : f?.entries;
    if (!Array.isArray(entries)) throw new Pob2Error('parse', '/fixtures has no entries array');
    return { entries: entries.filter((e) => e && typeof e === 'object' && (typeof e.id === 'string' || typeof e.path === 'string')) };
  }
  /** Raw text of corpus fixture `id` (`GET /fixtures/<id>`), or null when it is not served. */
  // @spec CAP-13#5
  fixtureText(id, opts) {
    if (typeof id !== 'string' || !id) return Promise.reject(new Pob2Error('bad_args', 'fixtureText needs a fixture id'));
    return this.getText(`/fixtures/${encodeURIComponent(id)}`, opts);
  }
  /**
   * `breakdown` (feature `breakdown`) of output `stat` (e.g. `Life`, `CombinedDPS`). `params`: `{actor?, build?,
   * session?, revision?}`. A params object (`{stat, …}`) as the first argument is accepted.
   */
  // @spec CAP-11#7.2, CAP-11#5.3
  breakdown(stat, params, opts) { return this._breakdownCall('breakdown', stat, params, opts); }
  /**
   * `breakdown_tree` (feature `breakdown`): CAP-08 Breakdown of `stat` as a tree with a stable `node_id` per
   * entry, `label`, `value`, `children[]` and `source: {kind, ref}`. Same arguments as {@link breakdown}.
   */
  // @spec CAP-11#5.3
  breakdownTree(stat, params, opts) { return this._breakdownCall('breakdown_tree', stat, params, opts); }
  // @spec CAP-11#5.3, CAP-11#9
  _breakdownCall(method, stat, params, opts) {
    if (isPlainObject(stat)) return this.call(method, stat, params);
    if (typeof stat !== 'string' || !stat) {
      return Promise.reject(new Pob2Error('bad_args', `${method} needs a stat name such as "Life"`, { method, data: { stat } }));
    }
    const a = buildArgs(undefined, typeof params === 'string' ? { build: params } : params, opts);
    return this.call(method, { ...a.params, stat }, a.opts);
  }
  /** `config_schema`: the ConfigSchema options (CAP-10 §5); `params` may filter (section, keyword, build). */
  // @spec CAP-11#7.2
  configSchema(params = {}, opts) { return this.call('config_schema', params, opts); }
  /** `config_get`: current config values of `build` (string, default: the last build) or a params object. */
  // @spec CAP-11#7.2
  configGet(build, opts) {
    return this.call('config_get', buildArgs(build).params, opts);
  }
  /**
   * `upgrade` (feature `upgrade`): rank caller-supplied `candidates` (one overlay each: `{label?, edits[]}`, or item text
   * strings for `kind: "item"`) with CAP-09 upgrade sweeps; `spec` = `{kind: anoint|support|item|rune|config, stat, slot?,
   * group?, limit?, build?, session?, revision?}`. Rows keep the DeltaResult shape plus `edits`, `scorecard`, `red_flags`.
   * `candidates` may be omitted for server-enumerated kinds (anoint, support). `opts.onProgress` streams; `opts.signal`
   * cancels. A params object (`{candidates?, kind, …}`) as the first argument is accepted (then the second is the options).
   */
  // @spec CAP-11#7.2, CAP-09#9
  upgrade(candidates, spec, opts) {
    if (isPlainObject(candidates)) return this._sweep('upgrade', candidates, spec ?? {});
    const s = spec ?? {};
    const bad = checkUpgrade(candidates, s);
    return bad ? Promise.reject(bad) : this._sweep('upgrade', { ...s, ...(Array.isArray(candidates) ? { candidates: [...candidates] } : {}) }, opts ?? {});
  }
  // @spec CAP-11#7.2
  cancel(id, opts) { return this.call('cancel', { id }, opts); }
  // @spec CAP-11#7.2
  schema(type, opts) { return this.call('schema', type === undefined ? {} : { type }, opts); }
  /**
   * `tree_layout` for `treeVersion`, cached by content address (CAP-11 §5.5): the version index is keyed
   * by `(pack_hash, tree_version)` and layouts by `layout_hash`, in memory and in the optional
   * `layoutStore`. Concurrent calls share one request. `opts.refresh` bypasses the cache.
   */
  // @spec CAP-11#5.3, CAP-11#5.5
  async treeLayout(treeVersion, opts = {}) {
    if (typeof treeVersion !== 'string' || !treeVersion) {
      throw new Pob2Error('bad_args', 'treeLayout needs a tree version such as "0_5"', { method: 'tree_layout' });
    }
    if (!this.caps) {
      if (!this.autoConnect) throw new Pob2Error('version', 'call connect() before other methods');
      await this.connect();
    }
    const missing = this._unavailable('tree_layout');
    if (missing) throw missing;
    const key = `${this.caps.pack_hash ?? ''}|${treeVersion}`;
    if (!opts.refresh) {
      const hit = this._cachedLayoutFor(key);
      if (hit) return hit;
      const flying = this._layoutInflight.get(key);
      if (flying) return flying;
    }
    const { refresh: _r, ...callOpts } = opts;
    const p = this.call('tree_layout', { tree_version: treeVersion }, callOpts).then((layout) => {
      if (layout && typeof layout.layout_hash === 'string' && layout.layout_hash) {
        this._layouts.set(layout.layout_hash, layout);
        this._layoutIndex.set(key, layout.layout_hash);
        this._storeSet('idx:' + key, layout.layout_hash);
        this._storeSet('layout:' + layout.layout_hash, layout);
      }
      return layout;
    }).finally(() => { if (this._layoutInflight.get(key) === p) this._layoutInflight.delete(key); });
    this._layoutInflight.set(key, p);
    return p;
  }

  /** A cached `tree_layout` by `layout_hash` (memory, then `layoutStore`), or undefined. */
  // @spec CAP-11#5.5
  cachedLayout(layoutHash) {
    const mem = this._layouts.get(layoutHash);
    if (mem) return mem;
    const stored = this._storeGet('layout:' + layoutHash);
    if (stored && stored.layout_hash === layoutHash) { this._layouts.set(layoutHash, stored); return stored; }
    return undefined;
  }

  // @spec CAP-11#5.5
  _cachedLayoutFor(key) {
    const hash = this._layoutIndex.get(key) ?? this._storeGet('idx:' + key);
    if (typeof hash !== 'string') return undefined;
    const layout = this.cachedLayout(hash);
    if (layout) this._layoutIndex.set(key, hash);
    return layout;
  }

  // @spec CAP-11#5.5
  _storeGet(k) {
    try { return this._layoutStore?.get(k) ?? undefined; } catch { return undefined; }
  }

  // @spec CAP-11#5.5
  _storeSet(k, v) {
    try { this._layoutStore?.set(k, v); } catch { /* storage full or blocked: memory cache still serves */ }
  }

  /**
   * `tree_state` of `build` (default: last build): allocation, weapon_set, source, attribute_choice,
   * reachable, dist, path_cost, points, jewels, diagnostics. `params`: `{revision?, mode?: 0|1|2, session?}`.
   */
  // @spec CAP-11#5.3
  treeState(build, params, opts) {
    const a = buildArgs(build, params, opts);
    const bad = checkMode(a.params.mode, 'tree_state');
    if (bad) return Promise.reject(bad);
    return this.call('tree_state', a.params, a.opts);
  }

  /**
   * `node_detail` for `node` (pack node id): stat lines with parse status, effective_stats, path,
   * path_cost and orphans_if_removed. `params`: `{build?, mode?: 0|1|2, revision?, session?}`.
   */
  // @spec CAP-11#5.3
  nodeDetail(node, params = {}, opts) {
    if (node === undefined || node === null || node === '') {
      return Promise.reject(new Pob2Error('bad_args', 'nodeDetail needs a node id', { method: 'node_detail' }));
    }
    const p = { node };
    for (const [k, v] of Object.entries(params ?? {})) if (v !== undefined && v !== null) p[k] = v;
    const bad = checkMode(p.mode, 'node_detail');
    if (bad) return Promise.reject(bad);
    return this.call('node_detail', p, opts);
  }

  /**
   * `hover_delta` (feature `hover_delta`): DeltaResult + `{path, path_cost, scorecard, red_flags}` for `target` — a node
   * id (add its shortest path when unallocated, remove it with its orphans when allocated) or a non-empty Edit list (swap
   * preview). `opts` carries wire params (`build`, `session`, `revision`, `stats`, `mode`, `coalesce`) next to the call
   * options. With `coalesce` (e.g. `"hover"`) a newer call with the same key cancels the older in-flight one: it rejects
   * with `cancelled` (`data.reason = "coalesced"`) and the server is sent `cancel` on the WebSocket. An answer for a
   * revision other than the latest seen is dropped (`stale`, `sdk.stale_response`). A params object (`{node | edits, …}`)
   * as the first argument is accepted (then `opts` holds call options only).
   */
  // @spec CAP-11#5.3, CAP-11#5.5, CAP-13#6.3
  hoverDelta(target, opts = {}) {
    let params;
    let callOpts;
    if (isPlainObject(target)) { params = { ...target }; callOpts = opts ?? {}; }
    else {
      const split = splitCallOpts(opts);
      callOpts = split.call;
      if (Array.isArray(target)) {
        const bad = checkEdits(target, 'hover_delta');
        if (bad) return Promise.reject(bad);
        params = { ...split.params, edits: [...target] };
      } else if (isNodeId(target)) params = { ...split.params, node: target };
      else return Promise.reject(new Pob2Error('bad_args', 'hover_delta needs a node id or a non-empty list of edit objects', { method: 'hover_delta', data: { target: target ?? null } }));
    }
    const key = params.coalesce;
    if (key === undefined || key === null) return this._m3Call('hover_delta', params, callOpts);
    this._coalesce.get(key)?.abort('coalesced');
    const ctl = new AbortController();
    this._coalesce.set(key, ctl);
    const outer = callOpts.signal;
    if (outer) {
      if (outer.aborted) ctl.abort();
      else outer.addEventListener('abort', () => ctl.abort(), { once: true });
    }
    return this._m3Call('hover_delta', params, { ...callOpts, signal: ctl.signal })
      .finally(() => { if (this._coalesce.get(key) === ctl) this._coalesce.delete(key); });
  }

  /**
   * `heatmap` (feature `heatmap`): CAP-09 SweepResult + `scale: {min, max, p50, p95, field?}` for `spec` (`stat`,
   * `max_depth`, `per_point`, `allocated`, `filters`, `build`, `session`, `revision`). Raw values only; colour mapping is
   * the UI's job. `opts.onProgress` streams partial rows (WebSocket); `opts.signal` cancels (`cancelled`, `data.partial`).
   */
  // @spec CAP-11#5.3, CAP-09#5
  heatmap(spec = {}, opts = {}) {
    const bad = checkSweepSpec(spec, 'heatmap');
    return bad ? Promise.reject(bad) : this._sweep('heatmap', spec, opts);
  }
  /** `session_open` (feature `edit_session`) on `build` (default: the last build) → `{session, revision: 0, snapshot_id}`. */
  // @spec CAP-11#5.3, CAP-13#6.4
  sessionOpen(build, opts) {
    return this.call('session_open', isPlainObject(build) ? { ...build } : buildParams(build), opts);
  }
  /**
   * `session_apply`: apply CAP-09 `edits` on top of `baseRevision`. A `baseRevision` other than the session's
   * current revision is answered with `conflict` by the server; `null`/`undefined` uses the latest revision this
   * client has seen for the session (`latestRevision`). A params object (`{session, base_revision, edits}`) as the
   * first argument is accepted.
   */
  // @spec CAP-11#5.3, CAP-11#5.5, CAP-13#6.4
  sessionApply(session, baseRevision, edits, opts) {
    if (isPlainObject(session)) return this.call('session_apply', session, baseRevision);
    const bad = checkSession(session, 'session_apply');
    if (bad) return Promise.reject(bad);
    const base = baseRevision === undefined || baseRevision === null ? this.latestRevision(session) : baseRevision;
    if (!isRevision(base)) {
      return Promise.reject(new Pob2Error('bad_args', `session_apply needs a base revision (integer >= 0), got ${JSON.stringify(base ?? null)}`,
        { method: 'session_apply', data: { session, base_revision: base ?? null } }));
    }
    if (!Array.isArray(edits) || !edits.length || !edits.every(isPlainObject)) {
      return Promise.reject(new Pob2Error('bad_args', 'session_apply needs a non-empty list of edit objects', { method: 'session_apply', data: { edits } }));
    }
    return this.call('session_apply', { session, base_revision: base, edits: [...edits] }, opts);
  }
  /** `session_undo`: move the session pointer back one revision → `{revision, snapshot_id}`. */
  // @spec CAP-11#5.3, CAP-13#6.4
  sessionUndo(session, opts) { return this._sessionCall('session_undo', session, opts); }
  /** `session_redo`: move the session pointer forward one revision → `{revision, snapshot_id}`. */
  // @spec CAP-11#5.3, CAP-13#6.4
  sessionRedo(session, opts) { return this._sessionCall('session_redo', session, opts); }
  /**
   * `session_diff` between revisions `from` and `to` → `{edits[], build_diff, output_deltas}`. A params object
   * (`{session, from, to}`) as the first argument is accepted.
   */
  // @spec CAP-11#5.3, CAP-13#6.4
  sessionDiff(session, from, to, opts) {
    if (isPlainObject(session)) return this.call('session_diff', session, from);
    const bad = checkSession(session, 'session_diff');
    if (bad) return Promise.reject(bad);
    if (!isRevision(from) || !isRevision(to)) {
      return Promise.reject(new Pob2Error('bad_args', 'session_diff needs revisions from and to (integers >= 0)', { method: 'session_diff', data: { from, to } }));
    }
    return this.call('session_diff', { session, from, to }, opts);
  }
  /** `session_commit`: publish the current revision as the build's Snapshot → `{build_id, snapshot_id}`. */
  // @spec CAP-11#5.3, CAP-13#6.4
  sessionCommit(session, opts) { return this._sessionCall('session_commit', session, opts); }
  // @spec CAP-11#5.3, CAP-11#9
  _sessionCall(method, session, opts) {
    if (isPlainObject(session)) return this.call(method, session, opts);
    const bad = checkSession(session, method);
    return bad ? Promise.reject(bad) : this.call(method, { session }, opts);
  }

  /**
   * `subscribe` (feature `subscribe`, WebSocket only): stream `snapshot_changed {build_id, snapshot_id, cause}` for
   * `target` — a build id, `{build}` / `{session}`, or a list of event names (`{events}`). `onEvent` (optional) is
   * called for each matching notification (also delivered via `on('snapshot_changed', fn)`); the resolved result has a
   * non-enumerable `unsubscribe()` that removes it. `(params, opts)` (no callback) is accepted.
   */
  // @spec CAP-11#5.3, CAP-11#9, CAP-13#6.4
  async subscribe(target, onEvent, opts) {
    if (onEvent !== undefined && onEvent !== null && typeof onEvent !== 'function') { opts = onEvent; onEvent = undefined; }
    let params;
    if (target === undefined || target === null) params = {};
    else if (typeof target === 'string' && target) params = { build: target };
    else if (Array.isArray(target) && target.every((e) => typeof e === 'string' && e)) params = { events: [...target] };
    else if (isPlainObject(target)) params = { ...target };
    else throw new Pob2Error('bad_args', 'subscribe needs a build id, {build} / {session} or a list of event names', { method: 'subscribe', data: { target } });
    if (this.transport !== 'ws') throw new Pob2Error('unsupported', 'subscribe needs the WebSocket transport', { method: 'subscribe' });
    const offs = [];
    if (onEvent) {
      for (const ev of Array.isArray(params.events) && params.events.length ? params.events : ['snapshot_changed']) {
        offs.push(this.on(ev, (n) => {
          if (params.build != null && n?.build_id != null && n.build_id !== params.build) return;
          if (params.session != null && n?.session != null && n.session !== params.session) return;
          onEvent(n);
        }));
      }
    }
    let r;
    try { r = await this.call('subscribe', params, opts); } catch (e) { for (const off of offs) off(); throw e; }
    const out = r !== null && typeof r === 'object' ? r : { result: r };
    Object.defineProperty(out, 'unsubscribe', { value: () => { for (const off of offs.splice(0)) off(); }, enumerable: false });
    return out;
  }

  // @spec CAP-11#7.2
  shutdown(opts) { return this.call('shutdown', {}, opts); }
}

// @spec CAP-11#7.2
function buildParams(build) { return build === undefined || build === null ? {} : { build }; }

/**
 * `(params, build, opts)` → wire params: a string `build` is added as `params.build`; an object in the
 * `build` position is taken as the call options (the older `(params, opts)` form).
 */
// @spec CAP-11#7.2
function withBuildArg(params, build, opts) {
  const p = { ...(params ?? {}) };
  if (build !== null && typeof build === 'object') return { params: p, opts: build };
  if (build !== undefined && build !== null) p.build = build;
  return { params: p, opts };
}

/**
 * `(build, params, opts)` → wire params. `build` is a build id (or absent); a plain object in its place
 * is taken as the whole params object and the next argument as the call options.
 */
// @spec CAP-11#5.3, CAP-11#6.4
function buildArgs(build, params, opts) {
  if (build !== null && typeof build === 'object') return { params: { ...build }, opts: params };
  const p = buildParams(build);
  for (const [k, v] of Object.entries(params ?? {})) if (v !== undefined && v !== null) p[k] = v;
  return { params: p, opts };
}

/** Alloc mode must be 0, 1 or 2 (CAP-11 §5.3); rejected locally, nothing is sent. */
// @spec CAP-11#5.3, CAP-11#9
function checkMode(mode, method) {
  if (mode === undefined || mode === 0 || mode === 1 || mode === 2) return null;
  return new Pob2Error('bad_args', `${method}: mode must be 0, 1 or 2, got ${JSON.stringify(mode)}`, { method, data: { mode } });
}

/** A plain `{…}` object (not an array or null): the params-object call form. */
// @spec CAP-11#7.2
function isPlainObject(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }

/** A pack node id: a non-negative integer, or its decimal string. */
// @spec CAP-11#7.2
function isNodeId(v) { return (Number.isInteger(v) && v >= 0) || (typeof v === 'string' && /^\d+$/.test(v)); }

/** A session revision: a non-negative integer. */
// @spec CAP-11#5.3
function isRevision(v) { return Number.isInteger(v) && v >= 0; }

/** `set_fulldps` groups: 1-based indices, `"all"` or `"none"` (CAP-11 §7.2); rejected locally, nothing is sent. */
// @spec CAP-11#7.2, CAP-11#9
function checkFullDpsGroups(groups, method) {
  if (groups === 'all' || groups === 'none') return null;
  if (Array.isArray(groups) && groups.every((g) => Number.isInteger(g) && g >= 1)) return null;
  return new Pob2Error('bad_args', `${method}: groups must be 1-based group indices, "all" or "none", got ${JSON.stringify(groups ?? null)}`,
    { method, data: { groups: groups ?? null } });
}

/** Edit-session id must be a non-empty string (CAP-11 §5.3); rejected locally, nothing is sent. */
// @spec CAP-11#5.3, CAP-11#9
function checkSession(session, method) {
  if (typeof session === 'string' && session) return null;
  return new Pob2Error('bad_args', `${method} needs a session id`, { method, data: { session: session ?? null } });
}

/** Keys of an options object that configure the call itself; every other key is a wire param (M3 methods). */
const CALL_KEYS = new Set(['signal', 'timeoutMs', 'onProgress', 'envelope']);

/** Split `{build, stats, coalesce, signal, onProgress, …}` into wire `params` and call options (`call`). */
// @spec CAP-11#5.3, CAP-11#7.2
function splitCallOpts(opts) {
  const params = {};
  const call = {};
  for (const [k, v] of Object.entries(opts ?? {})) {
    if (v === undefined) continue;
    if (CALL_KEYS.has(k)) call[k] = v; else params[k] = v;
  }
  return { params, call };
}

/** A non-empty list of CAP-09 edit objects (`whatif` / `hover_delta`); rejected locally, nothing is sent. */
// @spec CAP-09#4, CAP-11#9
function checkEdits(edits, method) {
  if (Array.isArray(edits) && edits.length && edits.every((e) => isPlainObject(e) && typeof e.kind === 'string' && e.kind)) return null;
  return new Pob2Error('bad_args', `${method} needs a non-empty list of edit objects ({kind, …})`, { method, data: { edits: edits ?? null } });
}

/** Sweep spec checks (`nodepower` / `heatmap`): a params object; `max_depth` ≥ 0 and `limit` ≥ 1 integers; `stat` a non-empty string. */
// @spec CAP-09#4, CAP-09#7.1, CAP-11#9
function checkSweepSpec(spec, method) {
  const s = spec ?? {};
  const fail = (message, data) => new Pob2Error('bad_args', `${method}: ${message}`, { method, data });
  if (!isPlainObject(s)) return fail('spec must be a params object', { spec });
  if (s.max_depth !== undefined && s.max_depth !== null && !(Number.isInteger(s.max_depth) && s.max_depth >= 0)) return fail(`max_depth must be an integer >= 0, got ${JSON.stringify(s.max_depth)}`, { max_depth: s.max_depth });
  if (s.limit !== undefined && s.limit !== null && !(Number.isInteger(s.limit) && s.limit >= 1)) return fail(`limit must be an integer >= 1, got ${JSON.stringify(s.limit)}`, { limit: s.limit });
  if (s.stat !== undefined && s.stat !== null && (typeof s.stat !== 'string' || !s.stat)) return fail(`stat must be a stat selector such as "Life", got ${JSON.stringify(s.stat)}`, { stat: s.stat });
  return null;
}

/** CAP-09 §5 / §9 upgrade sweep kinds. */
/** The payload text of an `export` response: the member named by `format` (`xml`, `code`, `json`, `build`), stringified when an object. */
// @spec CAP-13#6.7, CAP-11#7.2
export function exportPayload(r) {
  if (!r || typeof r !== 'object') return '';
  const own = r.format && r[r.format] !== undefined && r[r.format] !== null ? r[r.format] : undefined;
  const pick = own ?? r.xml ?? r.code ?? r.json ?? r.build ?? r.text;
  if (pick === undefined || pick === null) return '';
  return typeof pick === 'string' ? pick : JSON.stringify(pick);
}

/** The `load` member that re-imports an export format: xml → `xml`, code → `code`, `build` when loadable, otherwise `json`. */
// @spec CAP-13#6.7, CAP-11#7.2
export function loadMemberFor(format, loadFormats = ['xml', 'code', 'json']) {
  if (format === 'xml' || format === 'pob_xml') return 'xml';
  if (format === 'code' || format === 'share_code') return 'code';
  if (format === 'build' && loadFormats.includes('build')) return 'build';
  return 'json';
}

/** Identity / bookkeeping paths a round-trip comparison skips (they differ by construction between two builds). */
export const ROUND_TRIP_IGNORE = Object.freeze(['schema', 'pack_hash', 'diagnostics', 'build_id', 'snapshot_id', 'session', 'revision', 'ms',
  'build.name', 'build.source', 'build.load_ms', 'build.build_id', 'build.snapshot_id']);

/**
 * Compare two summaries leaf by leaf (dotted paths; array indices are segments). A leaf matches when both values are
 * identical under `Object.is` (so `null` matches `null`); no arithmetic is applied. Returns `{ok, total, matched, rows}`
 * with one row `{path, original, reimported, match, missing?}` per leaf; `missing` names the side lacking the path.
 */
// @spec CAP-13#6.2, CAP-13#6.7, CAP-13#10.4
export function compareSummaries(a, b, { ignore = ROUND_TRIP_IGNORE } = {}) {
  const skip = new Set(ignore);
  const rows = new Map();
  const ABSENT = Symbol('absent');
  const put = (path, side, v) => {
    const r = rows.get(path) ?? { path, original: ABSENT, reimported: ABSENT };
    r[side] = v;
    rows.set(path, r);
  };
  const walk = (v, path, side) => {
    if (path && skip.has(path)) return;
    if (v !== null && typeof v === 'object') {
      const keys = Array.isArray(v) ? v.map((_x, i) => String(i)) : Object.keys(v);
      if (!keys.length) { put(path, side, Array.isArray(v) ? '[]' : '{}'); return; }
      for (const k of keys) walk(v[k], path ? `${path}.${k}` : k, side);
      return;
    }
    put(path, side, v === undefined ? null : v);
  };
  walk(a ?? {}, '', 'original');
  walk(b ?? {}, '', 'reimported');
  const out = [...rows.values()].map((r) => {
    const missing = r.original === ABSENT ? 'original' : r.reimported === ABSENT ? 'reimported' : undefined;
    const row = {
      path: r.path, original: r.original === ABSENT ? undefined : r.original, reimported: r.reimported === ABSENT ? undefined : r.reimported,
      match: !missing && Object.is(r.original, r.reimported),
    };
    if (missing) row.missing = missing;
    return row;
  });
  const matched = out.filter((r) => r.match).length;
  return { ok: matched === out.length, total: out.length, matched, rows: out };
}

/** `encyclopedia` `status` filters the server accepts (case-insensitive; `coming` / `poe1` are aliases). */
// (compared case-insensitively ignoring punctuation, like the server's `Status::from_str`.)
export const ENCYCLOPEDIA_STATUSES = Object.freeze(['live', 'redesigned', 'redesign', '1.0', 'coming', 'coming1_0', 'poe1-only', 'poe1', 'unconfirmed']);

/** `realism` combat scenarios (CAP-08 §6.11). */
export const REALISM_SCENARIOS = Object.freeze(['single-boss', 'boss-adds', 'pack-clear']);

export const UPGRADE_KINDS = Object.freeze(['anoint', 'support', 'item', 'rune', 'config']);

/** `upgrade` checks: candidates a list of overlays (`{edits}` objects) or item-text strings; `item` / `rune` need candidates. */
// @spec CAP-09#9, CAP-11#9
function checkUpgrade(candidates, spec) {
  const fail = (message, data) => new Pob2Error('bad_args', `upgrade: ${message}`, { method: 'upgrade', data });
  if (!isPlainObject(spec)) return fail('spec must be a params object', { spec });
  if (spec.kind !== undefined && !UPGRADE_KINDS.includes(spec.kind)) return fail(`kind must be one of ${UPGRADE_KINDS.join(', ')}, got ${JSON.stringify(spec.kind)}`, { kind: spec.kind });
  if (candidates !== undefined && candidates !== null
    && !(Array.isArray(candidates) && candidates.every((c) => (typeof c === 'string' && c.trim()) || isPlainObject(c)))) {
    return fail('candidates must be a list of overlays ({label?, edits}) or item text strings', { candidates });
  }
  if ((spec.kind === 'item' || spec.kind === 'rune') && !(Array.isArray(candidates) && candidates.length)) {
    return fail(`kind "${spec.kind}" needs at least one caller-supplied candidate`, { kind: spec.kind });
  }
  const sweep = checkSweepSpec({ stat: spec.stat, limit: spec.limit }, 'upgrade');
  return sweep;
}

/**
 * One CAP-09 `Edit` for `session_apply` / `hover_delta`: `{kind, ...fields}`, e.g.
 * `makeEdit('add_nodes', {ids: [13, 14], mode: 0})` or `makeEdit('set_fulldps', {groups: [1, 4]})`.
 */
// @spec CAP-11#5.3, CAP-13#6.4
export function makeEdit(kind, fields = {}) {
  if (typeof kind !== 'string' || !kind) throw new Pob2Error('bad_args', 'makeEdit needs an edit kind such as "add_nodes"');
  return { kind, ...(fields ?? {}) };
}

// ---- CAP-12 §12 ParityReport validation ------------------------------------

const TOLERANCE_CLASSES = new Set(['exact', 'float', 'iterative']);

// @spec CAP-12#12
function isObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }
// @spec CAP-12#12
function isNumOrNull(v) { return v === null || (typeof v === 'number' && Number.isFinite(v)); }

/** Overall verdict (`green` | `red`) of a report's `verdict` section, which may be a string or an object. */
// @spec CAP-12#12
export function reportVerdict(v) {
  if (typeof v === 'string') return v;
  if (isObj(v)) return v.status ?? v.verdict ?? v.result ?? null;
  return null;
}

/**
 * Validate a CAP-12 `pob2-parity/1` ParityReport. Returns `{ok: true}` or
 * `{ok: false, errors: [{path, message}]}` (JSON paths like `$.entries[2].metrics[0].verdict`).
 * Unknown fields are tolerated (changes within pob2-parity/1 are additive).
 */
// @spec CAP-12#12
export function validateParityReport(r) {
  const errors = [];
  const err = (path, message) => { if (errors.length < 50) errors.push({ path, message }); };
  if (!isObj(r)) { err('$', 'report must be a JSON object'); return { ok: false, errors }; }
  if (!isObj(r.header)) err('$.header', 'missing header object');
  else if (!sameMajor(r.header.schema, PARITY_SCHEMA)) {
    err('$.header.schema', `expected ${PARITY_SCHEMA}, got ${JSON.stringify(r.header.schema ?? null)}`);
  }
  const verdict = reportVerdict(r.verdict);
  if (verdict !== 'green' && verdict !== 'red') err('$.verdict', `expected green or red, got ${JSON.stringify(verdict)}`);
  if (!Array.isArray(r.entries)) err('$.entries', 'missing entries array');
  else {
    r.entries.forEach((e, i) => {
      const p = `$.entries[${i}]`;
      if (!isObj(e)) { err(p, 'entry must be an object'); return; }
      if (!Array.isArray(e.metrics)) { err(`${p}.metrics`, 'missing metrics array'); return; }
      e.metrics.forEach((m, j) => {
        const q = `${p}.metrics[${j}]`;
        if (!isObj(m)) { err(q, 'metric must be an object'); return; }
        if (typeof m.path !== 'string') err(`${q}.path`, 'path must be a string');
        if (typeof m.verdict !== 'string') err(`${q}.verdict`, 'verdict must be a string');
        if (m.class !== undefined && !TOLERANCE_CLASSES.has(m.class)) {
          err(`${q}.class`, `class must be exact, float or iterative, got ${JSON.stringify(m.class)}`);
        }
        for (const k of ['abs_err', 'rel_err']) {
          if (m[k] !== undefined && !isNumOrNull(m[k])) err(`${q}.${k}`, `${k} must be a number or null`);
        }
      });
      for (const k of ['rust_diagnostics', 'oracle_diagnostics']) {
        if (e[k] !== undefined && !Array.isArray(e[k])) err(`${p}.${k}`, `${k} must be an array`);
      }
    });
  }
  if (r.platforms !== undefined && !Array.isArray(r.platforms)) err('$.platforms', 'platforms must be an array');
  if (r.coverage !== undefined && !isObj(r.coverage)) err('$.coverage', 'coverage must be an object');
  return errors.length ? { ok: false, errors } : { ok: true };
}
