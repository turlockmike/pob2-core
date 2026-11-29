// pob2 UI · summary, presets, skills, config, items, Full DPS, EHP, breakdown, edit sessions & export helpers (pure; zero DOM access).

import { exportPayload, makeEdit } from '../../sdk/ts/src/index.js';
import { SESSION_METHODS, fmtNum, fullNum, panelState, unavailableLabel } from './format.js';
import { normNodeId } from './tree.js';

// ---------------------------------------------------------------------------
// M1 · summary bindings (every displayed number is one SDK field, CAP-13 §6.2 / §10.2)
// ---------------------------------------------------------------------------

/** Summary cards: `[key, label, unit, precision]` rows over `summary[actor]` (CAP-11 §6.4 keys). */
export const SUMMARY_CARDS = [
  { title: 'Offence', actor: 'player', rows: [['CombinedDPS', 'Combined DPS', '', 1], ['TotalDPS', 'Total DPS (hit)', '', 1],
    ['TotalDotDPS', 'Total DoT DPS', '', 1], ['FullDPS', 'Full DPS', '', 1], ['FullDotDPS', 'Full DoT DPS', '', 1],
    ['AverageHit', 'Average hit', '', 1], ['Speed', 'Uses per second', '/s', 2], ['HitChance', 'Hit chance', '%', 2],
    ['CritChance', 'Crit chance', '%', 2], ['CritMultiplier', 'Crit multiplier', '×', 2]] },
  { title: 'Ailments', actor: 'player', rows: [['IgniteDPS', 'Ignite DPS', '', 1], ['BleedDPS', 'Bleed DPS', '', 1], ['PoisonDPS', 'Poison DPS', '', 1]] },
  { title: 'Attributes', actor: 'player', rows: [['Str', 'Strength', '', 2], ['Dex', 'Dexterity', '', 2], ['Int', 'Intelligence', '', 2]] },
  { title: 'Pools', actor: 'player', rows: [['Life', 'Life', '', 2], ['LifeUnreserved', 'Life unreserved', '', 2], ['Mana', 'Mana', '', 2],
    ['ManaUnreserved', 'Mana unreserved', '', 2], ['EnergyShield', 'Energy Shield', '', 2], ['Spirit', 'Spirit', '', 2],
    ['SpiritReserved', 'Spirit reserved', '', 2], ['SpiritUnreserved', 'Spirit unreserved', '', 2],
    ['LifeRegenRecovery', 'Life regen recovery', '/s', 1], ['ManaRegenRecovery', 'Mana regen recovery', '/s', 1],
    ['EnergyShieldRegenRecovery', 'Energy Shield regen recovery', '/s', 1]] },
  { title: 'Defences', actor: 'player', rows: [['Armour', 'Armour', '', 2], ['Evasion', 'Evasion', '', 2], ['BlockChance', 'Block chance', '%', 2],
    ['SpellBlockChance', 'Spell block chance', '%', 2]] },
  { title: 'Resistances', actor: 'player', rows: [['FireResist', 'Fire', '%', 2], ['ColdResist', 'Cold', '%', 2],
    ['LightningResist', 'Lightning', '%', 2], ['ChaosResist', 'Chaos', '%', 2]] },
  { title: 'EHP & max hit', actor: 'player', rows: [['TotalEHP', 'Total EHP', '', 2], ['PhysicalMaximumHitTaken', 'Physical max hit', '', 2],
    ['FireMaximumHitTaken', 'Fire max hit', '', 2], ['ColdMaximumHitTaken', 'Cold max hit', '', 2],
    ['LightningMaximumHitTaken', 'Lightning max hit', '', 2], ['ChaosMaximumHitTaken', 'Chaos max hit', '', 2],
    ['PhysicalDamageReduction', 'Physical damage reduction', '%', 2], ['EffectiveMovementSpeedMod', 'Movement speed modifier', '×', 2]] },
  { title: 'Minion pools & defences', actor: 'minion', rows: [['Life', 'Life', '', 2], ['EnergyShield', 'Energy Shield', '', 2],
    ['Armour', 'Armour', '', 2], ['Evasion', 'Evasion', '', 2], ['LifeRegenRecovery', 'Life regen recovery', '/s', 1],
    ['FireResist', 'Fire resistance', '%', 2], ['ColdResist', 'Cold resistance', '%', 2],
    ['LightningResist', 'Lightning resistance', '%', 2], ['ChaosResist', 'Chaos resistance', '%', 2]] },
  { title: 'Minion offence', actor: 'minion', rows: [['CombinedDPS', 'Combined DPS', '', 1], ['TotalDPS', 'Total DPS (hit)', '', 1],
    ['TotalDotDPS', 'Total DoT DPS', '', 1], ['AverageHit', 'Average hit', '', 1], ['Speed', 'Uses per second', '/s', 2],
    ['CritChance', 'Crit chance', '%', 2], ['CritMultiplier', 'Crit multiplier', '×', 2], ['HitChance', 'Hit chance', '%', 2],
    ['IgniteDPS', 'Ignite DPS', '', 1], ['BleedDPS', 'Bleed DPS', '', 1], ['PoisonDPS', 'Poison DPS', '', 1]] },
];

