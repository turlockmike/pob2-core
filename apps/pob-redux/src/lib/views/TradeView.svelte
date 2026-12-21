<script lang="ts">
  import { scrollHint } from "$lib/scroll-hint";
  import { keepScroll } from "$lib/view-memory";
  import { writeText } from "@tauri-apps/plugin-clipboard-manager";
  import {
    engine,
    type TradeSlotAffixesResponse,
    type TradeSlotImpact,
    type TradeSlotImpactsResponse,
    type WeightedTradeLinkResponse,
  } from "$lib/engine.svelte";
  import { build } from "$lib/state/build.svelte";
  import { tradeWindow } from "$lib/state/trade.svelte";
  import TraderWindow from "$lib/components/TraderWindow.svelte";
  import Icon from "$lib/components/Icon.svelte";
  import { formatNumber } from "$lib/i18n/format";

  type TradeMode = "damage" | "balanced" | "survival";

  const RARITY_COLOR: Record<string, string> = {
    UNIQUE: "var(--c-unique)",
    RARE: "var(--c-rare)",
    MAGIC: "var(--c-magic)",
    NORMAL: "var(--c-normal)",
    RELIC: "var(--c-gem)",
  };

  let impacts = $state<TradeSlotImpactsResponse>({ baseDps: 0, baseEhp: 0, slots: [] });
  let selectedSlot = $state<string>("Ring 1");
  let mode = $state<TradeMode>("balanced");
  let leagues = $state<Array<{ id: string; text: string }>>([
    { id: "Conquerors of Wraeclast", text: "Conquerors of Wraeclast" },
    { id: "HC Conquerors of Wraeclast", text: "HC Conquerors of Wraeclast" },
    { id: "Standard", text: "Standard" },
  ]);
  let league = $state<string>("Conquerors of Wraeclast");
  let maxPrice = $state<number>(4);
  let debouncedMaxPrice = $state<number>(4);
  let currency = $state<string>("divine");
  let fluxEnabled = $state<boolean>(true);
  let upgradesOnly = $state(true);
  let affixes = $state<TradeSlotAffixesResponse | null>(null);
  let weightPreview = $state<WeightedTradeLinkResponse | null>(null);
  let weightPreviewKey = $state<string>("");
  let loadingWeights = $state(false);
  let loadingSlots = $state(false);
  let loadingMods = $state(false);
  let searching = $state(false);
  let note = $state<string | null>(null);
  let error = $state<string | null>(null);
  let traderOpen = $state(false);

  $effect(() => {
    engine
      .tradeLeagues()
      .then((res) => {
        if (res.leagues?.length) {
          leagues = res.leagues;
          if (!res.leagues.some((l) => l.id === league)) {
            league = res.leagues[0].id;
          }
        }
      })
      .catch(() => {});
  });

  $effect(() => {
    const val = maxPrice;
    const t = setTimeout(() => {
      debouncedMaxPrice = Number.isFinite(val) && val > 0 ? val : 0;
    }, 300);
    return () => clearTimeout(t);
  });

  let impactSeq = 0;
  $effect(() => {
    void build.rev;
    if (!build.loaded) {
      impacts = { baseDps: 0, baseEhp: 0, slots: [] };
      return;
    }
    const seq = ++impactSeq;
    loadingSlots = true;
    error = null;
    engine
      .tradeSlotImpacts()
      .then((res) => {
        if (seq !== impactSeq) return;
        impacts = res;
        if (res.slots.length && !res.slots.some((s) => s.slot === selectedSlot)) {
          const weak = res.slots.find((s) => s.weakest);
          selectedSlot = weak?.slot ?? res.slots[0].slot;
        }
      })
      .catch((e) => {
        if (seq === impactSeq) error = String(e);
      })
      .finally(() => {
        if (seq === impactSeq) loadingSlots = false;
      });
  });

  let affixSeq = 0;
  $effect(() => {
    void build.rev;
    const slot = selectedSlot;
    const m = mode;
    const uo = upgradesOnly;
    if (!build.loaded || !slot) {
      affixes = null;
      return;
    }
    const seq = ++affixSeq;
    loadingMods = true;
    engine
      .tradeSlotAffixes(slot, m, uo)
      .then((res) => {
        if (seq !== affixSeq) return;
        affixes = res;
      })
      .catch((e) => {
        if (seq === affixSeq) error = String(e);
      })
      .finally(() => {
        if (seq === affixSeq) loadingMods = false;
      });
  });

  const activeImpact = $derived<TradeSlotImpact | null>(
    impacts.slots.find((s) => s.slot === selectedSlot) ?? null,
  );

  function fmtPct(v: number): string {
    if (!Number.isFinite(v) || Math.abs(v) < 0.05) return "0%";
    const sign = v > 0 ? "+" : "";
    return `${sign}${formatNumber(v, { maximumFractionDigits: 1 })}%`;
  }

  function buildWeightKey(
    rev: number,
    slot: string,
    m: TradeMode,
    lg: string,
    mp: number,
    cur: string,
    fx: boolean,
  ): string {
    return `${rev}|${slot}|${m}|${lg}|${mp}|${cur}|${fx}`;
  }

  let weightSeq = 0;
  $effect(() => {
    const rev = build.rev;
    const slot = selectedSlot;
    const m = mode;
    const lg = league;
    const mp = debouncedMaxPrice;
    const cur = currency;
    const fx = fluxEnabled;
    note = null;
    weightPreview = null;
    weightPreviewKey = "";
    if (!build.loaded || !slot || slot.startsWith("Jewel ")) {
      loadingWeights = false;
      return;
    }
    const key = buildWeightKey(rev, slot, m, lg, mp, cur, fx);
    const seq = ++weightSeq;
    loadingWeights = true;
    engine
      .weightedTradeLink({
        slot,
        mode: m,
        league: lg,
        max_price: mp > 0 ? mp : undefined,
        currency: cur,
        flux: fx,
        realm: "poe2",
      })
      .then((res) => {
        if (seq === weightSeq) {
          weightPreview = res;
          weightPreviewKey = key;
        }
      })
      .catch((e) => {
        if (seq === weightSeq) {
          weightPreview = null;
          error = String(e);
        }
      })
      .finally(() => {
        if (seq === weightSeq) loadingWeights = false;
      });
  });

  const previewIsFresh = $derived(
    !loadingWeights &&
      !!weightPreview?.tradeUrl &&
      weightPreviewKey ===
        buildWeightKey(build.rev, selectedSlot, mode, league, debouncedMaxPrice, currency, fluxEnabled),
  );

  async function copyWeightedUrl() {
    if (!previewIsFresh || !weightPreview?.tradeUrl) return;
    await writeText(weightPreview.tradeUrl).catch(() => {});
    note = weightPreview.weighted
      ? `Weighted Trade2 URL copied for ${weightPreview.slot} (${weightPreview.league}).`
      : `Category Trade2 URL copied for ${weightPreview.slot} (${weightPreview.league}).`;
  }

  async function searchTrade() {
    if (!affixes || searching) return;
    searching = true;
    note = null;
    error = null;
    const targetMp = Number.isFinite(maxPrice) && maxPrice > 0 ? maxPrice : 0;
    debouncedMaxPrice = targetMp;
    const targetKey = buildWeightKey(build.rev, affixes.slot, mode, league, targetMp, currency, fluxEnabled);
    try {
      const res =
        previewIsFresh && weightPreview && weightPreviewKey === targetKey
          ? weightPreview
          : await engine.weightedTradeLink({
              slot: affixes.slot,
              mode,
              league,
              max_price: targetMp > 0 ? targetMp : undefined,
              currency,
              flux: fluxEnabled,
              realm: "poe2",
            });
      weightPreview = res;
      weightPreviewKey = targetKey;
      await writeText(res.tradeUrl).catch(() => {});
      await tradeWindow.open(res.tradeUrl);
      if (res.weighted === false) {
        note = `Opened category Trade2 search for ${affixes.slot} (${league}; marginal weights not supported for this slot, URL copied).`;
      } else {
        note = `Opened ${res.fluxEnabled ? "Flux-aware " : ""}weighted search for ${affixes.slot} (${league}, URL copied).`;
      }
    } catch (e) {
      error = String(e);
    } finally {
      searching = false;
    }
  }
