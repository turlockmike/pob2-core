<script lang="ts">
  import { engine, type Pob2ComboResult, type Pob2OptimizeResult } from "$lib/engine.svelte";
  import { build } from "$lib/state/build.svelte";
  import { scrollHint } from "$lib/scroll-hint";

  let aplText = $state("");
  let windowSec = $state(30);
  let prebuff = $state(false);
  let combo = $state<Pob2ComboResult | null>(null);
  let comboLoading = $state(false);
  let comboErr = $state<string | null>(null);

  let optStat = $state("FullDPS");
  let optGroup = $state(1);
  let optPoints = $state(2);
  let optGate = $state(true);
  let opt = $state<Pob2OptimizeResult | null>(null);
  let optLoading = $state(false);
  let optErr = $state<string | null>(null);
  let applying = $state(false);

  const OPT_STATS = ["FullDPS", "CombinedDPS", "TotalEHP", "Life", "EnergyShield", "IL"];

  const groups = $derived(build.skills?.socketGroups ?? []);
  $effect(() => {
    const main = build.info?.mainSocketGroup;
    if (main && optGroup === 1 && groups.some((g) => g.index === main)) {
      optGroup = main;
    }
  });

  const fmt = (v: number | null | undefined, digits = 1): string => {
    if (v === null || v === undefined || !Number.isFinite(v)) return "—";
    return v.toLocaleString(undefined, { maximumFractionDigits: digits, minimumFractionDigits: digits === 0 ? 0 : Math.min(digits, 1) });
  };

  async function runCombo(useCustomApl: boolean) {
    if (!build.loaded) return;
    comboLoading = true;
    comboErr = null;
    try {
      const res = await engine.pob2Combo({
        window: windowSec,
        prebuff,
        ...(useCustomApl && aplText.trim() ? { apl: aplText.trim() } : {}),
      });
      combo = res;
      if (!useCustomApl && res.apl_text) aplText = res.apl_text;
    } catch (e) {
      comboErr = String(e);
    } finally {
      comboLoading = false;
    }
  }

  async function runOptimize(kind: "links" | "respec") {
    if (!build.loaded) return;
    optLoading = true;
    optErr = null;
    try {
      opt = await engine.pob2Optimize({
        kind,
        stat: optStat,
        gate: optGate,
        ...(kind === "links" ? { group: optGroup } : { points: optPoints }),
      });
    } catch (e) {
      optErr = String(e);
    } finally {
      optLoading = false;
    }
  }

  async function applyOptimizerEdits() {
    if (!opt?.edits?.length) return;
    applying = true;
    try {
      await build.run(() => engine.pob2ApplyEdits(opt!.edits));
      build.say(`Applied ${opt.kind} optimization (+${fmt(opt.delta, 1)} ${opt.stat})`);
    } finally {
      applying = false;
    }
  }

  const nodeLabel = $derived.by(() => {
    const map = new Map<string, string>();
    for (const n of combo?.graph?.nodes ?? []) map.set(n.id, n.label);
    return map;
  });
</script>