/** Value at a dotted path (`player.Life`). */
// @spec CAP-13#10.2
export function getPath(obj, path) {
  return String(path).split('.').reduce((o, k) => (o === null || o === undefined ? undefined : o[k]), obj);
}

/**
 * One binding per displayed summary number: `{card, field, label, unit, prec, raw, text, title}` where
 * `raw` is the SDK field verbatim, `text = fmtNum(raw, prec)` and `title` the 17-digit value.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-11#6.4
export function summaryBindings(summary) {
  const out = [];
  for (const card of SUMMARY_CARDS) {
    const src = summary?.[card.actor];
    if (!src || typeof src !== 'object') continue;
    for (const [key, label, unit, prec] of card.rows) {
      if (!(key in src)) continue;
      const raw = src[key];
      out.push({ card: card.title, field: `${card.actor}.${key}`, label, unit, prec, raw, text: fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' });
    }
  }
  return out;
}

/** True when the response carries a minion / spectre actor (`summary.minion` is a non-null object). */
// @spec CAP-13#5, CAP-13#6.7
export function hasMinion(summary) {
  return !!summary && typeof summary.minion === 'object' && summary.minion !== null && !Array.isArray(summary.minion);
}

/**
 * Minion section header, verbatim: `name` = `MinionName`, `type` = `MinionType` (legacy `type`), `level` =
 * `{raw, text, title}` over `MinionLevel`. Null when there is no minion.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
export function minionHeader(summary) {
  if (!hasMinion(summary)) return null;
  const m = summary.minion;
  const str = (v) => (typeof v === 'string' && v !== '' ? v : null);
  const type = str(m.MinionType) ?? str(m.type);
  const raw = m.MinionLevel;
  const level = raw === undefined ? null : { field: 'minion.MinionLevel', raw, text: fmtNum(raw), title: typeof raw === 'number' ? fullNum(raw) : '' };
  return { name: str(m.MinionName), type, typeField: str(m.MinionType) ? 'minion.MinionType' : type ? 'minion.type' : null, level };
}

/** Title line of the minion section built only from the verbatim header strings (no numbers derived). */
// @spec CAP-13#5, CAP-13#6.7
export function minionTitle(hd) {
  if (!hd) return '';
  const who = hd.name && hd.type && hd.name !== hd.type ? `${hd.name} (${hd.type})` : hd.name ?? hd.type ?? 'minion';
  return hd.level ? `${who} · level ${hd.level.text}` : who;
}

/**
 * The Infernal Legion ignite binding: `{field, label, raw, text, title}` over `summary.infernalLegionIgniteDPS`
 * verbatim, or null when the field is absent or null. It is a separate engine number, never combined with
 * `minion.CombinedDPS` (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
export function infernalLegionBinding(summary) {
  if (!summary || typeof summary !== 'object' || !('infernalLegionIgniteDPS' in summary)) return null;
  const raw = summary.infernalLegionIgniteDPS;
  if (raw === undefined || raw === null) return null;
  return { field: 'infernalLegionIgniteDPS', label: 'Infernal Legion Ignite DPS', raw, text: fmtNum(raw, 1), title: typeof raw === 'number' ? fullNum(raw) : '' };
}

/** Error-severity diagnostics of a response (CAP-13 §6.5: any marks the panel untrustworthy). */
// @spec CAP-13#6.5
export function errorDiagnostics(result) {
  return (Array.isArray(result?.diagnostics) ? result.diagnostics : []).filter((d) => d?.severity === 'error');
}

// ---------------------------------------------------------------------------
// M2 · offence presets, skills & socket groups, config (values verbatim; zero game math)
// ---------------------------------------------------------------------------

/** Per-query combat preset bar: `saved` = the build's own config (`summary`); the rest are CAP-10 §6.7 presets (`evaluate`). */
export const PRESET_BAR = [['saved', 'Saved'], ['mapping', 'Mapping'], ['boss', 'Boss'], ['pinnacle', 'Pinnacle'], ['uber', 'Uber']];

/** Rows of the side-by-side preset comparison: `[field, label, unit, precision]` (CAP-11 §6.4 keys). */
export const COMPARE_FIELDS = [
  ['player.CombinedDPS', 'Combined DPS', '', 1], ['player.TotalDPS', 'Total DPS (hit)', '', 1], ['player.TotalDotDPS', 'Total DoT DPS', '', 1],
  ['player.FullDPS', 'Full DPS', '', 1], ['player.AverageHit', 'Average hit', '', 1], ['player.HitChance', 'Hit chance', '%', 2],
  ['player.CritChance', 'Crit chance', '%', 2], ['player.CritMultiplier', 'Crit multiplier', '×', 2],
  ['player.IgniteDPS', 'Ignite DPS', '', 1], ['player.BleedDPS', 'Bleed DPS', '', 1], ['player.PoisonDPS', 'Poison DPS', '', 1],
  ['player.TotalEHP', 'Total EHP', '', 2], ['minion.CombinedDPS', 'Minion Combined DPS', '', 1], ['infernalLegionIgniteDPS', 'Infernal Legion Ignite DPS', '', 1],
];

