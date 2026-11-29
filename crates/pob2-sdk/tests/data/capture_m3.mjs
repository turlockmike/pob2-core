// Regenerates m3_mock_shapes.json: the wire results / params the M3 mock (sdk/ts/test/mock-server.js, `m3: true`)
// answers through the real TS SDK. Run from the repo root:
//   node crates/pob2-sdk/tests/data/capture_m3.mjs > crates/pob2-sdk/tests/data/m3_mock_shapes.json
// @spec CAP-11#15.4
import { fileURLToPath } from 'node:url';
import path from 'node:path';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
const { startMockServer, M3_SAMPLE_ITEMS } = await import(path.join(root, 'sdk/ts/test/mock-server.js'));
const { Pob2Client } = await import(path.join(root, 'sdk/ts/src/index.js'));
const srv = await startMockServer({ m3: true, delays: { heatmap: 2 } });
const c = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
await c.connect();
const b = (await c.load({ xml: '<PathOfBuilding2/>' })).build_id;
const results = {};
const progress = [];
const rec = (k, v) => { results[k] = JSON.parse(JSON.stringify(v)); };
rec('whatif', await c.whatif([{ kind: 'add_nodes', ids: [13, 14], mode: 0 }], { build: b }));
rec('whatif_item', await c.whatif([{ kind: 'replace_item', slot: 'Helmet', item: M3_SAMPLE_ITEMS[2] }], { build: b, stats: ['Life', 'CombinedDPS'] }));
rec('hover_add', await c.hoverDelta(14, { build: b, coalesce: 'hover' }));
rec('hover_remove', await c.hoverDelta(12, { build: b }));
rec('hover_edits', await c.hoverDelta([{ kind: 'replace_rune', slot: 'Helmet', index: 0, rune: 'Greater Storm Rune' }], { build: b }));
rec('nodepower', await c.nodepower({ build: b, stat: 'FullDPS', allocated: true, path: true }));
rec('heatmap', await c.heatmap({ build: b, per_point: true, limit: 3, filters: { keyword: 'a', mode: 0 } }, { onProgress: (p) => progress.push(p) }));
rec('upgrade_item', await c.upgrade(M3_SAMPLE_ITEMS, { build: b, kind: 'item', slot: 'Helmet' }));
rec('upgrade_support', await c.upgrade(null, { build: b, kind: 'support' }));
rec('upgrade_anoint', await c.upgrade(null, { build: b, kind: 'anoint', stat: 'IL', limit: 2 }));
rec('search', await c.search('focus', { build: b }));
rec('search_runes', await c.search('rune', { in: 'runes' }));
rec('subscribe', { ...(await c.subscribe(b)) });
rec('cancel', await c.cancel(999));
const ctl = new AbortController();
try {
  await c.heatmap({ build: b, stat: 'FullDPS', allocated: true }, { signal: ctl.signal, onProgress: (x) => { if (x.done === 2) ctl.abort(); } });
} catch (e) { rec('cancelled_data', e.data); }
const M3 = ['whatif', 'hover_delta', 'nodepower', 'heatmap', 'upgrade', 'search', 'subscribe', 'cancel'];
const params = srv.state.calls.filter((x) => M3.includes(x.method)).map((x) => ({ method: x.method, params: x.params }));
c.close(); await srv.close();
console.log(JSON.stringify({ results, params, progress: JSON.parse(JSON.stringify(progress)) }));