<div class="page scroll-hint" {@attach scrollHint}>
  <!-- Section 1: Auto-Combo & APL -->
  <section class="card">
    <div class="chead">
      <div>
        <h1>Auto-Combo &amp; Action Priority List (APL)</h1>
        <span class="sub">CAP-08 §6.10 · Measured Producer → Consumer DPS graph &amp; deterministic event timeline</span>
      </div>
      <div class="row">
        <label class="fld">Window
          <input class="numin" type="number" min="5" max="300" bind:value={windowSec} /> s
        </label>
        <label class="fld"><input type="checkbox" bind:checked={prebuff} /> Prebuff</label>
        <button class="btn primary" disabled={comboLoading} onclick={() => runCombo(false)}>
          {comboLoading ? "Running…" : "Run Auto-Combo"}
        </button>
        <button class="btn" disabled={comboLoading || !aplText.trim()} onclick={() => runCombo(true)}>
          Run Custom APL
        </button>
      </div>
    </div>

    <textarea
      class="apl"
      rows="4"
      spellcheck="false"
      placeholder='cast "Frost Bomb" if exposure.remaining < 1.0'
      bind:value={aplText}
    ></textarea>

    {#if comboErr}<div class="err">{comboErr}</div>{/if}

    {#if combo}
      <div class="kpis">
        <div class="kpi"><span>Sustained Rotation DPS</span><strong class="mono">{fmt(combo.sustained_dps, 1)}</strong></div>
        <div class="kpi"><span>Burst Window ({combo.burst_window}s)</span><strong class="mono">{fmt(combo.burst_dps, 1)}</strong></div>
        <div class="kpi"><span>Static Full DPS</span><strong class="mono">{fmt(combo.static_full_dps, 1)}</strong></div>
        <div class="kpi"><span>Memoized States</span><strong class="mono">{combo.memo.states} ({combo.memo.masks} masks · {fmt(combo.memo.cold_ms, 0)} ms)</strong></div>
      </div>

      <div class="grid2">
        <div>
          <h3>Producer → Consumer Graph ({combo.graph.edges.length} edges)</h3>
          {#if combo.graph.edges.length}
            <table class="tbl">
              <thead><tr><th>From</th><th>Kind</th><th>To</th><th class="r">Measured DPS</th></tr></thead>
              <tbody>
                {#each combo.graph.edges as e}
                  <tr>
                    <td>{nodeLabel.get(e.from) ?? e.from}</td>
                    <td><span class="pill">{e.kind}</span></td>
                    <td>{nodeLabel.get(e.to) ?? e.to}</td>
                    <td class="r mono" class:oktxt={e.dps > 0} class:badtxt={e.dps < 0}>{fmt(e.dps, 1)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {:else}
            <p class="muted">No producer → consumer edges detected for this build.</p>
          {/if}
        </div>

        <div>
          <h3>Per-Skill Combo Attribution</h3>
          <table class="tbl">
            <thead><tr><th>Skill</th><th>Roles</th><th class="r">Casts</th><th class="r">Uptime</th><th class="r">Direct</th><th class="r">Enabled</th><th class="r">Actor</th></tr></thead>
            <tbody>
              {#each combo.skills as sk}
                <tr>
                  <td><strong>{sk.name}</strong></td>
                  <td class="muted">{sk.roles.join(", ") || "—"}</td>
                  <td class="r mono">{sk.casts}</td>
                  <td class="r mono">{(sk.uptime * 100).toFixed(0)}%</td>
                  <td class="r mono">{fmt(sk.direct_dps, 0)}</td>
                  <td class="r mono oktxt">{fmt(sk.enabled_dps, 0)}</td>
                  <td class="r mono">{fmt(sk.actor_dps, 0)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </div>

      {#if combo.timeline.length}
        <details class="tl">
          <summary>Timeline preview ({combo.timeline.length} events)</summary>
          <div class="tl-grid mono">
            {#each combo.timeline.slice(0, 40) as ev}
              <span>{ev.t.toFixed(2)}s</span>
              <span class="pill">{ev.action}</span>
              <span>{ev.skill ?? "—"}</span>
              <span class="r">{ev.duration.toFixed(2)}s</span>
            {/each}
          </div>
        </details>
      {/if}
    {/if}
  </section>

  <!-- Section 2: Multi-Slot Optimizers -->
  <section class="card">
    <div class="chead">
      <div>
        <h2>5-Link Support &amp; K-Point Tree Respec Optimizers</h2>
        <span class="sub">CAP-09 §14 · Deterministic beam search &amp; connected passive respec with Red-Flag gating</span>
      </div>
      <div class="row">
        <label class="fld">Stat
          <select class="select" bind:value={optStat}>
            {#each OPT_STATS as st}<option value={st}>{st}</option>{/each}
          </select>
        </label>
        <label class="fld">Group
          <select class="select" bind:value={optGroup}>
            {#each groups as g}<option value={g.index}>#{g.index} {g.displayLabel}</option>{/each}
          </select>
        </label>
        <label class="fld">Respec K
          <input class="numin" type="number" min="1" max="20" bind:value={optPoints} />
        </label>
        <label class="fld"><input type="checkbox" bind:checked={optGate} /> Gate Red Flags</label>
        <button class="btn primary" disabled={optLoading} onclick={() => runOptimize("links")}>
          {optLoading ? "Solving…" : "Optimize Links"}
        </button>
        <button class="btn primary" disabled={optLoading} onclick={() => runOptimize("respec")}>
          {optLoading ? "Solving…" : "Optimize Respec"}
        </button>
      </div>
    </div>

    {#if optErr}<div class="err">{optErr}</div>{/if}

    {#if opt}
      <div class="kpis">
        <div class="kpi"><span>Before ({opt.stat})</span><strong class="mono">{fmt(opt.before, 1)}</strong></div>
        <div class="kpi"><span>After ({opt.stat})</span><strong class="mono">{fmt(opt.after, 1)}</strong></div>
        <div class="kpi"><span>Delta</span><strong class="mono" class:oktxt={opt.delta > 0}>{opt.delta >= 0 ? "+" : ""}{fmt(opt.delta, 1)}</strong></div>
        <div class="kpi"><span>Evaluated</span><strong class="mono">{opt.evaluated} states</strong></div>
      </div>

      {#if opt.links}
        <div class="optbox">
          <div><strong>Group #{opt.links.group} ({opt.links.skill})</strong></div>
          <div class="muted">Original: {opt.links.original.join(" + ") || "(none)"}</div>
          <div>Recommended: <strong class="oktxt">{opt.links.best.join(" + ") || "(unchanged)"}</strong></div>
          {#if opt.links.lineage_elsewhere.length}
            <div class="muted">Lineage used in other groups: {opt.links.lineage_elsewhere.join(", ")}</div>
          {/if}
        </div>
      {/if}

      {#if opt.respec}
        <div class="optbox">
          <div><strong>K={opt.respec.points} Tree Respec</strong> · {opt.respec.connected ? "Connected" : "Disconnected"} · {opt.respec.points_before} → {opt.respec.points_after} pts</div>
          {#if opt.improved}
            <div>Refund: <span class="badtxt">{opt.respec.removed.map((n) => `${n.name} (${fmt(n.step, 0)})`).join(", ")}</span></div>
            <div>Allocate: <span class="oktxt">{opt.respec.added.map((n) => `${n.name} (+${fmt(n.step, 0)})`).join(", ")}</span></div>
          {:else}
            <div class="muted">Current allocation is already optimal for this budget.</div>
          {/if}
        </div>
      {/if}

      <div class="row">
        <button class="btn apply" disabled={applying || !opt.improved || !opt.edits.length} onclick={applyOptimizerEdits}>
          {applying ? "Applying…" : "Apply to Build (Undoable)"}
        </button>
        {#each opt.red_flags as rf}
          <span class="pill bad">{rf.code}: {rf.message}</span>
        {/each}
      </div>
    {/if}
  </section>
</div>

<style>
  .page { flex: 1; overflow: auto; padding: 16px 20px 28px; display: flex; flex-direction: column; gap: 16px; }
  .card { background: var(--bg-1); border: 1px solid var(--line-0); border-radius: var(--r-2); padding: 14px 16px; display: flex; flex-direction: column; gap: 12px; }
  .chead { display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: 10px; }
  h1, h2 { margin: 0; font-size: var(--fs-md); color: var(--fg-0); }
  h3 { margin: 0 0 6px; font-size: var(--fs-sm); color: var(--fg-1); }
  .sub { font-size: var(--fs-xs); color: var(--fg-2); }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .fld { display: inline-flex; align-items: center; gap: 5px; font-size: var(--fs-xs); color: var(--fg-2); }
  .numin { width: 54px; padding: 3px 6px; background: var(--bg-0); color: var(--fg-0); border: 1px solid var(--line-1); border-radius: var(--r-1); font-family: var(--font-mono); font-size: var(--fs-xs); }
  .apl { width: 100%; resize: vertical; background: var(--bg-0); color: var(--fg-0); border: 1px solid var(--line-1); border-radius: var(--r-1); padding: 8px; font-family: var(--font-mono); font-size: var(--fs-xs); }
  .btn { border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-0); padding: 5px 12px; border-radius: var(--r-1); font-size: var(--fs-xs); cursor: pointer; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); }
  .btn.primary { border-color: color-mix(in oklch, var(--focus) 55%, var(--line-1)); }
  .btn.apply { border-color: color-mix(in oklch, var(--ok) 60%, var(--line-1)); color: var(--ok); font-weight: 600; }
  .btn:disabled { opacity: 0.5; cursor: default; }
  .kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 8px; }
  .kpi { background: var(--bg-2); border: 1px solid var(--line-0); border-radius: var(--r-1); padding: 8px 10px; display: flex; flex-direction: column; gap: 2px; }
  .kpi span { font-size: var(--fs-xs); color: var(--fg-2); }
  .kpi strong { font-size: var(--fs-md); color: var(--fg-0); }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(360px, 1fr)); gap: 14px; }
  .tbl { width: 100%; border-collapse: collapse; font-size: var(--fs-xs); }
  .tbl th, .tbl td { padding: 4px 6px; border-bottom: 1px solid var(--line-0); text-align: left; }
  .tbl th { color: var(--fg-3); font-weight: 500; }
  .r { text-align: right !important; }
  .mono { font-family: var(--font-mono); }
  .muted { color: var(--fg-2); font-size: var(--fs-xs); }
  .oktxt { color: var(--ok); }
  .badtxt { color: var(--bad); }
  .pill { font-size: 11px; padding: 1px 6px; border-radius: 999px; border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-1); }
  .pill.bad { color: var(--bad); border-color: color-mix(in oklch, var(--bad) 50%, transparent); }
  .optbox { background: var(--bg-2); border: 1px solid var(--line-0); border-radius: var(--r-1); padding: 10px 12px; display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-xs); }
  .tl summary { cursor: pointer; font-size: var(--fs-xs); color: var(--fg-2); }
  .tl-grid { display: grid; grid-template-columns: 56px 64px 1fr 54px; gap: 3px 8px; padding-top: 8px; font-size: 11px; }
  .err { color: var(--bad); font-size: var(--fs-xs); }
</style>