/** `ready` or `unavailable(method)` for one SDK method from capabilities.methods (gates M2 controls). */
// @spec CAP-13#6.7, CAP-13#7, CAP-11#7.2
export function methodState(caps, method) {
  return panelState({ id: method, feature: null, methods: [method] }, caps);
}

/** True when `result` belongs to `snapshot` (CAP-13 §4: a response older than the current Snapshot is never shown). */
// @spec CAP-13#4, CAP-13#6.3, CAP-11#5.5
export function isCurrentResult(result, snapshot) {
  if (!result || typeof result !== 'object') return false;
  if (snapshot === undefined || snapshot === null || result.snapshot_id === undefined || result.snapshot_id === null) return true;
  return result.snapshot_id === snapshot;
}

/** The summary shown for `preset`: the saved `summary`, or the `evaluate` result cached for the current Snapshot. */
// @spec CAP-13#4, CAP-13#5, CAP-10#6.7
export function presetSummary(saved, evals, preset, snapshot) {
  const r = preset === 'saved' ? saved : evals?.[preset];
  return isCurrentResult(r, snapshot) ? r : undefined;
}

/**
 * Side-by-side preset table: one row per COMPARE_FIELDS entry present in any result, one cell per preset in
 * PRESET_BAR order that has a result. Each cell is `{preset, raw, text, title}` with `raw` the SDK field
 * verbatim; the UI computes no deltas (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-10#6.7
export function presetCompare(results, fields = COMPARE_FIELDS) {
  const presets = PRESET_BAR.map(([id]) => id).filter((id) => results?.[id] && typeof results[id] === 'object');
  const rows = [];
  for (const [field, label, unit, prec] of fields) {
    if (!presets.some((id) => getPath(results[id], field) !== undefined)) continue;
    rows.push({
      field, label, unit, prec,
      cells: presets.map((id) => {
        const raw = getPath(results[id], field);
        return { preset: id, raw, text: raw === undefined ? '' : fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' };
      }),
    });
  }
  return { presets, rows };
}

/** A socket-group gem from `groups` (string or object) → `{name, level, quality, support, status}`. */
// @spec CAP-13#5
export function normalizeGem(g) {
  if (typeof g === 'string') return { name: g, level: undefined, quality: undefined, support: undefined, status: undefined };
  return { name: String(g?.name ?? g?.nameSpec ?? g?.id ?? ''), level: g?.level, quality: g?.quality, support: g?.support, status: g?.status };
}

/** Diagnostics naming socket group `index` (`group:<index>` subjects or `data.group`). */
// @spec CAP-13#6.5
export function groupDiagnostics(list, index) {
  return (Array.isArray(list) ? list : []).filter((d) => d && (String(d.subject) === `group:${index}` || d.data?.group === index));
}

/**
 * Skills panel rows: `groups` joined with `inspect.gems` (level/quality/support by group + name), weapon set
 * from the group or its item slot, and unsupported-hook warnings (`summary.unsupported_hooks` plus any
 * `*.unsupported_hook` diagnostic) for the group (CAP-13 §6.5).
 */
// @spec CAP-13#5, CAP-13#6.5, CAP-11#6.2
export function skillGroupRows(groups, inspect, diags = []) {
  const gems = Array.isArray(inspect?.gems) ? inspect.gems : [];
  const items = Array.isArray(inspect?.items) ? inspect.items : [];
  const hooks = (Array.isArray(diags) ? diags : []).filter((d) => /(^|\.)unsupported_hook$/.test(String(d?.code ?? '')));
  return (Array.isArray(groups) ? groups : []).map((g) => {
    const own = gems.filter((x) => x && x.group === g.index);
    const list = (Array.isArray(g.gems) ? g.gems : []).map((x) => {
      const n = normalizeGem(x);
      const d = own.find((y) => y.name === n.name);
      return d ? { name: n.name, level: n.level ?? d.level, quality: n.quality ?? d.quality, support: n.support ?? d.support, status: n.status ?? d.status } : n;
    });
    const item = items.find((it) => it && it.slot === g.slot && g.slot);
    const seen = new Set();
    const hk = groupDiagnostics(hooks, g.index).filter((d) => { const k = `${d.code}|${d.message}`; if (seen.has(k)) return false; seen.add(k); return true; });
    return {
      index: g.index, label: String(g.label ?? ''), slot: String(g.slot ?? ''), enabled: g.enabled !== false, main: !!g.main,
      fullDPS: !!g.includeInFullDPS, weaponSet: g.weapon_set ?? item?.weapon_set ?? 0, gems: list, hooks: hk,
    };
  });
}