</script>

<div class="page">
  <aside class="rail scroll-hint" {@attach scrollHint} {@attach keepScroll("trade:slots")}>
    <div class="rail-head">
      <span class="label">Slots</span>
      <span class="dim small num">{impacts.slots.length}</span>
    </div>
    {#if loadingSlots && !impacts.slots.length}
      <div class="dim small pad">Scoring slot impact...</div>
    {/if}
    {#each impacts.slots as s (s.slot)}
      <button
        class="scard"
        class:sel={selectedSlot === s.slot}
        onclick={() => (selectedSlot = s.slot)}
      >
        <div class="scard-top">
          <span class="iname" style:color={RARITY_COLOR[s.rarity] ?? "var(--fg-0)"}>{s.itemName}</span>
          {#if s.weakest}
            <span class="weak-pill">Weakest</span>
          {/if}
        </div>
        <div class="scard-sub">
          <span class="dim small">{s.slot}</span>
          <span class="deltas num">
            <span class:neg={s.damageDeltaPct < -0.05} class:pos={s.damageDeltaPct > 0.05}>
              Damage {fmtPct(s.damageDeltaPct)}
            </span>
            <span class="dim">·</span>
            <span class:neg={s.ehpDeltaPct < -0.05} class:pos={s.ehpDeltaPct > 0.05}>
              EHP {fmtPct(s.ehpDeltaPct)}
            </span>
          </span>
        </div>
      </button>
    {/each}
    {#if !loadingSlots && !impacts.slots.length}
      <div class="dim small pad">Equip gear items to analyse upgrade impact.</div>
    {/if}
  </aside>

  <section class="main scroll-hint" {@attach scrollHint} {@attach keepScroll("trade:finder")}>
    <div class="toolbar">
      <div class="seg" role="group" aria-label="Score mode">
        <button class="seg-btn" class:on={mode === "damage"} onclick={() => (mode = "damage")}>Damage</button>
        <button class="seg-btn" class:on={mode === "balanced"} onclick={() => (mode = "balanced")}>Balanced</button>
        <button class="seg-btn" class:on={mode === "survival"} onclick={() => (mode = "survival")}>Survival</button>
      </div>
      <select class="tselect" bind:value={league} aria-label="League">
        {#each leagues as lg (lg.id)}
          <option value={lg.id}>{lg.text}</option>
        {/each}
      </select>
      <div class="budget-ctl" title="Max buyout price">
        <span class="dim small">Max</span>
        <input class="tnum" type="number" min="0" step="1" bind:value={maxPrice} />
        <select class="tselect sm" bind:value={currency} aria-label="Currency">
          <option value="divine">Div</option>
          <option value="chaos">Chaos</option>
          <option value="exalted">Ex</option>
        </select>
      </div>
      <label class="chk small flux-toggle" title="Collapse Fire/Cold/Lightning Res into Fluxable Total Ele Res and require Uncorrupted">
        <input type="checkbox" bind:checked={fluxEnabled} />
        <span>Flux arbitrage</span>
      </label>
      <label class="chk small">
        <input type="checkbox" bind:checked={upgradesOnly} />
        Upgrades only
      </label>
      <span class="grow"></span>
      {#if previewIsFresh}
        <button class="btn sm ghost" onclick={copyWeightedUrl}>
          <Icon name="copy" size={13} />
          <span>Copy link</span>
        </button>
      {/if}
      <button class="btn sm ghost" onclick={() => (traderOpen = true)}>
        <Icon name="storefront" size={13} />
        <span>Trader window</span>
      </button>
      <button class="btn sm primary" disabled={!affixes || searching} onclick={searchTrade}>
        <Icon name="magnifying-glass" size={13} />
        <span>{searching ? "Searching..." : "Weighted Trade2"}</span>
      </button>
    </div>

    {#if note}
      <div class="banner ok">{note}</div>
    {/if}
    {#if error}
      <div class="banner err">{error}</div>
    {/if}

    {#if affixes}
      <div class="content">
        <section class="current-card">
          <div class="cur-head">
            <div>
              <div class="cur-name" style:color={RARITY_COLOR[affixes.rarity] ?? "var(--fg-0)"}>{affixes.itemName}</div>
              <div class="dim small">{affixes.slot} · {affixes.baseName}</div>
            </div>
            {#if activeImpact}
              <div class="cur-impact num">
                <span>Remove impact: <b>{fmtPct(activeImpact.damageDeltaPct)}</b> DPS · <b>{fmtPct(activeImpact.ehpDeltaPct)}</b> EHP</span>
              </div>
            {/if}
          </div>
          {#if affixes.currentMods.length}
            <div class="cur-mods">
              {#each affixes.currentMods as cm, i (`${cm.text}:${i}`)}
                <div class="cmod">
                  <span>{cm.text}</span>
                </div>
              {/each}
            </div>
          {/if}
        </section>

        {#if weightPreview?.weights?.length}
          <section class="weights-card">
            <div class="mods-head">
              <div class="wtitle">
                <span class="label">Engine Weighted Sum</span>
                {#if weightPreview.fluxEnabled}
                  <span
                    class="flux-pill"
                    title={`Live Flux prices — Blazing ${weightPreview.fluxPricesC?.blazing ?? 1.8}c · Crackling ${weightPreview.fluxPricesC?.crackling ?? 1.9}c · Chilling ${weightPreview.fluxPricesC?.chilling ?? 2.4}c · Void ${weightPreview.fluxPricesC?.void ?? 3.0}c`}
                  >
                    Flux ON · Blazing {weightPreview.fluxPricesC?.blazing ?? 1.8}c · Void {weightPreview.fluxPricesC?.void ?? 3.0}c
                  </span>
                {/if}
              </div>
              <span class="dim small num">
                min {weightPreview.minWeight ?? 120} · {weightPreview.weights.length} stats
                {#if loadingWeights} · Recalculating...{/if}
              </span>
            </div>
            {#if weightPreview.hardFilters?.length}
              <div class="hfilters">
                {#each weightPreview.hardFilters as hf (hf)}
                  <span class="hchip">{hf}</span>
                {/each}
              </div>
            {/if}
            <div class="wgrid">
              {#each weightPreview.weights as wt (`${wt.id}:${wt.label}`)}
                <div class="wrow">
                  <span class="wlabel">{wt.label}</span>
                  <span class="wreason dim small">{wt.reason}</span>
                  <span class="wval num">×{wt.weight}</span>
                </div>
              {/each}
            </div>
          </section>
        {:else if selectedSlot.startsWith("Jewel ")}
          <section class="weights-card">
            <div class="mods-head">
              <span class="label">Jewel Socket</span>
              <span class="dim small">Weighted Trade2 opens an unweighted category search for jewel sockets.</span>
            </div>
          </section>
        {:else if weightPreview?.weighted === false && weightPreview.error}
          <section class="weights-card">
            <div class="mods-head">
              <span class="label">Unweighted Fallback</span>
              <span class="dim small">{weightPreview.error}</span>
            </div>
          </section>
        {/if}

        <section class="mods-card">
          <div class="mods-head">
            <span class="label">Single-Affix Impact Probes</span>
            <span class="dim small num">
              {affixes.modifiers.length} candidate affixes
              {#if loadingMods} · Updating...{/if}
            </span>
          </div>
          <div class="mods-table">
            <div class="mrow head dim small">
              <span></span>
              <span>Modifier</span>
              <span class="r">Damage</span>
              <span class="r">EHP</span>
            </div>
            {#each affixes.modifiers as md (md.text)}
              <div class="mrow">
                <span class="dim small">·</span>
                <span class="mtext">{md.text}</span>
                <span class="r num" class:pos={md.damagePct > 0.05} class:neg={md.damagePct < -0.05}>{fmtPct(md.damagePct)}</span>
                <span class="r num" class:pos={md.ehpPct > 0.05} class:neg={md.ehpPct < -0.05}>{fmtPct(md.ehpPct)}</span>
              </div>
            {/each}
            {#if !affixes.modifiers.length && !loadingMods}
              <div class="dim small pad">No positive upgrades in this mode. Uncheck "Upgrades only" to view all affixes.</div>
            {/if}
          </div>
        </section>
      </div>
    {:else if !loadingMods}
      <div class="empty dim">Select a slot on the left to inspect upgrade affixes.</div>
    {/if}
  </section>
</div>

{#if traderOpen}
  <TraderWindow focusSlot={selectedSlot} onclose={() => (traderOpen = false)} />
{/if}

<style>
  .page {
    flex: 1;
    display: grid;
    grid-template-columns: 320px minmax(0, 1fr);
    min-height: 0;
    background: var(--bg-0);
  }
  .rail {
    border-right: 1px solid var(--line-0);
    background: var(--bg-1);
    overflow-y: auto;
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rail-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 2px 4px 6px;
    border-bottom: 1px solid var(--line-0);
  }
  .scard {
    appearance: none;
    text-align: left;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 9px 10px;
    border: 1px solid var(--line-1);
    border-radius: var(--r-2);
    background: var(--bg-2);
    cursor: var(--cursor-pointer, pointer);
  }
  .scard:hover {
    border-color: var(--focus);
  }
  .scard.sel {
    border-color: var(--focus);
    background: var(--bg-active);
  }
  .scard-top {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .iname {
    font-weight: 600;
    font-size: var(--fs-sm);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .weak-pill {
    flex-shrink: 0;
    font-size: 10px;
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 999px;
    color: var(--warn);
    border: 1px solid color-mix(in srgb, var(--warn) 60%, transparent);
    background: color-mix(in srgb, var(--warn) 14%, transparent);
  }
  .scard-sub {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 6px;
  }
  .deltas {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
  }
  .pos { color: var(--ok); }
  .neg { color: var(--bad); }
  .main {
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    background: var(--bg-1);
    border-bottom: 1px solid var(--line-0);
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--line-1);
    border-radius: var(--r-1);
    overflow: hidden;
    background: var(--bg-0);
  }
  .seg-btn {
    appearance: none;
    border: 0;
    background: transparent;
    color: var(--fg-2);
    padding: 4px 10px;
    font-size: var(--fs-xs);
    cursor: var(--cursor-pointer, pointer);
  }
  .seg-btn.on {
    background: var(--bg-active);
    color: var(--fg-0);
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  .banner {
    padding: 6px 14px;
    font-size: var(--fs-xs);
    border-bottom: 1px solid var(--line-0);
  }
  .banner.ok {
    background: color-mix(in srgb, var(--ok) 12%, transparent);
    color: var(--ok);
  }
  .banner.err {
    background: color-mix(in srgb, var(--bad) 12%, transparent);
    color: var(--bad);
  }
  .content {
    padding: 14px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .current-card,
  .mods-card {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-2);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .cur-head {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .cur-name {
    font-weight: 600;
    font-size: var(--fs-md);
  }
  .cur-impact {
    font-size: var(--fs-xs);
    color: var(--fg-1);
  }
  .cur-mods {
    display: flex;
    flex-direction: column;
    gap: 4px;
    border-top: 1px solid var(--line-0);
    padding-top: 8px;
  }
  .cmod {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--fg-1);
  }
  .mods-head {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }
  .mods-table {
    display: flex;
    flex-direction: column;
    border-top: 1px solid var(--line-0);
  }
  .mrow {
    display: grid;
    grid-template-columns: 20px minmax(0, 1fr) 82px 82px;
    align-items: center;
    gap: 8px;
    padding: 6px 4px;
    font-size: var(--fs-sm);
    border-bottom: 1px solid color-mix(in srgb, var(--line-0) 55%, transparent);
    cursor: var(--cursor-pointer, pointer);
  }
  .mrow.head {
    cursor: default;
    font-weight: 600;
  }
  .mtext {
    color: var(--fg-0);
  }
  .r {
    text-align: right;
  }
  .pad {
    padding: 8px 4px;
  }
  .empty {
    margin: auto;
    padding: 24px;
  }
  .tselect {
    background: var(--bg-2);
    color: var(--fg-0);
    border: 1px solid var(--line-1);
    border-radius: var(--r-1);
    padding: 3px 6px;
    font-size: var(--fs-xs);
  }
  .tnum {
    width: 48px;
    background: var(--bg-2);
    color: var(--fg-0);
    border: 1px solid var(--line-1);
    border-radius: var(--r-1);
    padding: 3px 5px;
    font-size: var(--fs-xs);
    text-align: right;
  }
  .budget-ctl {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .flux-toggle {
    color: var(--c-rare, #d8b26a);
  }
  .weights-card {
    background: var(--bg-1);
    border: 1px solid color-mix(in srgb, var(--focus) 45%, var(--line-1));
    border-radius: var(--r-2);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .wtitle {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .flux-pill {
    font-size: 11px;
    padding: 1px 7px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--c-rare, #d8b26a) 55%, transparent);
    background: color-mix(in srgb, var(--c-rare, #d8b26a) 12%, transparent);
    color: var(--c-rare, #e7c985);
  }
  .hfilters {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .hchip {
    font-size: 11px;
    padding: 2px 7px;
    border-radius: var(--r-1);
    background: var(--bg-2);
    border: 1px solid var(--line-1);
    color: var(--fg-1);
  }
  .wgrid {
    display: flex;
    flex-direction: column;
    border-top: 1px solid var(--line-0);
  }
  .wrow {
    display: grid;
    grid-template-columns: minmax(140px, 210px) minmax(0, 1fr) 56px;
    align-items: center;
    gap: 8px;
    padding: 4px 2px;
    font-size: var(--fs-xs);
    border-bottom: 1px solid color-mix(in srgb, var(--line-0) 45%, transparent);
  }
  .wlabel {
    font-weight: 600;
    color: var(--fg-0);
  }
  .wreason {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wval {
    text-align: right;
    font-weight: 700;
    color: var(--c-rare, #e7c985);
  }
</style>
