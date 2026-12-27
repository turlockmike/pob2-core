<script lang="ts">
  import { engine, type Pob2RealismResult, type Pob2DotChannel, type Pob2PoiseCycle } from "$lib/engine.svelte";
  import { build } from "$lib/state/build.svelte";
  import { scrollHint } from "$lib/scroll-hint";

  let scenario = $state<"single-boss" | "boss-adds" | "pack-clear">("single-boss");
  let slamInterval = $state<4 | 6>(4);
  let data = $state<Pob2RealismResult | null>(null);
  let loading = $state(false);
  let err = $state<string | null>(null);

  const fmt = (v: number | null | undefined, digits = 1): string => {
    if (v === null || v === undefined || !Number.isFinite(v)) return "—";
    return v.toLocaleString(undefined, { maximumFractionDigits: digits, minimumFractionDigits: digits === 0 ? 0 : Math.min(digits, 1) });
  };

  const fmtPct = (frac: number | null | undefined, digits = 0): string => {
    if (frac === null || frac === undefined || !Number.isFinite(frac)) return "—";
    return `${(frac * 100).toFixed(digits)}%`;
  };

  /** Whether a Remnant number whose name ends in `field` is an estimate rather than game data. */
  const estimated = (field: string): boolean => data?.resources.remnants.estimates?.some((name) => name.endsWith(field)) ?? false;

  async function refresh() {
    if (!build.loaded) return;
    loading = true;
    err = null;
    try {
      data = await engine.pob2Realism({ scenario, slam_interval: slamInterval });
    } catch (e) {
      err = String(e);
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    void build.rev;
    void scenario;
    void slamInterval;
    if (build.loaded) void refresh();
  });

  const shotgunMode = $derived.by(() => {
    const m = data?.geometry?.geometry?.shotgun_mode;
    if (!m) return "—";
    return typeof m === "string" ? m : m.mode;
  });

  const dotRows = $derived.by<[string, string, Pob2DotChannel][]>(() => {
    const sd = data?.survival?.sustained_dot;
    if (!sd) return [];
    return [
      ["ele_ground", "Ele Ground (1x ES)", sd.ele_ground],
      ["non_poison_chaos", "Non-Poison Chaos (2x ES)", sd.non_poison_chaos],
      ["poison", "Poison (100% ES Bypass)", sd.poison],
      ["bleed_standard", "Bleed Standard (1x)", sd.bleed_standard],
      ["bleed_aggravated", "Bleed Aggravated (2x)", sd.bleed_aggravated],
    ];
  });

  const poiseRows = $derived.by<[string, Pob2PoiseCycle][]>(() => {
    const g = data?.geometry;
    if (!g) return [];
    return [
      ["Freeze", g.freeze_cycle],
      ["Electrocute", g.electrocute_cycle],
      ["Pin", g.pin_cycle],
      ["Heavy Stun", g.heavy_stun_cycle],
    ];
  });
</script>