/** `config_get.values` as a list of `{var, value, …}` (accepts a list or a var → value map). */
// @spec CAP-13#5
export function configValues(cur) {
  const v = cur?.values ?? cur?.config;
  if (Array.isArray(v)) return v.filter((x) => x && typeof x === 'object');
  if (v && typeof v === 'object') return Object.entries(v).map(([k, value]) => ({ var: k, value }));
  return [];
}

/**
 * Config inspector rows: every ConfigSchema option joined with its current value (schema order), then any
 * current value whose var the schema does not know. Values, defaults, status and gate are verbatim.
 */
// @spec CAP-13#5, CAP-13#6.5
export function configRows(schema, cur) {
  const opts = Array.isArray(schema?.options) ? schema.options : [];
  const vals = new Map(configValues(cur).map((v) => [v.var, v]));
  const rows = opts.map((o) => {
    const v = vals.get(o.var);
    return { var: o.var, label: o.label ?? '', section: o.section ?? '', type: o.type ?? '', value: v ? v.value : undefined,
      default: v && 'default' in v ? v.default : o.default, status: v?.status ?? (v ? 'input' : 'default'), gate: v?.gate ?? '',
      choices: Array.isArray(o.list) ? o.list.map((c) => (c && typeof c === 'object' ? c.label ?? String(c.val) : String(c))) : [], known: true };
  });
  for (const [k, v] of vals) {
    if (opts.some((o) => o.var === k)) continue;
    rows.push({ var: k, label: '', section: v.section ?? '', type: '', value: v.value, default: v.default, status: v.status ?? 'unknown', gate: v.gate ?? '', choices: [], known: false });
  }
  return rows;
}

// ---------------------------------------------------------------------------
// M1 · items & runes (inspect shapes normalised; values verbatim)
// ---------------------------------------------------------------------------

/** One item line → `{text, scope, kind, parse_status}`; `scope` from the line or the containing list. */
// @spec CAP-13#5, CAP-13#6.5
export function normalizeLine(l, scope = '') {
  if (typeof l === 'string') return { text: l, scope: scope || 'global', kind: '', parse_status: '' };
  const sc = l?.scope ?? (l?.local === true ? 'local' : l?.local === false ? 'global' : scope || 'global');
  return { text: String(l?.text ?? l?.line ?? ''), scope: sc, kind: l?.kind ?? '', parse_status: l?.parse_status ?? l?.status ?? '' };
}

/** All lines of an item (`lines`, `local_lines`, `global_lines`), normalised, in that order. */
// @spec CAP-13#5, CAP-13#6.5
export function itemLines(item) {
  const out = [];
  for (const l of Array.isArray(item?.lines) ? item.lines : []) out.push(normalizeLine(l));
  for (const l of Array.isArray(item?.local_lines) ? item.local_lines : []) out.push(normalizeLine(l, 'local'));
  for (const l of Array.isArray(item?.global_lines) ? item.global_lines : []) out.push(normalizeLine(l, 'global'));
  return out;
}

/** Split `inspect` into equipment, flasks and charms (separate arrays or `Flask N` / `Charm N` slots). */
// @spec CAP-13#5
export function inspectSections(ins) {
  const items = Array.isArray(ins?.items) ? ins.items : [];
  const isFlask = (i) => /^flask/i.test(String(i?.slot ?? ''));
  const isCharm = (i) => /^charm/i.test(String(i?.slot ?? ''));
  return {
    equipment: items.filter((i) => !isFlask(i) && !isCharm(i)),
    flasks: [...(Array.isArray(ins?.flasks) ? ins.flasks : []), ...items.filter(isFlask)],
    charms: [...(Array.isArray(ins?.charms) ? ins.charms : []), ...items.filter(isCharm)],
  };
}

/** Runes/augments of an item: its own `runes`, else `inspect.runes` for the same slot. */
// @spec CAP-13#5
export function runesFor(item, ins) {
  if (Array.isArray(item?.runes)) return item.runes;
  return (Array.isArray(ins?.runes) ? ins.runes : []).filter((r) => r && r.slot === item?.slot);
}

// ---------------------------------------------------------------------------
// M2 completion · Full DPS, EHP & max hit, provenance breakdown, edit sessions, export (pure; zero game math)
// ---------------------------------------------------------------------------

/** `{field, raw, text, title}` for one engine number: `raw` verbatim, `text = fmtNum(raw, prec)`, 17-digit `title`. */
// @spec CAP-13#6.2, CAP-13#10.2
export function bindValue(field, raw, prec = 2) {
  return { field, raw, text: fmtNum(raw, prec), title: typeof raw === 'number' ? fullNum(raw) : '' };
}

