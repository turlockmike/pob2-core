<script lang="ts">
  import { scrollHint } from "$lib/scroll-hint";
  import { keepScroll } from "$lib/view-memory";
  import { engine, type AlliesResponse, type AllyEntry } from "$lib/engine.svelte";
  import { build } from "$lib/state/build.svelte";
  import { goTo } from "$lib/state/tabs.svelte";
  import PartyView from "$lib/views/PartyView.svelte";
  import Icon from "$lib/components/Icon.svelte";
  import { formatNumber } from "$lib/i18n/format";

  let data = $state<AlliesResponse>({ minions: [], spectres: [] });
  let loading = $state(false);
  let error = $state<string | null>(null);
  let selectedGroup = $state<number | null>(null);
  let showParty = $state(false);
  let gemsOpen = $state(true);
  let statsOpen = $state(true);

  const allAllies = $derived([...data.minions, ...data.spectres]);
  const selected = $derived<AllyEntry | null>(
    showParty ? null : (allAllies.find((a) => a.groupIndex === selectedGroup) ?? allAllies[0] ?? null),
  );

  let loadSeq = 0;
  $effect(() => {
    void build.rev;
    if (!build.loaded) {
      data = { minions: [], spectres: [] };
      return;
    }
    const seq = ++loadSeq;
    loading = true;
    error = null;
    engine
      .getAllies()
      .then((res) => {
        if (seq !== loadSeq) return;
        data = res;
        if (selectedGroup === null || ![...res.minions, ...res.spectres].some((a) => a.groupIndex === selectedGroup)) {
          selectedGroup = res.spectres[0]?.groupIndex ?? res.minions[0]?.groupIndex ?? null;
        }
      })
      .catch((e) => {
        if (seq === loadSeq) error = String(e);
      })
      .finally(() => {
        if (seq === loadSeq) loading = false;
      });
  });

  function fmtDps(v: number): string {
    if (!Number.isFinite(v) || v <= 0) return "0 DPS";
    if (v >= 1_000_000) return `${formatNumber(v / 1_000_000, { maximumFractionDigits: 2 })}M DPS`;
    if (v >= 1_000) return `${formatNumber(v / 1_000, { maximumFractionDigits: 1 })}K DPS`;
    return `${formatNumber(v, { maximumFractionDigits: 0 })} DPS`;
  }

  function fmtStat(value: number, fmt: string): string {
    if (!Number.isFinite(value)) return "—";
    if (fmt === "int") return formatNumber(value, { maximumFractionDigits: 0 });
    if (fmt === "num2") return formatNumber(value, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
    if (fmt === "pct0") return `${formatNumber(value, { maximumFractionDigits: 0 })}%`;
    if (fmt === "pct1") return `${formatNumber(value, { minimumFractionDigits: 1, maximumFractionDigits: 1 })}%`;
    return formatNumber(value, { maximumFractionDigits: 1 });
  }

  function stepCount(ally: AllyEntry, delta: number) {
    const next = Math.max(1, Math.min(99, ally.count + delta));
    if (next === ally.count) return;
    void build.run(() => engine.setSocketGroup(ally.groupIndex, { groupCount: next }));
  }

  function toggleFullDps(ally: AllyEntry, e?: Event) {
    e?.stopPropagation();
    void build.run(() => engine.setSocketGroup(ally.groupIndex, { includeInFullDPS: !ally.includeInFullDps }));
  }

  function makeMainSkill(ally: AllyEntry) {
    void build.setMainSkill(ally.groupIndex);
  }
</script>

<div class="page">
  <aside class="rail scroll-hint" {@attach scrollHint} {@attach keepScroll("allies:rail")}>
    <div class="rail-head">
      <span class="label">Allies</span>
      <span class="dim small num">{allAllies.length}</span>
    </div>

    {#if loading && !allAllies.length}
      <div class="dim small pad">Evaluating allies...</div>
    {:else if error}
      <div class="err small pad">{error}</div>
    {/if}

    {#if data.minions.length}
      <div class="sec-head">
        <span class="label">Minions</span>
        <span class="dim small num">{data.minions.length}</span>
      </div>
      {#each data.minions as ally (ally.groupIndex)}
        {@render allyCard(ally)}
      {/each}
    {/if}

    {#if data.spectres.length}
      <div class="sec-head">
        <span class="label">Spectres</span>
        <span class="dim small num">{data.spectres.length}</span>
      </div>
      {#each data.spectres as ally (ally.groupIndex)}
        {@render allyCard(ally)}
      {/each}
    {/if}

    {#if !loading && !allAllies.length}
      <div class="dim small pad">No active minion or spectre skills in this build.</div>
    {/if}

    <div class="sec-head party-head">
      <span class="label">Party</span>
    </div>
    <div class="party-actions">
      <button class="btn sm party-btn" class:active={showParty} onclick={() => (showParty = true)}>
        <Icon name="plus" size={12} />
        <span>Add party member</span>
      </button>
    </div>
  </aside>

  <section class="main scroll-hint" {@attach scrollHint} {@attach keepScroll("allies:detail")}>
    {#if showParty}
      <div class="party-wrap">
        <div class="party-banner">
          <span class="label">Party buffs &amp; curses</span>
          {#if allAllies.length}
            <button class="btn sm ghost" onclick={() => (showParty = false)}>Back to ally</button>
          {/if}
        </div>
        <div class="party-inner">
          <PartyView />
        </div>
      </div>
    {:else if selected}
      <div class="detail">
        <header class="dhead">
          <div class="dtitle">
            <div class="title-row">
              <h2>{selected.name}</h2>
              {#if selected.isSpectre}<span class="pill">Spectre</span>{/if}
              {#if selected.minionType}<span class="pill dim">{selected.minionType}</span>{/if}
            </div>
            <div class="dim small">
              {selected.skillName}
              {#if selected.source} · {selected.source}{/if}
              {#if selected.level > 0} · Level <span class="num">{formatNumber(selected.level, { maximumFractionDigits: 0 })}</span>{/if}
            </div>
          </div>

          <div class="dactions">
            <div class="stepper" title="Active minion count">
              <span class="dim small">Count</span>
              <button class="btn sm ghost" disabled={build.busy > 0 || selected.count <= 1} onclick={() => stepCount(selected, -1)}>-</button>
              <span class="count-num num">{selected.count}</span>
              <button class="btn sm ghost" disabled={build.busy > 0 || selected.count >= 99} onclick={() => stepCount(selected, 1)}>+</button>
            </div>
            <button
              class="btn sm"
              class:primary={selected.includeInFullDps}
              disabled={build.busy > 0}
              onclick={() => toggleFullDps(selected)}
            >
              <Icon name="check" size={12} />
              <span>Full DPS</span>
            </button>
            <button
              class="btn sm ghost"
              disabled={build.busy > 0 || selected.isMainSkill}
              onclick={() => makeMainSkill(selected)}
            >
              <Icon name={selected.isMainSkill ? "star-fill" : "star"} size={12} />
              <span>{selected.isMainSkill ? "Main skill" : "Set as main skill"}</span>
            </button>
            <button class="btn sm ghost" onclick={() => goTo("skills", { view: "skills", group: selected.groupIndex })}>
              Open in Skills
            </button>
          </div>
        </header>

        <section class="vitals-card">
          <div class="life-row">
            <span class="label">Life</span>
            <span class="life-val num">
              {formatNumber(selected.life, { maximumFractionDigits: 0 })} HP
              {#if selected.lifeRecovery > 0}
                <span class="dim small">({formatNumber(selected.lifeRecovery, { maximumFractionDigits: 1 })}/s regen)</span>
              {/if}
            </span>
          </div>
          <div class="life-bar" aria-hidden="true">
            <div class="life-fill" style:width="100%"></div>
          </div>
          <div class="res-row">
            <div class="res-pill fire"><span>Fire Res</span><b class="num">{formatNumber(selected.fireRes, { maximumFractionDigits: 0 })}%</b></div>
            <div class="res-pill cold"><span>Cold Res</span><b class="num">{formatNumber(selected.coldRes, { maximumFractionDigits: 0 })}%</b></div>
            <div class="res-pill light"><span>Lightning Res</span><b class="num">{formatNumber(selected.lightningRes, { maximumFractionDigits: 0 })}%</b></div>
            <div class="res-pill chaos"><span>Chaos Res</span><b class="num">{formatNumber(selected.chaosRes, { maximumFractionDigits: 0 })}%</b></div>
          </div>
        </section>

        <section class="subcard">
          <button class="subhead" aria-expanded={gemsOpen} onclick={() => (gemsOpen = !gemsOpen)}>
            <span class="caret" class:open={gemsOpen}>▸</span>
            <span class="label">Skill gems</span>
            <span class="dim small num">{selected.gems.length}</span>
          </button>
          {#if gemsOpen}
            <div class="gem-list">
              {#each selected.gems as gem, i (`${gem.name}:${i}`)}
                <div class="gem-row" class:disabled={!gem.enabled}>
                  <span class="dot" class:sup={gem.support}></span>
                  <span class="gem-name" class:sup={gem.support}>{gem.name}</span>
                  {#if gem.support}<span class="pill tiny">Support</span>{/if}
                  <span class="dim small num">Lv {gem.level}</span>
                  {#if gem.quality > 0}<span class="dim small num">+{gem.quality}%</span>{/if}
                </div>
              {/each}
            </div>
          {/if}
        </section>

        <section class="subcard">
          <button class="subhead" aria-expanded={statsOpen} onclick={() => (statsOpen = !statsOpen)}>
            <span class="caret" class:open={statsOpen}>▸</span>
            <span class="label">Minion stats</span>
            <span class="dim small num">{selected.stats.length}</span>
          </button>
          {#if statsOpen}
            <div class="stat-grid">
              {#each selected.stats as st (st.label)}
                <div class="stat-row">
                  <span class="k">{st.label}</span>
                  <span class="v num">{fmtStat(st.value, st.fmt)}</span>
                </div>
              {/each}
            </div>
          {/if}
        </section>
      </div>
    {:else}
      <div class="empty dim">Select a minion, spectre, or add a party member to inspect details.</div>
    {/if}
  </section>
</div>

{#snippet allyCard(ally: AllyEntry)}
  <div
    class="acard"
    class:sel={!showParty && selected?.groupIndex === ally.groupIndex}
    role="button"
    tabindex="0"
    onclick={() => {
      showParty = false;
      selectedGroup = ally.groupIndex;
    }}
    onkeydown={(e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        showParty = false;
        selectedGroup = ally.groupIndex;
      }
    }}
  >
    <div class="acard-top">
      <span class="aname">
        {#if ally.isMainSkill}<Icon name="star-fill" size={11} />{/if}
        <span>{ally.name}</span>
      </span>
      <span class="acount num">x{ally.count}</span>
    </div>
    <div class="acard-mid">
      <span class="adps num">{fmtDps(ally.combinedDps)}</span>
      {#if (ally.spiritEach ?? 0) > 0}
        <span class="aspirit num" title={`${ally.spiritEach} Spirit each (${ally.spiritTotal} total)`}>
          {ally.spiritEach} Sp{#if (ally.dpsPerSpirit ?? 0) > 0} · {fmtDps(ally.dpsPerSpirit ?? 0)}/Sp{/if}
        </span>
      {/if}
      <button
        type="button"
        class="full-pill"
        class:on={ally.includeInFullDps}
        onclick={(e) => toggleFullDps(ally, e)}
        title="Include this minion in Full DPS"
      >
        Full DPS
      </button>
    </div>
    <div class="acard-gems">
      {#each ally.gems as gm, idx (`${ally.groupIndex}:${idx}`)}
        <span class="gchip" class:sup={gm.support} class:off={!gm.enabled} title={`${gm.name} (Lv ${gm.level})`}>
          {gm.name}
        </span>
      {/each}
    </div>
  </div>
{/snippet}

<style>
  .page {
    flex: 1;
    display: grid;
    grid-template-columns: 340px minmax(0, 1fr);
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
    gap: 8px;
  }
  .rail-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 2px 4px 6px;
    border-bottom: 1px solid var(--line-0);
  }
  .sec-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 6px 4px 2px;
  }
  .party-head {
    margin-top: 6px;
    border-top: 1px solid var(--line-0);
    padding-top: 10px;
  }
  .party-actions {
    display: flex;
  }
  .party-btn {
    width: 100%;
    justify-content: center;
  }
  .party-btn.active {
    border-color: var(--focus);
    color: var(--fg-0);
  }
  .acard {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 9px 10px;
    border: 1px solid var(--line-1);
    border-radius: var(--r-2);
    background: var(--bg-2);
    cursor: var(--cursor-pointer, pointer);
  }
  .acard:hover {
    border-color: var(--line-2, var(--focus));
  }
  .acard.sel {
    border-color: var(--focus);
    background: var(--bg-active);
  }
  .acard-top {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .aname {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-weight: 600;
    color: var(--fg-0);
    min-width: 0;
  }
  .acount {
    font-size: var(--fs-xs);
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--bg-3);
    border: 1px solid var(--line-1);
    color: var(--fg-1);
  }
  .acard-mid {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .aspirit {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--c-rare, #d8b26a) 45%, transparent);
    background: color-mix(in srgb, var(--c-rare, #d8b26a) 10%, transparent);
    color: var(--c-rare, #e7c985);
    white-space: nowrap;
  }
  .adps {
    font-size: var(--fs-sm);
    color: var(--fg-1);
    font-weight: 600;
  }
  .full-pill {
    appearance: none;
    border: 1px solid var(--line-1);
    background: var(--bg-1);
    color: var(--fg-3);
    border-radius: 999px;
    padding: 2px 8px;
    font-size: 11px;
    cursor: var(--cursor-pointer, pointer);
  }
  .full-pill.on {
    border-color: var(--ok);
    color: var(--ok);
    background: color-mix(in srgb, var(--ok) 12%, transparent);
  }
  .acard-gems {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .gchip {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 4px;
    background: var(--bg-1);
    color: var(--fg-1);
    border: 1px solid var(--line-0);
  }
  .gchip.sup {
    color: var(--fg-2);
  }
  .gchip.off {
    opacity: 0.45;
  }
  .main {
    overflow-y: auto;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .detail {
    padding: 16px 20px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .dhead {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: flex-start;
    gap: 12px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--line-0);
  }
  .dtitle h2 {
    margin: 0;
    font-size: var(--fs-lg);
    color: var(--fg-0);
  }
  .title-row {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
  }
  .dactions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .stepper {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px;
    border: 1px solid var(--line-1);
    border-radius: var(--r-1);
    background: var(--bg-1);
  }
  .count-num {
    min-width: 22px;
    text-align: center;
    font-weight: 600;
  }
  .pill {
    font-size: 11px;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--bg-2);
    border: 1px solid var(--line-1);
    color: var(--fg-1);
  }
  .pill.tiny {
    padding: 0 5px;
    font-size: 10px;
  }
  .vitals-card,
  .subcard {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-2);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .life-row {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
  }
  .life-val {
    font-weight: 600;
    color: var(--fg-0);
  }
  .life-bar {
    height: 8px;
    border-radius: 999px;
    background: var(--bg-3);
    overflow: hidden;
  }
  .life-fill {
    height: 100%;
    background: linear-gradient(90deg, #b83232, #e04f4f);
  }
  .res-row {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(120px, 1fr));
    gap: 8px;
  }
  .res-pill {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 6px 10px;
    border-radius: var(--r-1);
    background: var(--bg-2);
    border: 1px solid var(--line-0);
    font-size: var(--fs-sm);
  }
  .res-pill.fire b { color: var(--c-fire, #e86c4a); }
  .res-pill.cold b { color: var(--c-cold, #6cb4e8); }
  .res-pill.light b { color: var(--c-lightning, #e8d25a); }
  .res-pill.chaos b { color: var(--c-chaos, #c46ee8); }
  .subhead {
    appearance: none;
    border: 0;
    background: none;
    color: var(--fg-0);
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0;
    cursor: var(--cursor-pointer, pointer);
    text-align: left;
  }
  .subhead .num {
    margin-left: auto;
  }
  .caret {
    display: inline-block;
    transition: transform 120ms;
    color: var(--fg-2);
  }
  .caret.open {
    transform: rotate(90deg);
  }
  .gem-list,
  .stat-grid {
    display: flex;
    flex-direction: column;
    gap: 4px;
    border-top: 1px solid var(--line-0);
    padding-top: 8px;
  }
  .gem-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 4px;
    font-size: var(--fs-sm);
  }
  .gem-row.disabled {
    opacity: 0.45;
  }
  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }
  .dot.sup {
    background: var(--fg-3);
  }
  .gem-name {
    color: var(--fg-0);
    margin-right: auto;
  }
  .gem-name.sup {
    color: var(--fg-1);
  }
  .stat-row {
    display: flex;
    justify-content: space-between;
    padding: 3px 4px;
    font-size: var(--fs-sm);
    border-bottom: 1px solid color-mix(in srgb, var(--line-0) 50%, transparent);
  }
  .stat-row .k {
    color: var(--fg-2);
  }
  .stat-row .v {
    color: var(--fg-0);
    font-weight: 600;
  }
  .party-wrap {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .party-banner {
    display: flex;
    justify-content: space-between;
    align-items: center;
    padding: 8px 12px;
    background: var(--bg-1);
    border-bottom: 1px solid var(--line-0);
  }
  .party-inner {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .pad { padding: 8px 4px; }
  .err { color: var(--bad); }
  .empty {
    margin: auto;
    padding: 24px;
  }
</style>
