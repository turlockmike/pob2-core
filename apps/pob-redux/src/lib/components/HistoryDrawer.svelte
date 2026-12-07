<script lang="ts">
  import { build, type HistoryEntry } from "$lib/state/build.svelte";
  import { goTo } from "$lib/state/tabs.svelte";
  import Icon from "$lib/components/Icon.svelte";
  import { formatNumber } from "$lib/i18n/format";

  function pctDelta(before: number, after: number): number | null {
    if (!Number.isFinite(before) || !Number.isFinite(after) || before <= 0) return null;
    return ((after - before) / before) * 100;
  }

  function fmtDelta(before: number, after: number): string {
    const p = pctDelta(before, after);
    if (p === null) return "—";
    if (Math.abs(p) < 0.05) return "0%";
    return `${p > 0 ? "+" : ""}${formatNumber(p, { maximumFractionDigits: 1 })}%`;
  }

  function fmtTime(ms: number): string {
    try {
      return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
    } catch {
      return "";
    }
  }

  function cls(before: number, after: number): "pos" | "neg" | "" {
    const p = pctDelta(before, after);
    if (p === null || Math.abs(p) < 0.05) return "";
    return p > 0 ? "pos" : "neg";
  }

  function jump(entry: HistoryEntry) {
    goTo(entry.view);
  }
</script>

{#if build.historyOpen}
  <div class="overlay" role="presentation" onclick={() => (build.historyOpen = false)}>
    <div
      class="drawer"
      role="dialog"
      aria-label="Recent changes history"
      tabindex="-1"
      onclick={(e) => e.stopPropagation()}
      onkeydown={(e) => e.key === "Escape" && (build.historyOpen = false)}
    >
      <header class="dhead">
        <div class="title">
          <Icon name="arrow-counter-clockwise" size={14} />
          <span>Recent changes</span>
          <span class="dim small num">{build.history.length}</span>
        </div>
        <div class="dcontrols">
          <button class="btn sm ghost" title="Undo tree change" disabled={build.busy > 0} onclick={() => build.undo()}>
            <Icon name="arrow-counter-clockwise" size={12} />
            <span>Undo</span>
          </button>
          <button class="btn sm ghost" title="Redo tree change" disabled={build.busy > 0} onclick={() => build.redo()}>
            <Icon name="arrow-clockwise" size={12} />
            <span>Redo</span>
          </button>
          <button class="btn sm ghost" disabled={!build.history.length} onclick={() => build.clearHistory()}>
            Clear
          </button>
          <button class="btn sm ghost" aria-label="Close history" onclick={() => (build.historyOpen = false)}>
            <Icon name="x" size={13} />
          </button>
        </div>
      </header>

      <div class="list">
        {#if !build.history.length}
          <div class="empty dim small">
            Edits made across Passive Tree, Skills, Items, Config, or Allies appear here with their live DPS and EHP impact.
          </div>
        {:else}
          {#each build.history as entry (entry.id)}
            <button class="item" onclick={() => jump(entry)}>
              <div class="itop">
                <span class="ilabel">{entry.label}</span>
                <span class="dim small num">{fmtTime(entry.at)}</span>
              </div>
              <div class="imetrics num small">
                <span class={cls(entry.dpsBefore, entry.dpsAfter)}>
                  DPS {fmtDelta(entry.dpsBefore, entry.dpsAfter)}
                </span>
                <span class="dim">·</span>
                <span class={cls(entry.ehpBefore, entry.ehpAfter)}>
                  EHP {fmtDelta(entry.ehpBefore, entry.ehpAfter)}
                </span>
                <span class="view-tag">{entry.view}</span>
              </div>
            </button>
          {/each}
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .overlay {
    position: fixed;
    inset: 0;
    background: color-mix(in srgb, var(--bg-0) 45%, transparent);
    z-index: 45;
    display: flex;
    justify-content: flex-end;
  }
  .drawer {
    width: min(380px, 92vw);
    height: 100%;
    background: var(--bg-1);
    border-left: 1px solid var(--line-1);
    box-shadow: var(--shadow-pop);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .dhead {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 14px;
    border-bottom: 1px solid var(--line-0);
    background: var(--bg-2);
  }
  .title {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 600;
    color: var(--fg-0);
  }
  .title .num {
    margin-left: auto;
  }
  .dcontrols {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .dcontrols .btn:last-child {
    margin-left: auto;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .empty {
    padding: 20px 10px;
    line-height: 1.5;
  }
  .item {
    appearance: none;
    text-align: left;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 8px 10px;
    border: 1px solid var(--line-1);
    border-radius: var(--r-2);
    background: var(--bg-2);
    color: var(--fg-0);
    cursor: var(--cursor-pointer, pointer);
  }
  .item:hover {
    border-color: var(--focus);
    background: var(--bg-active);
  }
  .itop {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  .ilabel {
    font-weight: 600;
    font-size: var(--fs-sm);
    text-transform: capitalize;
  }
  .imetrics {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .pos { color: var(--ok); }
  .neg { color: var(--bad); }
  .view-tag {
    margin-left: auto;
    font-size: 10px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--bg-3);
    border: 1px solid var(--line-0);
    color: var(--fg-2);
    text-transform: uppercase;
  }
</style>