/** Full DPS totals bound from `summary.player`: `[key, label, unit, precision]` (CAP-11 §6.4). */
export const FULL_DPS_TOTALS = [['FullDPS', 'Full DPS', '', 1], ['FullDotDPS', 'Full DoT DPS', '', 1]];

/**
 * Full DPS panel model: `totals` (`player.FullDPS` / `player.FullDotDPS`, present keys only) and one row per
 * `summary.fullDPS` entry (`name`, `part`, `source` strings; `dps`, `count` bindings). Every number is the SDK
 * field verbatim; the UI never sums rows (CAP-13 §6.2).
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
export function fullDpsView(summary) {
  const p = summary?.player && typeof summary.player === 'object' ? summary.player : {};
  const totals = FULL_DPS_TOTALS.filter(([k]) => k in p).map(([k, label, unit, prec]) => ({ ...bindValue(`player.${k}`, p[k], prec), label, unit, prec }));
  const list = Array.isArray(summary?.fullDPS) ? summary.fullDPS : [];
  const rows = list.map((r, i) => ({
    name: String(r?.name ?? ''), part: String(r?.part ?? ''), source: String(r?.source ?? ''),
    dps: bindValue(`fullDPS.${i}.dps`, r?.dps, 1), count: bindValue(`fullDPS.${i}.count`, r?.count, 2),
  }));
  return { totals, rows, hasPart: rows.some((r) => r.part !== '') };
}

/** Group indices counted in Full DPS after setting `index` to `on` (set membership only; `rows` order). */
// @spec CAP-13#5, CAP-11#7.2
export function fullDpsSelection(rows, index, on) {
  return (Array.isArray(rows) ? rows : []).filter((r) => (r.index === index ? on : r.fullDPS)).map((r) => r.index);
}

/** `ready` when every edit-session method and the `edit_session` feature are advertised, else `unavailable(…)`. */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-11#5.3
export function editSessionState(caps) {
  return panelState({ id: 'edit_session', feature: 'edit_session', methods: SESSION_METHODS }, caps);
}

/**
 * How a Full DPS change is sent: as a `set_fulldps` session edit when edit sessions are advertised (CAP-13 §6.4),
 * else through the direct `set_fulldps` method, else `{via: null, state: 'unavailable', method: 'set_fulldps'}`.
 */
// @spec CAP-13#6.4, CAP-13#6.7, CAP-11#7.2
export function fullDpsRoute(caps) {
  if (editSessionState(caps).state === 'ready') return { via: 'session' };
  const st = methodState(caps, 'set_fulldps');
  return st.state === 'ready' ? { via: 'set_fulldps' } : { via: null, ...st };
}

/** Title of the EHP & max-hit card and the `summary.player` keys it binds, in display order. */
export const EHP_CARD = 'EHP & max hit';
export const EHP_KEYS = ['TotalEHP', 'PhysicalMaximumHitTaken', 'FireMaximumHitTaken', 'ColdMaximumHitTaken', 'LightningMaximumHitTaken',
  'ChaosMaximumHitTaken', 'PhysicalDamageReduction', 'EffectiveMovementSpeedMod'];

/** Bindings of the EHP & max-hit card (present keys only, verbatim via fmtNum). */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
export function ehpBindings(summary) {
  return summaryBindings(summary).filter((b) => b.card === EHP_CARD);
}

/** Stats offered by the breakdown picker; `Minion.<key>` selects the minion actor (CAP-09 selector spelling). */
export const BREAKDOWN_STATS = ['Life', 'Mana', 'EnergyShield', 'Spirit', 'Armour', 'Evasion', 'TotalEHP', 'CombinedDPS', 'TotalDPS',
  'TotalDotDPS', 'FullDPS', 'IgniteDPS', 'BleedDPS', 'PoisonDPS', 'Minion.Life', 'Minion.EnergyShield', 'Minion.CombinedDPS'];
export const BREAKDOWN_ACTORS = ['player', 'minion'];
/** CAP-08 breakdown buckets in display order: response key → label. */
export const BREAKDOWN_BUCKETS = [['base', 'BASE'], ['inc', 'INC'], ['more', 'MORE'], ['override', 'override']];

/** Picker value → `{stat, actor}`: `Minion.Life` → `{stat: 'Life', actor: 'minion'}`; otherwise `actor` as chosen. */
// @spec CAP-13#5, CAP-11#5.3
export function parseStatChoice(choice, actor = 'player') {
  const s = String(choice ?? '').trim();
  const m = /^minion\.(.+)$/i.exec(s);
  return m ? { stat: m[1], actor: 'minion' } : { stat: s, actor: BREAKDOWN_ACTORS.includes(actor) ? actor : 'player' };
}

/** Display precision for a stat (CAP-13 §6.2): DPS and hits 1 decimal, everything else 2. */
// @spec CAP-13#6.2
export function statPrec(stat) {
  return /(DPS|AverageHit)$/.test(String(stat ?? '')) ? 1 : 2;
}

