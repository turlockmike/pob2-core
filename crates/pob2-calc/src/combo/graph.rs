//! Parallel overlay evaluation of combat-state masks, producer → consumer graph construction, and DPS attribution.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;

use super::apl::{apl_to_text, compile_apl, default_apl};
use super::inventory::{inventory, state_eval, Raw, StateEval, CADENCE_KEYS};
use super::timeline::{best_window, run_timeline};
use super::{
    ComboEdge, ComboGraph, ComboMemo, ComboNode, ComboOptions, ComboResult, ComboSkill, ComboState,
    ComboWhatif, AMMO_SWITCH_S, CAP08, MAX_EXACT_STATES, MAX_WINDOW_S,
};
use crate::fulldps::FullDpsResult;
use crate::overlay::{overlay_doc, overlay_full_dps, overlay_main_eval, Engine, OverlayEdit};
use crate::snapshot::BaseSnapshot;
use crate::sweep::{clock_elapsed_ms, clock_start, par_run, SweepControl};

/// Evaluate the combo engine over `snap` (which must carry Full DPS).
// @spec CAP-08#6.10
pub fn evaluate_combo(eng: &Engine<'_>, snap: &BaseSnapshot, opts: &ComboOptions) -> Result<ComboResult, Diagnostic> {
    evaluate_combo_with(eng, snap, &[], opts, &SweepControl::default())
}

/// Combo-aware what-if: the combo result without and with `edits` (every state evaluation of
/// the "after" side carries the overlay).
// @spec CAP-08#6.10, CAP-09#4
pub fn combo_whatif(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit], opts: &ComboOptions) -> Result<ComboWhatif, Diagnostic> {
    let before = evaluate_combo(eng, snap, opts)?;
    let after = evaluate_combo_with(eng, snap, edits, opts, &SweepControl::default())?;
    Ok(ComboWhatif { delta_sustained: after.sustained_dps - before.sustained_dps, delta_burst: after.burst_dps - before.burst_dps, delta_static: after.static_full_dps - before.static_full_dps, before, after })
}

