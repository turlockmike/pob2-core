<script lang="ts">
  import { engine, type Pob2EncyclopediaEntry, type Pob2EncyclopediaResult } from "$lib/engine.svelte";
  import { build } from "$lib/state/build.svelte";
  import { ui } from "$lib/state/ui.svelte";
  import Icon from "$lib/components/Icon.svelte";

  let query = $state("");
  let statusFilter = $state<string>("");
  let entries = $state<Pob2EncyclopediaEntry[]>([]);
  let total = $state(0);
  let patch = $state("1.0.0");
  let openId = $state("");
  let detail = $state<Pob2EncyclopediaEntry | null>(null);
  let trapInput = $state("");
  let trapRes = $state<Pob2EncyclopediaResult | null>(null);
  let loading = $state(false);

  async function search() {
    loading = true;
    try {
      const res = await engine.pob2Encyclopedia({
        query: query.trim() || undefined,
        status: statusFilter || undefined,
        limit: 40,
      });
      entries = res.results ?? [];
      total = res.total ?? entries.length;
      if (res.patch) patch = res.patch;
    } finally {
      loading = false;
    }
  }

  async function toggleTopic(id: string) {
    if (openId === id) {
      openId = "";
      detail = null;
      return;
    }
    openId = id;
    const res = await engine.pob2Encyclopedia({ topic: id });
    detail = res.entry ?? null;
  }

  async function checkTrap() {
    const q = trapInput.trim();
    if (!q) return;
    trapRes = await engine.pob2Encyclopedia({ check_trap: q });
  }

  $effect(() => {
    if (ui.encyclopediaOpen) void search();
  });

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && ui.encyclopediaOpen) ui.encyclopediaOpen = false;
  }
</script>

<svelte:window onkeydown={onKey} />