/**
 * Where a breakdown `source` points (CAP-13 §5: click a source to select the node, item or gem):
 * `{panel: 'tree', node}` | `{panel: 'items', slot}` | `{panel: 'skills', group, index}` | `{panel: 'config', var}` | null.
 */
// @spec CAP-13#5
export function sourceTarget(kind, ref) {
  if (ref === null || ref === undefined || ref === '') return null;
  const k = String(kind ?? '').toLowerCase();
  if (['tree_node', 'node', 'passive', 'keystone', 'notable'].includes(k)) {
    const node = normNodeId(typeof ref === 'object' ? ref.id ?? ref.node : ref);
    return node === null ? null : { panel: 'tree', node };
  }
  if (['item', 'rune', 'flask', 'charm', 'jewel'].includes(k)) {
    const slot = typeof ref === 'object' ? ref.slot : ref;
    return slot === undefined || slot === null ? null : { panel: 'items', slot: String(slot) };
  }
  if (['gem', 'skill', 'support'].includes(k)) {
    const group = typeof ref === 'object' ? ref.group : ref;
    return group === undefined || group === null ? null : { panel: 'skills', group: Number(group), index: typeof ref === 'object' ? ref.index : undefined };
  }
  if (k === 'config') return { panel: 'config', var: String(typeof ref === 'object' ? ref.var : ref) };
  return null;
}

/** A breakdown `source: {kind, ref}` → `{kind, ref, refText, target}`; null when absent. */
// @spec CAP-13#5
export function sourceInfo(src) {
  if (!src || typeof src !== 'object') return null;
  const kind = String(src.kind ?? '');
  const ref = src.ref;
  let refText = '';
  if (ref !== null && ref !== undefined) {
    if (typeof ref !== 'object') refText = String(ref);
    else if (ref.group !== undefined && ref.index !== undefined) refText = `group ${ref.group} · gem ${ref.index}`;
    else refText = JSON.stringify(ref);
  }
  return { kind, ref, refText, target: sourceTarget(kind, ref) };
}

/** `inputs` as `[{name, value}]` from a list or a name → value map. */
// @spec CAP-13#5
function breakdownInputs(inputs) {
  if (Array.isArray(inputs)) return inputs.map((x) => (x && typeof x === 'object' ? { name: String(x.name ?? x.key ?? ''), value: x.value } : { name: '', value: x }));
  if (inputs && typeof inputs === 'object') return Object.entries(inputs).map(([name, value]) => ({ name, value }));
  return [];
}

/**
 * One `breakdown_tree` node for display: `{node_id, label, depth, formula, value, inputs, buckets, rows, source,
 * children}`. Values are bindings over the response fields verbatim; buckets keep CAP-08 BASE/INC/MORE/override.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function breakdownNode(n, prec = 2, depth = 0) {
  const id = String(n?.node_id ?? n?.id ?? n?.label ?? '');
  const b = n?.buckets && typeof n.buckets === 'object' ? n.buckets : null;
  const bucketKey = (k) => (b && k in b ? k : b && k.toUpperCase() in b ? k.toUpperCase() : null);
  return {
    node_id: id, label: String(n?.label ?? n?.key ?? id), key: n?.key ?? '', depth, formula: n?.formula ?? '',
    value: bindValue(`${id}:value`, n?.value, prec),
    inputs: breakdownInputs(n?.inputs).map((x) => ({ name: x.name, ...bindValue(`${id}:input:${x.name}`, x.value, prec) })),
    buckets: BREAKDOWN_BUCKETS.filter(([k]) => bucketKey(k)).map(([k, label]) => ({ bucket: label, ...bindValue(`${id}:${k}`, b[bucketKey(k)], prec) })),
    rows: (Array.isArray(n?.rows) ? n.rows : []).map((r, i) => ({ mod: String(r?.mod ?? r?.label ?? r?.text ?? ''), ...bindValue(`${id}:row:${i}`, r?.value, prec), source: sourceInfo(r?.source) })),
    source: sourceInfo(n?.source),
    children: (Array.isArray(n?.children) ? n.children : []).map((c) => breakdownNode(c, prec, depth + 1)),
  };
}

/** `breakdown_tree` response → `{stat, actor, value, root}` with the root converted by {@link breakdownNode}. */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function breakdownView(result) {
  if (!result || typeof result !== 'object') return null;
  const root = result.root ?? result.tree ?? (result.node_id !== undefined ? result : null);
  const stat = String(result.stat ?? root?.key ?? '');
  const prec = statPrec(stat);
  return { stat, actor: String(result.actor ?? 'player'), value: bindValue('value', result.value ?? root?.value, prec), root: root ? breakdownNode(root, prec) : null };
}

/** Every node of a converted breakdown tree, depth first (for search / expand-all / tests). */
// @spec CAP-13#5
export function breakdownFlat(node) {
  return node ? [node, ...node.children.flatMap(breakdownFlat)] : [];
}