/// [`evaluate_combo`] over the overlay `base` (combo-aware what-ifs) with sweep control.
// @spec CAP-08#6.10
pub fn evaluate_combo_with(eng: &Engine<'_>, snap: &BaseSnapshot, base: &[OverlayEdit], opts: &ComboOptions, ctl: &SweepControl<'_>) -> Result<ComboResult, Diagnostic> {
    if snap.fulldps.is_none() {
        return Err(Diagnostic::error("combo.needs_fulldps", CAP08, "combo", "combo evaluation needs a snapshot built with Full DPS"));
    }
    if !(opts.window > 0.0 && opts.window <= MAX_WINDOW_S) {
        return Err(Diagnostic::error("combo.bad_window", CAP08, "window", format!("window must be in (0, {MAX_WINDOW_S}] s, got {}", opts.window)));
    }
    if opts.burst_window.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Err(Diagnostic::error("combo.bad_window", CAP08, "burst_window", format!("burst_window must be > 0 s, got {}", opts.burst_window)));
    }
    let t_cold = clock_start();
    let mut diagnostics = Vec::new();
    let doc = overlay_doc(eng, snap, base)?;
    let mut raws = inventory(eng.cat, &doc);
    let with_base = |extra: Vec<OverlayEdit>| -> Vec<OverlayEdit> { base.iter().cloned().chain(extra).collect() };

    // 1. Cadence per group (its main active skill), in parallel, fixed order.
    let groups: Vec<u32> = raws.iter().filter(|r| r.main_of_group && !r.skill.persistent).map(|r| r.skill.group).collect::<BTreeSet<_>>().into_iter().collect();
    let cad: Vec<Option<Result<BTreeMap<String, f64>, Diagnostic>>> = par_run(groups.len(), opts.threads, ctl, |i| {
        overlay_main_eval(eng, snap, &with_base(vec![OverlayEdit::SetMain { group: groups[i] }])).map(|e| CADENCE_KEYS.iter().filter_map(|k| e.output(k).map(|v| (k.to_string(), v))).collect())
    });
    let mut evaluations = groups.len() as u32;
    let mut cadence: BTreeMap<u32, BTreeMap<String, f64>> = BTreeMap::new();
    for (g, r) in groups.iter().zip(cad) {
        match r {
            Some(Ok(m)) => {
                cadence.insert(*g, m);
            }
            Some(Err(d)) => return Err(d),
            None => return Err(cancelled()),
        }
    }
    for r in raws.iter_mut() {
        let out = if r.main_of_group { cadence.get(&r.skill.group) } else { None };
        let get = |k: &str| out.and_then(|m| m.get(k)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        let cast_rate = get("CastRate");
        let speed = get("Speed");
        let cooldown = get("Cooldown");
        r.skill.cooldown = cooldown;
        let reload = get("EffectiveReloadTime");
        let firing = get("TotalFiringTime");
        let channel = get("ChannelTime");
        let mut action = if reload > 0.0 && firing > 0.0 {
            // One Crossbow cycle: fire the clip, reload, optional 300 ms ammo switch.
            firing + reload + if opts.ammo_switch { AMMO_SWITCH_S } else { 0.0 }
        } else if channel > 0.0 {
            channel
        } else if cast_rate > 0.0 {
            1.0 / cast_rate
        } else if speed > 0.0 && cooldown <= 0.0 {
            1.0 / speed
        } else {
            r.cat_cast_time
        };
        if r.skill.persistent {
            action = 0.0;
        }
        r.skill.action_time = action;
        let rate = if cast_rate > 0.0 { cast_rate } else if action > 0.0 { 1.0 / action } else { 0.0 };
        r.skill.uses = if cooldown > 0.0 && speed > 0.0 && speed < rate - 1e-9 { (speed * cooldown).round().max(1.0) as u32 } else { r.cat_uses.max(1.0) as u32 };
        let total = get("TotalDPS");
        if r.skill.roles.iter().any(|x| x == "damage") && !r.skill.persistent && total > 0.0 {
            let per_s = if reload > 0.0 && firing > 0.0 { 1.0 / (firing + reload) } else if speed > 0.0 { speed } else { rate };
            r.skill.damage_per_use = if per_s > 0.0 { total / per_s } else { 0.0 };
        }
        let dmod = match get("DurationMod") {
            v if v > 0.0 => v,
            _ => 1.0,
        };
        let duration = match r.state_kind.as_deref() {
            Some("exposure") if r.detonation > 0.0 || r.secondary_duration > 0.0 => r.detonation + r.secondary_duration * dmod,
            Some(_) => match get("Duration") {
                v if v > 0.0 => v,
                _ => r.base_duration.max(r.secondary_duration) * dmod,
            },
            None => 0.0,
        };
        r.base_duration = duration;
    }

    // 2. States: timed (mask bits) and persistent producers.
    let mut states: Vec<ComboState> = Vec::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    for r in raws.iter_mut() {
        let Some(kind) = r.state_kind.clone() else { continue };
        let timed = !r.skill.persistent;
        if timed && r.base_duration <= 0.0 {
            diagnostics.push(Diagnostic::info("combo.no_duration", CAP08, r.skill.name.clone(), format!("{} has no duration; treated as a payoff skill", r.skill.name)));
            continue;
        }
        let mut id = if kind == "exposure" { "exposure".to_string() } else { r.skill.slug.clone() };
        let mut n = 2;
        while used_ids.contains(&id) {
            id = format!("{}_{n}", if kind == "exposure" { "exposure" } else { &r.skill.slug });
            n += 1;
        }
        used_ids.insert(id.clone());
        r.skill.state = Some(id.clone());
        states.push(ComboState {
            id,
            kind,
            group: r.skill.group,
            index: r.skill.index,
            producer: r.skill.name.clone(),
            duration: if timed { r.base_duration } else { 0.0 },
            delay: if timed { r.curse_delay } else { 0.0 },
            persistent: !timed,
            bit: None,
            ..Default::default()
        });
    }
    let mut timed: Vec<usize> = states.iter().enumerate().filter(|(_, s)| !s.persistent).map(|(i, _)| i).collect();
    if timed.len() > 63 {
        diagnostics.push(Diagnostic::warning("combo.state_bitmask_cap", CAP08, "states", format!("{} timed states capped to 63 bitmask slots", timed.len())));
        timed.truncate(63);
    }
    for (b, &i) in timed.iter().enumerate() {
        states[i].bit = Some(b as u32);
    }
    let n = timed.len();
    let exact = n <= MAX_EXACT_STATES;
    if !exact {
        diagnostics.push(Diagnostic::warning("combo.state_additive", CAP08, "states", format!("{n} timed states > {MAX_EXACT_STATES}: combined states use additive single-off deltas")));
    }
    let payoff_groups: BTreeSet<u32> = raws.iter().filter(|r| !r.skill.persistent && r.skill.damage_per_use > 0.0).map(|r| r.skill.group).collect();
    let full = 1u64.checked_shl(n as u32).map_or(u64::MAX, |v| v - 1);
    // Masks to evaluate: all (exact) or all-on + single-off; plus persistent producers off.
    let masks: Vec<u64> = if exact { (0..=full).rev().collect() } else { std::iter::once(full).chain((0..n).map(|b| full & !(1u64 << b))).collect() };
    let persist: Vec<usize> = states.iter().enumerate().filter(|(_, s)| s.persistent).map(|(i, _)| i).collect();
    let jobs: Vec<Vec<OverlayEdit>> = masks
        .iter()
        .map(|m| with_base(timed.iter().enumerate().filter(|(b, _)| m & (1u64 << b) == 0).map(|(_, &i)| disable(&states[i])).collect()))
        .chain(persist.iter().map(|&i| with_base(vec![disable(&states[i])])))
        .collect();
    let evals: Vec<Option<Result<Option<FullDpsResult>, Diagnostic>>> = par_run(jobs.len(), opts.threads, ctl, |i| overlay_full_dps(eng, snap, &jobs[i]));
    evaluations += jobs.len() as u32;
    let mut results: Vec<StateEval> = Vec::with_capacity(jobs.len());
    for r in evals {
        match r {
            Some(Ok(Some(f))) => results.push(state_eval(&f, &payoff_groups)),
            Some(Ok(None)) => return Err(Diagnostic::error("combo.needs_fulldps", CAP08, "combo", "combo evaluation needs a snapshot built with Full DPS")),
            Some(Err(d)) => return Err(d),
            None => return Err(cancelled()),
        }
    }
    let persist_evals: Vec<StateEval> = results.split_off(masks.len());
    let mut memo: BTreeMap<u64, StateEval> = masks.iter().copied().zip(results).collect();
    let all_on = memo.get(&full).cloned().unwrap_or_default();
    if !exact {
        // Additive model: D(S) = max(0, D(all) - Σ_{k ∉ S} Δ_k).
        let deltas: Vec<f64> = (0..n).map(|b| all_on.continuous() - memo.get(&(full & !(1u64 << b))).map_or(0.0, StateEval::continuous)).collect();
        let lookup = move |m: u64| (all_on.continuous() - (0..n).filter(|b| m & (1u64 << b) == 0).map(|b| deltas[b]).sum::<f64>()).max(0.0);
        let _ = &lookup;
        memo.retain(|k, _| *k == full || (full & !k).count_ones() == 1);
        // Materialize lazily in the timeline via `continuous_of`.
        return finish(eng, opts, raws, states, memo, persist_evals, persist, Some(Box::new(lookup)), n, evaluations, t_cold, diagnostics, doc.groups().len());
    }
    finish(eng, opts, raws, states, memo, persist_evals, persist, None, n, evaluations, t_cold, diagnostics, doc.groups().len())
}