<div class="page scroll-hint" {@attach scrollHint}>
  <header class="bar">
    <div class="title-group">
      <h1>PoE2 Realism Layer</h1>
      <span class="sub">CAP-08 §6.11 · 4-Profile Survival Matrix, TimeToOOM &amp; PoE2 Remnants, HitGeometry &amp; Poise</span>
    </div>
    <div class="controls">
      <div class="seg" role="group" aria-label="Target scenario">
        {#each [["single-boss", "Single Boss"], ["boss-adds", "Boss + Adds"], ["pack-clear", "Pack Clear"]] as [id, label]}
          <button class="segbtn" class:on={scenario === id} onclick={() => (scenario = id as typeof scenario)}>{label}</button>
        {/each}
      </div>
      <div class="seg" role="group" aria-label="Boss slam interval">
        {#each [4, 6] as sec}
          <button class="segbtn" class:on={slamInterval === sec} onclick={() => (slamInterval = sec as 4 | 6)}>{sec}s slam</button>
        {/each}
      </div>
      <button class="btn" disabled={loading} onclick={() => refresh()}>{loading ? "Evaluating…" : "Refresh"}</button>
    </div>
  </header>

  {#if err}
    <div class="banner bad">{err}</div>
  {:else if !data}
    <div class="empty">Evaluating PoE2 Realism metrics…</div>
  {:else}
    {@const rf = data.survival.red_flash_slam}
    {@const ps = data.survival.pack_swarm}
    {@const sd = data.survival.sustained_dot}
    {@const pb = data.survival.pinnacle_boss_cycle}
    {@const res = data.resources}
    {@const rem = res.remnants}
    {@const geo = data.geometry}

    <section class="flags">
      {#if data.red_flags.length === 0}
        <span class="pill ok">No Realism Red Flags</span>
      {:else}
        {#each data.red_flags as f}
          <span class="pill" class:bad={f.severity === "error"} class:warn={f.severity !== "error"} title={f.message}>
            <strong>{f.code}</strong>: {f.message}
          </span>
        {/each}
      {/if}
    </section>

    <div class="grid2">
      <!-- 1. Red-Flash Slam -->
      <section class="card" class:danger={rf.one_shot_risk > 0}>
        <div class="chead">
          <h2>1. Red-Flash Slam</h2>
          <span class="pill" class:ok={rf.one_shot_risk <= 0} class:bad={rf.one_shot_risk > 0}>
            {rf.one_shot_risk <= 0 ? "Survives Slam (0% Risk)" : `One-Shot Risk ${fmtPct(rf.one_shot_risk, 0)}`}
          </span>
        </div>
        <div class="chips">
          <span class="chip">Weakest <strong>{rf.weakest_type}</strong></span>
          <span class="chip">Benchmark <strong class="mono">{fmt(rf.benchmark_slam_raw, 0)}</strong></span>
          <span class="chip">Margin <strong class="mono">{fmt(rf.red_flash_margin, 2)}×</strong></span>
        </div>
        <table class="tbl">
          <thead>
            <tr><th>Type</th><th class="r">Guaranteed Max Hit</th><th class="r">Deflected Max Hit</th></tr>
          </thead>
          <tbody>
            {#each ["physical", "fire", "cold", "lightning", "chaos"] as t}
              {@const gVal = rf.guaranteed_max_hit[t]}
              {@const dVal = rf.deflected_max_hit[t]}
              <tr class:hi={rf.weakest_type.toLowerCase() === t}>
                <td class="cap">{t}</td>
                <td class="r mono">{gVal === null ? "Immune" : fmt(gVal, 0)}</td>
                <td class="r mono">{dVal === null ? "Immune" : fmt(dVal, 0)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>

      <!-- 2. Pack Swarm -->
      <section class="card" class:danger={ps.swarm_roller_coaster_risk >= 1.0}>
        <div class="chead">
          <h2>2. Pack Swarm</h2>
          <div class="badges">
            <span class="pill" class:ok={ps.es_recharge_active_in_swarm} class:warn={!ps.es_recharge_active_in_swarm}>
              {ps.es_recharge_active_in_swarm ? "ES Recharge Active" : "ES Interrupted"}
            </span>
            <span class="pill" class:ok={ps.ward_recovery_per_sec > 0} class:muted={ps.ward_recovery_per_sec <= 0}>
              {ps.ward_recovery_per_sec > 0 ? `Ward ${fmt(ps.ward_recovery_per_sec, 0)}/s` : "No Runic Ward"}
            </span>
          </div>
        </div>
        <div class="chips">
          <span class="chip">1s Spike Risk <strong class="mono" class:badtxt={ps.swarm_roller_coaster_risk >= 1.0}>{fmtPct(ps.swarm_roller_coaster_risk, 1)}</strong></span>
          <span class="chip">dt Hit <strong class="mono">{ps.dt_damaging_hit_s === null ? "∞" : `${fmt(ps.dt_damaging_hit_s, 2)}s`}</strong></span>
        </div>
        <table class="kv">
          <tbody>
            <tr><td>Landed hits / sec</td><td class="r mono">{fmt(ps.landed_hits_per_sec, 2)}/s</td></tr>
            <tr><td>ES recharge effective</td><td class="r mono">{fmt(ps.es_recharge_effective_per_sec, 1)}/s</td></tr>
            <tr><td>Swarm incoming DPS</td><td class="r mono">{fmt(ps.swarm_incoming_dps, 1)}/s</td></tr>
            <tr><td>Swarm active recovery</td><td class="r mono">{fmt(ps.swarm_active_recovery, 1)}/s</td></tr>
            <tr><td>Swarm net sustain</td><td class="r mono" class:badtxt={ps.swarm_net_sustain < 0} class:oktxt={ps.swarm_net_sustain >= 0}>{fmt(ps.swarm_net_sustain, 1)}/s</td></tr>
            <tr><td>99th-pct 1s spike</td><td class="r mono">{fmt(ps.spike_1s_damage, 0)}</td></tr>
            <tr><td>Swarm time to die</td><td class="r mono">{ps.swarm_time_to_die_s === null ? "Sustained" : `${fmt(ps.swarm_time_to_die_s, 2)}s`}</td></tr>
          </tbody>
        </table>
      </section>

      <!-- 3. Sustained DoT (4 Channels) -->
      <section class="card">
        <div class="chead">
          <h2>3. Sustained DoT (4 Channels)</h2>
          <span class="pill" class:warn={sd.weakest_channel !== "none"} class:ok={sd.weakest_channel === "none"}>
            {sd.weakest_channel === "none" ? "All Sustained" : `Weakest: ${sd.weakest_channel}`}
          </span>
        </div>
        <table class="tbl">
          <thead>
            <tr><th>Channel</th><th class="r">Mult</th><th class="r">Pool</th><th class="r">Taken/s</th><th class="r">TTD</th></tr>
          </thead>
          <tbody>
            {#each dotRows as [key, label, ch]}
              <tr class:hi={sd.weakest_channel === key}>
                <td>{label}</td>
                <td class="r mono">{fmt(ch.taken_multiplier, 2)}×</td>
                <td class="r mono">{ch.effective_pool === null ? "Immune" : fmt(ch.effective_pool, 0)}</td>
                <td class="r mono">{fmt(ch.benchmark_taken_dps, 1)}</td>
                <td class="r mono">{ch.time_to_die_s === null ? "∞" : `${fmt(ch.time_to_die_s, 2)}s`}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>

      <!-- 4. Pinnacle Boss Cycle -->
      <section class="card" class:danger={!pb.boss_cycle_stable}>
        <div class="chead">
          <h2>4. Pinnacle Boss Cycle</h2>
          <span class="pill" class:ok={pb.boss_cycle_stable} class:bad={!pb.boss_cycle_stable}>
            {pb.boss_cycle_stable ? "2-Slam Stable" : "Unstable Cycle"}
          </span>
        </div>
        <div class="chips">
          <span class="chip">Slam <strong class="mono">{fmt(pb.slam_raw_damage, 0)}</strong> every <strong>{pb.slam_interval_s}s</strong></span>
          <span class="chip">ES {pb.es_recharge_interrupted_by_boss ? "Interrupted" : "Recharges"}</span>
        </div>
        <table class="kv">
          <tbody>
            <tr><td>Survivable slams in a row</td><td class="r mono">{pb.survivable_slams_in_row} / 10</td></tr>
            <tr><td>Recovery time to full</td><td class="r mono">{pb.slam_recovery_time_s === null ? "No net recovery" : `${fmt(pb.slam_recovery_time_s, 2)}s`}</td></tr>
            <tr><td>Life before Slam #2</td><td class="r mono">{fmt(pb.life_before_slam2_pct, 1)}%</td></tr>
            <tr><td>ES before Slam #2</td><td class="r mono">{fmt(pb.es_before_slam2_pct, 1)}%</td></tr>
            <tr><td>Runic Ward before Slam #2</td><td class="r mono">{fmt(pb.ward_before_slam2_pct, 1)}%</td></tr>
          </tbody>
        </table>
      </section>
    </div>

    <div class="grid2">
      <!-- Resource Economy & PoE2 Remnants -->
      <section class="card">
        <div class="chead">
          <h2>Resource Economy &amp; PoE2 Remnants</h2>
          <span class="pill" class:bad={res.unusable_skill} class:warn={!res.unusable_skill && res.time_to_oom_no_flask_s !== null} class:ok={!res.unusable_skill && res.time_to_oom_no_flask_s === null}>
            {res.unusable_skill ? "Unusable (Cost > Pool)" : res.time_to_oom_no_flask_s === null ? "Sustainable" : `OOM ${fmt(res.time_to_oom_no_flask_s, 1)}s`}
          </span>
        </div>
        <div class="chips">
          {#if rem.mana_remnants_active}<span class="pill ok">Mana Remnants</span>{/if}
          {#if rem.life_remnants_active}<span class="pill ok">Life Remnants</span>{/if}
          {#if rem.kalguur_ward_remnants_active}<span class="pill ok">Kalguur Ward</span>{/if}
          {#if rem.meditate_es_overflow_active}<span class="pill info">Meditate ES Overflow</span>{/if}
          <span class="chip">Pickup <strong>{fmtPct(rem.pickup_efficiency, 0)}</strong>{estimated("pickup_efficiency") ? " (estimate)" : ""}</span>
          <span class="chip">Potency <strong>{fmt(rem.potency_multiplier, 2)}×</strong></span>
        </div>
        <table class="kv">
          <tbody>
            <tr><td>Peak DPS / Sustainable DPS</td><td class="r mono">{fmt(res.peak_dps, 0)} / <strong>{fmt(res.sustainable_dps, 0)}</strong></td></tr>
            <tr><td>Mana Cost / Recovery / Net</td><td class="r mono">{fmt(res.mana_cost_per_sec, 1)} / {fmt(res.mana_recovery_per_sec, 1)} / {fmt(res.net_mana_rate, 1)}/s</td></tr>
            <tr><td>Time to OOM (no flask / boss flask)</td><td class="r mono">{res.time_to_oom_no_flask_s === null ? "∞" : `${fmt(res.time_to_oom_no_flask_s, 1)}s`} / {res.time_to_oom_with_boss_flasks_s === null ? "∞" : `${fmt(res.time_to_oom_with_boss_flasks_s, 1)}s`}</td></tr>
            <tr><td>Boss Flask Reserves (Life / Mana)</td><td class="r mono">{fmt(res.boss_life_flask_reserve, 0)} / {fmt(res.boss_mana_flask_reserve, 0)}</td></tr>
            <tr><td>Overflow Caps (Life / ES / Mana / Ward){estimated("_overflow_cap") ? " (estimate)" : ""}</td><td class="r mono">{fmt(rem.life_overflow_cap, 0)} / {fmt(rem.es_overflow_cap, 0)} / {fmt(rem.mana_overflow_cap, 0)} / {fmt(rem.ward_overflow_cap, 0)}</td></tr>
          </tbody>
        </table>
      </section>

      <!-- HitGeometry, Flammability, Light Stun & Poise Cycles -->
      <section class="card">
        <div class="chead">
          <h2>HitGeometry, Flammability &amp; Poise</h2>
          <span class="pill info">{shotgunMode}</span>
        </div>
        <div class="chips">
          <span class="chip">Hits/Use Boss <strong class="mono">{fmt(geo.hits_per_use_single_boss, 2)}</strong></span>
          <span class="chip">Pack <strong class="mono">{fmt(geo.hits_per_use_pack_clear, 2)}</strong></span>
          <span class="chip">Proj <strong class="mono">{fmt(geo.geometry.proj_count, 0)}</strong> · AoE <strong class="mono">{fmt(geo.geometry.aoe_radius_m, 1)}m</strong></span>
          {#if geo.geometry.bell_echo_active}<span class="pill ok">Tempest Bell</span>{/if}
          {#if geo.geometry.flame_wall_pass_through}<span class="pill ok">Flame Wall</span>{/if}
        </div>
        <table class="kv">
          <tbody>
            <tr><td>Single Boss / Pack Clear DPS</td><td class="r mono">{fmt(geo.single_boss_dps, 0)} / {fmt(geo.pack_clear_dps, 0)}</td></tr>
            <tr><td>Flammability (per-hit / 8s steady)</td><td class="r mono">{fmt(geo.flammability.per_hit_flammability_pct, 1)}% / {fmt(geo.flammability.steady_state_flammability_pct, 1)}%</td></tr>
            <tr><td>Time to Ignite / Fight Uptime</td><td class="r mono">{geo.flammability.time_to_ignite_s === null ? "—" : `${fmt(geo.flammability.time_to_ignite_s, 2)}s`} / {fmtPct(geo.flammability.fight_window_ignite_uptime, 0)}</td></tr>
            <tr><td>Light Stun (eff / raw)</td><td class="r mono">{fmt(geo.light_stun.effective_chance_pct, 1)}% ({fmt(geo.light_stun.raw_chance_pct, 1)}% raw)</td></tr>
          </tbody>
        </table>
        <table class="tbl compact">
          <thead><tr><th>Poise</th><th class="r">Buildup/Hit</th><th class="r">1st Proc</th><th class="r">Repeat</th><th class="r">Uptime</th></tr></thead>
          <tbody>
            {#each poiseRows as [name, cy]}
              <tr>
                <td>{name}</td>
                <td class="r mono">{fmt(cy.per_hit_buildup_pct, 1)}%</td>
                <td class="r mono">{cy.first_proc_time_s === null ? "—" : `${fmt(cy.first_proc_time_s, 2)}s`}</td>
                <td class="r mono">{cy.repeat_cycle_time_s === null ? "—" : `${fmt(cy.repeat_cycle_time_s, 2)}s`}</td>
                <td class="r mono">{fmtPct(cy.steady_state_uptime, 0)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    </div>
  {/if}
</div>

<style>
  .page { flex: 1; overflow: auto; padding: 16px 20px 28px; display: flex; flex-direction: column; gap: 14px; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; border-bottom: 1px solid var(--line-0); padding-bottom: 10px; }
  .title-group h1 { margin: 0; font-size: var(--fs-lg); color: var(--fg-0); }
  .sub { font-size: var(--fs-xs); color: var(--fg-2); }
  .controls { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .seg { display: inline-flex; border: 1px solid var(--line-1); border-radius: var(--r-1); overflow: hidden; }
  .segbtn { border: 0; background: var(--bg-1); color: var(--fg-2); padding: 4px 10px; font-size: var(--fs-xs); cursor: pointer; }
  .segbtn:hover { background: var(--bg-hover); color: var(--fg-0); }
  .segbtn.on { background: var(--bg-active); color: var(--fg-0); font-weight: 600; }
  .btn { border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-0); padding: 4px 12px; border-radius: var(--r-1); font-size: var(--fs-xs); cursor: pointer; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); }
  .flags { display: flex; flex-wrap: wrap; gap: 6px; }
  .grid2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(380px, 1fr)); gap: 12px; }
  .card { background: var(--bg-1); border: 1px solid var(--line-0); border-radius: var(--r-2); padding: 12px 14px; display: flex; flex-direction: column; gap: 8px; }
  .card.danger { border-color: color-mix(in oklch, var(--bad) 55%, var(--line-0)); }
  .chead { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .chead h2 { margin: 0; font-size: var(--fs-md); color: var(--fg-0); }
  .badges, .chips { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .chip { font-size: var(--fs-xs); color: var(--fg-2); background: var(--bg-2); padding: 2px 7px; border-radius: var(--r-1); }
  .pill { font-size: var(--fs-xs); padding: 2px 8px; border-radius: 999px; border: 1px solid var(--line-1); background: var(--bg-2); color: var(--fg-1); }
  .pill.ok { border-color: color-mix(in oklch, var(--ok) 45%, transparent); color: var(--ok); }
  .pill.warn { border-color: color-mix(in oklch, var(--warn) 45%, transparent); color: var(--warn); }
  .pill.bad { border-color: color-mix(in oklch, var(--bad) 50%, transparent); color: var(--bad); }
  .pill.info { border-color: color-mix(in oklch, var(--focus) 45%, transparent); color: var(--focus); }
  .tbl, .kv { width: 100%; border-collapse: collapse; font-size: var(--fs-xs); }
  .tbl th, .tbl td, .kv td { padding: 4px 6px; border-bottom: 1px solid var(--line-0); }
  .tbl th { text-align: left; color: var(--fg-3); font-weight: 500; }
  .tbl tr.hi td { color: var(--warn); font-weight: 600; }
  .tbl.compact { margin-top: 4px; }
  .r { text-align: right !important; }
  .cap { text-transform: capitalize; }
  .mono { font-family: var(--font-mono); }
  .oktxt { color: var(--ok); }
  .badtxt { color: var(--bad); }
  .banner.bad { padding: 10px 12px; border: 1px solid var(--bad); border-radius: var(--r-1); color: var(--bad); font-size: var(--fs-sm); }
  .empty { padding: 36px; text-align: center; color: var(--fg-2); }
</style>