/**
 * The CAP-09 edit a canvas click makes (CAP-13 §5): an unallocated reachable node → `add_nodes` with its
 * `node_detail.path` in alloc `mode`; an allocated node the user allocated → `remove_nodes` of the node and its
 * `orphans_if_removed`. Granted / instilled / jewel / class-start nodes, unreachable nodes and nodes without a
 * detail give null.
 */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export function clickEdit(id, st, detail, mode = 0) {
  if (!st || !detail || detail.error) return null;
  if (st.allocated) {
    if (st.source && st.source !== 'allocated') return null;
    const orphans = Array.isArray(detail.orphans_if_removed) ? detail.orphans_if_removed : [];
    return makeEdit('remove_nodes', { ids: [...new Set([id, ...orphans])] });
  }
  if (st.reachable === false) return null;
  const path = Array.isArray(detail.path) ? detail.path : [];
  return makeEdit('add_nodes', { ids: [...new Set([...path, id])], mode });
}

/** Read params for the build or the session's current revision (`{build}` / `{build, session, revision}`). */
// @spec CAP-13#6.4, CAP-11#7.3
export function sessionReadParams(build, sess) {
  return sess ? { build, session: sess.id, revision: sess.revision } : { build };
}

/** Open an edit session → `{id, build, revision, snapshot_id, committed, history: [{revision, snapshot_id, edits, summary_delta}]}`. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function openEditSession(client, build) {
  const r = await client.sessionOpen(build);
  return { id: r.session, build: r.build_id ?? build, revision: r.revision, snapshot_id: r.snapshot_id, committed: null,
    history: [{ revision: r.revision, snapshot_id: r.snapshot_id, edits: [], summary_delta: null, diagnostics: [] }] };
}

// @spec CAP-13#6.4
function historyIndex(sess) { return sess ? sess.history.findIndex((x) => x.revision === sess.revision) : -1; }

/** True when the session pointer can move back (a revision before the current one is in the history). */
// @spec CAP-13#6.4, CAP-11#5.3
export function canUndo(sess) { return historyIndex(sess) > 0; }

/** True when the session pointer can move forward (an undone revision is still in the redo tail). */
// @spec CAP-13#6.4, CAP-11#5.3
export function canRedo(sess) {
  const i = historyIndex(sess);
  return i >= 0 && i < sess.history.length - 1;
}

/** `session_apply` of `edits` on the current revision; applying after an undo drops the redo tail (CAP-11 §5.3). */
// @spec CAP-13#6.4, CAP-11#5.3, CAP-11#5.5
export async function applySessionEdits(client, sess, edits) {
  const r = await client.sessionApply(sess.id, sess.revision, edits);
  sess.history.splice(historyIndex(sess) + 1);
  sess.history.push({ revision: r.revision, snapshot_id: r.snapshot_id, edits: structuredClone(edits), summary_delta: r.summary_delta ?? null, diagnostics: r.diagnostics ?? [] });
  sess.revision = r.revision;
  sess.snapshot_id = r.snapshot_id;
  return r;
}

/** `session_undo` / `session_redo` (`dir`): pointer move only; the history list is kept. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function stepSession(client, sess, dir) {
  const r = dir === 'redo' ? await client.sessionRedo(sess.id) : await client.sessionUndo(sess.id);
  sess.revision = r.revision;
  sess.snapshot_id = r.snapshot_id;
  return r;
}

/** `session_commit`: publish the current revision as the build's Snapshot; remembers what was committed. */
// @spec CAP-13#6.4, CAP-11#5.3
export async function commitEditSession(client, sess) {
  const r = await client.sessionCommit(sess.id);
  sess.committed = { revision: r.revision ?? sess.revision, snapshot_id: r.snapshot_id };
  return r;
}

/**
 * Send a Full DPS group choice along {@link fullDpsRoute}: a `set_fulldps` session edit on `sess` (opened on
 * demand) or the direct `set_fulldps` method → `{via, session, result}`.
 */
// @spec CAP-13#6.4, CAP-11#7.2, CAP-11#5.3
export async function sendFullDps(client, build, sess, groups) {
  const route = fullDpsRoute(client.caps);
  if (route.via === 'session') {
    const s = sess ?? await openEditSession(client, build);
    return { via: 'session', session: s, result: await applySessionEdits(client, s, [makeEdit('set_fulldps', { groups: [...groups] })]) };
  }
  if (route.via === 'set_fulldps') return { via: 'set_fulldps', session: sess ?? null, result: await client.setFullDps([...groups], build) };
  throw Object.assign(new Error(`Full DPS selection is ${unavailableLabel(route)}`), { code: 'unsupported' });
}