/// Overlay edit disabling a state's producer gem.
// @spec CAP-08#6.10
fn disable(s: &ComboState) -> OverlayEdit {
    OverlayEdit::SetGem { group: s.group, index: s.index, gem: None, level: None, quality: None, enabled: Some(false) }
}

// @spec CAP-08#6.10, CAP-09#5
fn cancelled() -> Diagnostic {
    Diagnostic::error("sweep.cancelled", CAP08, "combo", "combo evaluation was cancelled")
}

type Lookup = Box<dyn Fn(u64) -> f64>;

/// Graph, APL, timeline and attribution over the memoized states.
// @spec CAP-08#6.10
#[allow(clippy::too_many_arguments)]
fn finish(
    _eng: &Engine<'_>,
    opts: &ComboOptions,
    raws: Vec<Raw>,
    mut states: Vec<ComboState>,
    memo: BTreeMap<u64, StateEval>,
    persist_evals: Vec<StateEval>,
    persist: Vec<usize>,
    lookup: Option<Lookup>,
    n: usize,
    evaluations: u32,
    t_cold: Option<std::time::Instant>,
    mut diagnostics: Vec<Diagnostic>,
    _groups: usize,
) -> Result<ComboResult, Diagnostic> {
    let full: u64 = 1u64.checked_shl(n as u32).map_or(u64::MAX, |v| v - 1);
    let all_on = memo.get(&full).cloned().unwrap_or_default();
    let continuous_of = |m: u64| -> f64 {
        match memo.get(&m) {
            Some(s) => s.continuous(),
            None => lookup.as_ref().map_or(all_on.continuous(), |f| f(m)),
        }
    };
    let cold_ms = clock_elapsed_ms(t_cold);

    // Static enabled DPS per state and graph edges per consumer.
    let mut graph = ComboGraph::default();
    let mut skills: Vec<ComboSkill> = raws.iter().map(|r| r.skill.clone()).collect();
    for s in &skills {
        graph.nodes.push(ComboNode { id: format!("g{}:{}", s.group, s.index), label: s.name.clone(), kind: "skill".into(), group: Some(s.group), roles: s.roles.clone() });
    }
    for (si, st) in states.iter_mut().enumerate() {
        let off: Option<&StateEval> = match st.bit {
            Some(b) => memo.get(&(full & !(1 << b))),
            None => persist.iter().position(|&p| p == si).map(|k| &persist_evals[k]),
        };
        let Some(off) = off else { continue };
        st.enabled_dps_static = all_on.continuous() - off.continuous();
        st.enabled_il_static = all_on.il - off.il;
        let sid = format!("state:{}", st.id);
        graph.nodes.push(ComboNode { id: sid.clone(), label: format!("{} ({})", st.id, st.producer), kind: "state".into(), group: Some(st.group), roles: vec![st.kind.clone()] });
        graph.edges.push(ComboEdge { from: format!("g{}:{}", st.group, st.index), to: sid.clone(), kind: "applies".into(), dps: st.enabled_dps_static });
        let keys: BTreeSet<&String> = all_on.consumers.keys().chain(off.consumers.keys()).collect();
        for k in keys {
            let d = all_on.consumers.get(k).copied().unwrap_or(0.0) - off.consumers.get(k).copied().unwrap_or(0.0);
            if d.abs() > 1e-6 {
                if k.starts_with("ailment:") && !graph.nodes.iter().any(|x| &x.id == k) {
                    graph.nodes.push(ComboNode { id: k.clone(), label: k.trim_start_matches("ailment:").to_string(), kind: "ailment".into(), group: None, roles: vec![] });
                }
                let to = if let Some(g) = k.strip_prefix('g') { skills.iter().find(|s| format!("{}", s.group) == g).map_or(k.clone(), |s| format!("g{}:{}", s.group, s.index)) } else { k.clone() };
                graph.edges.push(ComboEdge { from: sid.clone(), to, kind: if d < 0.0 && st.kind == "curse" { "curse_slot".into() } else { "enables".into() }, dps: d });
            }
        }
        if st.kind == "curse" && st.enabled_dps_static < -1e-6 {
            diagnostics.push(
                Diagnostic::warning("combo.curse_slot_contention", CAP08, st.producer.clone(), format!("{} lowers Full DPS by {:.1}: it takes a curse slot from a stronger curse", st.producer, -st.enabled_dps_static))
                    .with_data(serde_json::json!({ "state": st.id, "dps": st.enabled_dps_static })),
            );
        }
    }
    for s in skills.iter().filter(|s| s.weapon_set.is_some() && s.state.is_some()) {
        graph.edges.push(ComboEdge { from: format!("g{}:{}", s.group, s.index), to: format!("weapon_set:{}", s.weapon_set.unwrap_or(1)), kind: "swap".into(), dps: 0.0 });
    }
    for s in skills.iter_mut() {
        s.actor_dps = all_on.consumers.get(&format!("g{}", s.group)).copied().unwrap_or(0.0);
        if s.persistent {
            s.uptime = 1.0;
        }
    }

    // APL.
    if opts.apl.is_none() {
        for st in states.iter().filter(|s| !s.persistent && s.enabled_dps_static <= 0.0) {
            diagnostics.push(Diagnostic::info("combo.apl_skipped_producer", CAP08, st.producer.clone(), format!("default APL leaves out {}: its state enables {:.1} DPS", st.producer, st.enabled_dps_static)));
        }
    }
    let (apl_source, apl) = match &opts.apl {
        Some(a) => ("custom".to_string(), a.clone()),
        None => ("auto".to_string(), default_apl(&skills, &states)),
    };
    let rules = compile_apl(&apl, &skills)?;

    // Timeline.
    let t_tl = clock_start();
    let tl = run_timeline(opts, &skills, &states, &rules, &raws, &continuous_of, n);
    let timeline_ms = clock_elapsed_ms(t_tl);
    for w in &tl.warnings {
        diagnostics.push(Diagnostic::warning("combo.apl_rule", CAP08, "apl", w.clone()));
    }

    // Attribution: uptime-weighted enabled DPS = ∫ (D(S) - D(S \ k)) dt / W over segments.
    let w = opts.window;
    for st in states.iter_mut() {
        if let Some(b) = st.bit {
            let mut on = 0.0;
            let mut gain = 0.0;
            for seg in &tl.segments {
                if seg.mask & (1 << b) != 0 {
                    on += seg.t1 - seg.t0;
                    gain += (continuous_of(seg.mask) - continuous_of(seg.mask & !(1 << b))) * (seg.t1 - seg.t0);
                }
            }
            st.uptime = on / w;
            st.enabled_dps = gain / w;
        } else {
            st.uptime = 1.0;
            st.enabled_dps = st.enabled_dps_static;
        }
    }
    for (i, s) in skills.iter_mut().enumerate() {
        s.casts = tl.casts[i];
        s.action_share = tl.action[i] / w;
        s.direct_dps = tl.direct[i] / w;
        if let Some(st) = s.state.as_ref().and_then(|id| states.iter().find(|x| &x.id == id)) {
            s.uptime = st.uptime;
            s.enabled_dps = st.enabled_dps;
            s.enabled_dps_static = st.enabled_dps_static;
        }
    }
    let total: f64 = tl.continuous_damage + tl.direct.iter().sum::<f64>();
    let (burst, start) = best_window(&tl, opts.burst_window.min(w), &continuous_of);
    Ok(ComboResult {
        window: w,
        burst_window: opts.burst_window.min(w),
        sustained_dps: total / w,
        burst_dps: burst,
        burst_start: start,
        static_full_dps: all_on.full_dps,
        continuous_dps: all_on.continuous(),
        skills,
        states,
        graph,
        apl_text: apl_to_text(&apl),
        apl_source,
        apl,
        timeline: tl.events,
        memo: ComboMemo { states: n as u32, masks: memo.len() as u32, exact: lookup.is_none(), evaluations, cold_ms, timeline_ms },
        diagnostics,
    })
}