{#if ui.encyclopediaOpen}
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div class="backdrop" role="presentation" onclick={() => (ui.encyclopediaOpen = false)}>
    <div class="drawer" role="dialog" aria-modal="true" aria-label="PoE2 1.0 Encyclopedia" tabindex="-1" onclick={(e) => e.stopPropagation()}>
      <header class="dhead">
        <div>
          <h2>PoE2 {patch} Encyclopedia</h2>
          <span class="sub">Offline mechanics lookup &amp; PoE1 anti-hallucination trap checker</span>
        </div>
        <button class="xbtn" aria-label="Close" onclick={() => (ui.encyclopediaOpen = false)}>
          <Icon name="x" size={14} />
        </button>
      </header>

      <section class="trap">
        <div class="row">
          <input
            class="inp"
            type="text"
            placeholder='Check PoE1 trap (e.g. "Spell Suppression" or "Chaos bypasses ES")…'
            bind:value={trapInput}
            onkeydown={(e) => e.key === "Enter" && checkTrap()}
          />
          <button class="btn" disabled={!trapInput.trim()} onclick={checkTrap}>Check Trap</button>
        </div>
        {#if trapRes}
          {#if trapRes.ok && !(trapRes.traps?.length)}
            <div class="pill ok">OK · No PoE1 traps detected [PoE2 {trapRes.patch ?? patch}]</div>
          {:else}
            {#each trapRes.traps ?? [] as t}
              <div class="trapcard">
                <div class="row">
                  <span class="pill bad">{t.status}</span>
                  <strong>{t.title}</strong>
                  <span class="muted">({t.matched})</span>
                </div>
                <p>{t.correction}</p>
                <div class="cites">{t.citations.join(" · ")}</div>
              </div>
            {/each}
          {/if}
        {/if}
      </section>

      <section class="search">
        <div class="row">
          <input
            class="inp"
            type="search"
            placeholder="Search PoE2 1.0 mechanics (ward, flammability, deflect, remnants, flux)…"
            bind:value={query}
            onkeydown={(e) => e.key === "Enter" && search()}
          />
          <button class="btn" disabled={loading} onclick={search}>{loading ? "…" : "Search"}</button>
        </div>
        <div class="row">
          {#each [["", "All"], ["live", "Live"], ["redesigned", "Redesigned"], ["1.0", "1.0"], ["poe1-only", "PoE1-Only"]] as [val, label]}
            <button class="chipbtn" class:on={statusFilter === val} onclick={() => { statusFilter = val; void search(); }}>{label}</button>
          {/each}
          <span class="muted count">{entries.length} / {total}</span>
        </div>
      </section>

      <div class="list">
        {#each entries as e (e.id)}
          <article class="entry">
            <div class="erow">
              <strong>{e.title}</strong>
              <span class="pill" class:ok={e.status === "Live"} class:info={e.status === "Redesigned"} class:warn={e.status === "Coming1_0"} class:bad={e.status === "PoE1Only"}>{e.status}</span>
              <span class="muted">{e.category}</span>
              <button class="linkbtn" onclick={() => toggleTopic(e.id)}>{openId === e.id ? "Hide" : "Formula & Diff"}</button>
            </div>
            <p class="sum">{e.summary}</p>
            {#if openId === e.id && detail}
              <div class="det">
                {#if detail.poe2_formula}<div><strong>Formula:</strong> <code>{detail.poe2_formula}</code></div>{/if}
                {#if detail.poe1_difference}<div><strong>vs PoE1:</strong> {detail.poe1_difference}</div>{/if}
                {#if detail.engine_stats.length}
                  <div class="stat-links">
                    <span class="muted">Calcs:</span>
                    {#each detail.engine_stats as st}
                      <button
                        class="stat-chip"
                        title={`Open Calcs to inspect ${st}`}
                        onclick={() => {
                          build.view = "calcs";
                          ui.encyclopediaOpen = false;
                        }}
                      >{st}</button>
                    {/each}
                  </div>
                {/if}
                {#if detail.sources?.length}<div class="cites">{detail.sources.map((s) => `[PoE2 ${detail?.patch ?? e.patch}] ${s}`).join(" · ")}</div>{/if}
              </div>
            {/if}
          </article>
        {/each}
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop { position: fixed; inset: 0; background: var(--backdrop); z-index: 60; display: flex; justify-content: flex-end; }
  .drawer { width: min(560px, 92vw); height: 100%; background: var(--bg-1); border-left: 1px solid var(--line-1); display: flex; flex-direction: column; box-shadow: var(--shadow-modal); }
  .dhead { display: flex; align-items: center; justify-content: space-between; padding: 12px 16px; border-bottom: 1px solid var(--line-0); }
  .dhead h2 { margin: 0; font-size: var(--fs-md); color: var(--fg-0); }
  .sub { font-size: var(--fs-xs); color: var(--fg-2); }
  .xbtn { border: 0; background: transparent; color: var(--fg-2); padding: 6px; border-radius: var(--r-1); cursor: pointer; }
  .xbtn:hover { background: var(--bg-hover); color: var(--fg-0); }
  .trap, .search { padding: 10px 16px; border-bottom: 1px solid var(--line-0); display: flex; flex-direction: column; gap: 8px; }
  .row { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .inp { flex: 1; min-width: 180px; background: var(--bg-0); color: var(--fg-0); border: 1px solid var(--line-1); border-radius: var(--r-1); padding: 5px 8px; font-size: var(--fs-xs); }
  .btn { border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-0); padding: 5px 10px; border-radius: var(--r-1); font-size: var(--fs-xs); cursor: pointer; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); }
  .chipbtn { border: 1px solid var(--line-0); background: var(--bg-0); color: var(--fg-2); padding: 2px 8px; border-radius: 999px; font-size: 11px; cursor: pointer; }
  .chipbtn.on { background: var(--bg-active); color: var(--fg-0); border-color: var(--line-2); }
  .count { margin-left: auto; }
  .list { flex: 1; overflow: auto; padding: 10px 16px 20px; display: flex; flex-direction: column; gap: 8px; }
  .entry { background: var(--bg-0); border: 1px solid var(--line-0); border-radius: var(--r-1); padding: 9px 11px; display: flex; flex-direction: column; gap: 5px; }
  .erow { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: var(--fs-xs); }
  .linkbtn { margin-left: auto; border: 0; background: transparent; color: var(--focus); font-size: 11px; cursor: pointer; }
  .sum { margin: 0; font-size: var(--fs-xs); color: var(--fg-1); line-height: 1.4; }
  .det { border-top: 1px solid var(--line-0); padding-top: 6px; display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-xs); color: var(--fg-1); }
  .det code { font-family: var(--font-mono); color: var(--c-spirit); }
  .trapcard { background: color-mix(in oklch, var(--bad) 10%, var(--bg-0)); border: 1px solid color-mix(in oklch, var(--bad) 45%, transparent); border-radius: var(--r-1); padding: 8px 10px; font-size: var(--fs-xs); display: flex; flex-direction: column; gap: 4px; }
  .trapcard p { margin: 0; color: var(--fg-0); }
  .cites { font-size: 11px; color: var(--fg-3); }
  .muted { color: var(--fg-2); font-size: 11px; }
  .pill { font-size: 11px; padding: 1px 7px; border-radius: 999px; border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-1); }
  .pill.ok { color: var(--ok); border-color: color-mix(in oklch, var(--ok) 45%, transparent); }
  .pill.info { color: var(--focus); border-color: color-mix(in oklch, var(--focus) 45%, transparent); }
  .pill.warn { color: var(--warn); border-color: color-mix(in oklch, var(--warn) 45%, transparent); }
  .pill.bad { color: var(--bad); border-color: color-mix(in oklch, var(--bad) 50%, transparent); }
  .stat-links { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
  .stat-chip { border: 1px solid var(--line-1); background: var(--bg-2); color: var(--focus); font-family: var(--font-mono); font-size: 11px; padding: 1px 6px; border-radius: 999px; cursor: pointer; }
  .stat-chip:hover { background: var(--bg-hover); }
</style>