/** Ctrl/Cmd+Z → `undo`; Ctrl/Cmd+Y and Ctrl/Cmd+Shift+Z → `redo`; anything else → null. */
// @spec CAP-13#5, CAP-13#6.4
export function historyShortcut(ev) {
  if (!ev || !(ev.ctrlKey || ev.metaKey) || ev.altKey) return null;
  const k = String(ev.key ?? '').toLowerCase();
  if (k === 'z') return ev.shiftKey ? 'redo' : 'undo';
  if (k === 'y' && !ev.shiftKey) return 'redo';
  return null;
}

/** One CAP-09 edit as text: `add_nodes ids=13,14 mode=0`. */
// @spec CAP-13#5
export function editSummary(e) {
  if (!e || typeof e !== 'object') return String(e ?? '');
  const { kind, ...rest } = e;
  const parts = Object.entries(rest).map(([k, v]) => `${k}=${Array.isArray(v) ? v.join(',') : v !== null && typeof v === 'object' ? JSON.stringify(v) : String(v)}`);
  return [String(kind ?? '?'), ...parts].join(' ');
}

/** `DeltaResult` (`{delta, pct}`) → `[{stat, delta, pct}]` bindings in response order; `pct = null` shows "—" (CAP-13 §6.2). */
// @spec CAP-13#6.2, CAP-09#5
export function deltaCells(dr) {
  const d = dr?.delta && typeof dr.delta === 'object' ? dr.delta : {};
  const p = dr?.pct && typeof dr.pct === 'object' ? dr.pct : {};
  return Object.keys(d).map((stat) => ({ stat, delta: bindValue(`delta.${stat}`, d[stat], statPrec(stat)), pct: bindValue(`pct.${stat}`, p[stat] ?? null, 2) }));
}

/** History table rows: revision, current / committed flags, edit summaries and the engine's `summary_delta`. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4
export function historyRows(sess) {
  if (!sess) return [];
  return sess.history.map((x) => ({
    revision: x.revision, snapshot_id: x.snapshot_id, current: x.revision === sess.revision, committed: sess.committed?.revision === x.revision,
    edits: x.edits.map(editSummary), deltas: deltaCells(x.summary_delta),
  }));
}

/** `session_diff` → `{edits, paths, rows: [{stat, from, to, delta, pct}]}` with every number verbatim. */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
export function diffView(diff) {
  const od = diff?.output_deltas && typeof diff.output_deltas === 'object' ? diff.output_deltas : {};
  return {
    edits: (Array.isArray(diff?.edits) ? diff.edits : []).map(editSummary),
    paths: (Array.isArray(diff?.build_diff) ? diff.build_diff : []).map((x) => (typeof x === 'string' ? x : JSON.stringify(x))),
    rows: Object.entries(od).map(([stat, d]) => {
      const prec = statPrec(stat);
      return { stat, from: bindValue(`${stat}.from`, d?.from, prec), to: bindValue(`${stat}.to`, d?.to, prec),
        delta: bindValue(`${stat}.delta`, d?.delta, prec), pct: bindValue(`${stat}.pct`, d?.pct ?? null, 2) };
    }),
  };
}

/** Export formats with labels; GGG JSON / `.build` only when the server advertises them (`capabilities.export_formats`). */
export const EXPORT_FORMATS = [['xml', 'PoB2 XML'], ['code', 'Share code'], ['json', 'GGG JSON'], ['build', 'GGG .build']];

/** `export` params for the committed build (`revision` null) or a session revision (CAP-13 §6.4: no commit needed); unknown formats fall back to xml. */
// @spec CAP-13#6.4, CAP-11#7.2
export function exportParams(format, build, sess, revision) {
  const p = { format: EXPORT_FORMATS.some(([f]) => f === format) ? format : 'xml', build };
  if (sess && revision !== null && revision !== undefined) { p.session = sess.id; p.revision = revision; }
  return p;
}

/** The exported text of an `export` response (`xml`, `code`, or GGG `json` / `build` when advertised). */
// @spec CAP-13#5, CAP-11#7.2
export function exportText(r) {
  return exportPayload(r);
}

/** Download file name: `<label>[-rN].xml`, `.txt` (share code), `.json` (GGG JSON) or `.build`, filesystem-safe. */
// @spec CAP-13#5
export function exportFileName(label, format, revision) {
  const base = String(label ?? 'build').replace(/\.(xml|txt|json|pob)$/i, '').replace(/[^\w.-]+/g, '_').replace(/^_+|_+$/g, '') || 'build';
  const rev = revision === null || revision === undefined ? '' : `-r${revision}`;
  return `${base}${rev}.${format === 'code' ? 'txt' : format === 'json' ? 'json' : format === 'build' ? 'build' : 'xml'}`;
}

/** Run `export` through the SDK → `{format, text, revision, result}`. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
export async function runExport(client, format, build, sess, revision) {
  const r = await client.exportBuild(exportParams(format, build, sess, revision));
  return { format: r?.format ?? format, text: exportText(r), revision: r?.revision ?? null, session: r?.session ?? null, result: r };
}
