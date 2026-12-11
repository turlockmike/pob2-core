<script lang="ts">
  import TreeView from "$lib/views/TreeView.svelte";
  import OverviewView from "$lib/views/OverviewView.svelte";
  import SkillsView from "$lib/views/SkillsView.svelte";
  import ItemsView from "$lib/views/ItemsView.svelte";
  import TradeView from "$lib/views/TradeView.svelte";
  import CalcsView from "$lib/views/CalcsView.svelte";
  import ConfigView from "$lib/views/ConfigView.svelte";
  import RealismView from "$lib/views/RealismView.svelte";
  import ComboView from "$lib/views/ComboView.svelte";
  import NotesView from "$lib/views/NotesView.svelte";
  import AlliesView from "$lib/views/AlliesView.svelte";
  import PartyView from "$lib/views/PartyView.svelte";
  import ToolsView from "$lib/views/ToolsView.svelte";
  import CompareView from "$lib/views/CompareView.svelte";
  import ImportView from "$lib/views/ImportView.svelte";
  import type { AppPaths } from "$lib/engine.svelte";
  import { build, type ViewId } from "$lib/state/build.svelte";
  import { provideModuleScope } from "$lib/state/module-scope.svelte";

  let { view, paths = null }: { view: ViewId; paths?: AppPaths | null } = $props();

  const scope = provideModuleScope();
</script>

<div class="module" {@attach scope.attach}>
  {#if view === "overview"}
    <OverviewView />
  {:else if view === "tree"}
    <TreeView />
  {:else if view === "skills"}
    <SkillsView />
  {:else if view === "items"}
    {#key build.info?.generation}
      <ItemsView />
    {/key}
  {:else if view === "trade"}
    <TradeView />
  {:else if view === "calcs"}
    <CalcsView />
  {:else if view === "config"}
    <ConfigView />
  {:else if view === "realism"}
    <RealismView />
  {:else if view === "combo"}
    <ComboView />
  {:else if view === "notes"}
    <NotesView />
  {:else if view === "allies"}
    <AlliesView />
  {:else if view === "party"}
    <PartyView />
  {:else if view === "tools"}
    <ToolsView />
  {:else if view === "compare"}
    <CompareView />
  {:else}
    <ImportView {paths} />
  {/if}
</div>

<style>
  .module {
    display: contents;
  }
</style>
