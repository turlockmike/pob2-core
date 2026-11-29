//! Deterministic event-driven APL timeline walk and optimal burst-window scanner.

use std::collections::{BTreeMap, BTreeSet};

use super::apl::{CAction, CmpOp, Compiled, Expr};
use super::inventory::Raw;
use super::{ComboEvent, ComboOptions, ComboSkill, ComboState, EPS, MAX_EVENTS, MAX_STEPS, MIN_ACTION_S, THRESHOLD_S, WEAPON_SWAP_S};

/// Piecewise-constant combat-state segment.
#[derive(Debug, Clone, Copy)]
pub(super) struct Segment {
    pub(super) t0: f64,
    pub(super) t1: f64,
    pub(super) mask: u64,
}

pub(super) struct Timeline {
    pub(super) segments: Vec<Segment>,
    /// `(t, damage)` of every payoff hit.
    pub(super) hits: Vec<(f64, f64)>,
    pub(super) continuous_damage: f64,
    pub(super) casts: Vec<u32>,
    pub(super) action: Vec<f64>,
    pub(super) direct: Vec<f64>,
    pub(super) events: Vec<ComboEvent>,
    pub(super) warnings: Vec<String>,
}

/// Mutable walk state.
struct Walk<'a> {
    t: f64,
    ws: u8,
    /// Ready time of every stored use per skill.
    uses: Vec<Vec<f64>>,
    /// `(applies_at, expires_at)` per state (timed states indexed by state position).
    windows: Vec<(f64, f64)>,
    counters: BTreeMap<String, f64>,
    casts: Vec<u32>,
    skills: &'a [ComboSkill],
    states: &'a [ComboState],
}

impl Walk<'_> {
    // @spec CAP-08#6.10
    fn state_active(&self, i: usize, t: f64) -> bool {
        let (a, e) = self.windows[i];
        a <= t + EPS && t < e - EPS
    }
    // @spec CAP-08#6.10
    fn remaining(&self, i: usize) -> f64 {
        if self.states[i].persistent {
            return f64::INFINITY;
        }
        // Active or pending (cast, waiting out a curse delay): time until it lapses.
        (self.windows[i].1 - self.t).max(0.0)
    }
    // @spec CAP-08#6.10
    fn mask(&self, t: f64) -> u64 {
        let mut m = 0;
        for (i, s) in self.states.iter().enumerate() {
            if let Some(b) = s.bit {
                if self.state_active(i, t) {
                    m |= 1 << b;
                }
            }
        }
        m
    }
    // @spec CAP-08#6.10
    fn ready_uses(&self, k: usize) -> usize {
        self.uses[k].iter().filter(|r| **r <= self.t + EPS).count()
    }
    // @spec CAP-08#6.10
    fn cd_remaining(&self, k: usize) -> f64 {
        if self.ready_uses(k) > 0 {
            0.0
        } else {
            self.uses[k].iter().fold(f64::INFINITY, |a, r| a.min(*r)) - self.t
        }
    }
    /// Variable lookup (`None` = unknown name → 0).
    // @spec CAP-08#6.10
    fn var(&self, path: &[String], rule_skill: Option<usize>) -> f64 {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        let head = path[0].as_str();
        let field = path.get(1).map(String::as_str);
        match head {
            "time" | "t" => return self.t,
            "weapon_set" | "ws" => return f64::from(self.ws),
            "cooldown" | "cd" => {
                if let Some(k) = rule_skill {
                    return match field {
                        Some("charges") | Some("uses") => self.ready_uses(k) as f64,
                        _ => self.cd_remaining(k),
                    };
                }
                return 0.0;
            }
            _ => {}
        }
        if let Some(i) = self.states.iter().position(|s| s.id == head) {
            return match field {
                None | Some("active") | Some("up") => b(self.states[i].persistent || self.state_active(i, self.t)),
                Some("remaining") => self.remaining(i),
                Some("duration") => self.states[i].duration,
                Some("stacks") => b(self.states[i].persistent || self.state_active(i, self.t)),
                _ => 0.0,
            };
        }
        if let Some(k) = self.skills.iter().position(|s| s.slug == head) {
            let st = self.skills[k].state.as_ref().and_then(|id| self.states.iter().position(|s| &s.id == id));
            return match field {
                Some("cooldown") => self.cd_remaining(k),
                Some("charges") | Some("uses") => self.ready_uses(k) as f64,
                Some("casts") => f64::from(self.casts[k]),
                Some("remaining") => st.map_or(0.0, |i| self.remaining(i)),
                None | Some("active") => st.map_or(0.0, |i| b(self.states[i].persistent || self.state_active(i, self.t))),
                _ => 0.0,
            };
        }
        let counter = match head {
            "broken" => "broken_armour",
            "infusion" => "infusions",
            "seal" => "seals",
            other => other,
        };
        self.counters.get(counter).copied().unwrap_or(0.0)
    }
    // @spec CAP-08#6.10
    fn eval(&self, e: &Expr, rule_skill: Option<usize>) -> f64 {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        match e {
            Expr::Num(v) => *v,
            Expr::Var(p) => self.var(p, rule_skill),
            Expr::Not(a) => b(self.eval(a, rule_skill) == 0.0),
            Expr::And(x, y) => b(self.eval(x, rule_skill) != 0.0 && self.eval(y, rule_skill) != 0.0),
            Expr::Or(x, y) => b(self.eval(x, rule_skill) != 0.0 || self.eval(y, rule_skill) != 0.0),
            Expr::Cmp(x, op, y) => {
                let (l, r) = (self.eval(x, rule_skill), self.eval(y, rule_skill));
                b(match op {
                    CmpOp::Lt => l < r - EPS,
                    CmpOp::Le => l <= r + EPS,
                    CmpOp::Gt => l > r + EPS,
                    CmpOp::Ge => l >= r - EPS,
                    CmpOp::Eq => (l - r).abs() <= EPS,
                    CmpOp::Ne => (l - r).abs() > EPS,
                })
            }
        }
    }
}

/// Event-driven deterministic walk of the APL over the window.
// @spec CAP-08#6.10
pub(super) fn run_timeline(opts: &ComboOptions, skills: &[ComboSkill], states: &[ComboState], rules: &[Compiled], raws: &[Raw], continuous_of: &dyn Fn(u64) -> f64, n: usize) -> Timeline {
    let w = opts.window;
    let start_ws = 1u8;
    let mut walk = Walk {
        t: 0.0,
        ws: start_ws,
        uses: skills.iter().map(|s| vec![0.0; s.uses.max(1) as usize]).collect(),
        windows: states.iter().map(|s| if s.persistent { (0.0, f64::INFINITY) } else if opts.prebuff { (0.0, s.duration) } else { (f64::INFINITY, f64::NEG_INFINITY) }).collect(),
        counters: BTreeMap::new(),
        casts: vec![0; skills.len()],
        skills,
        states,
    };
    let _ = n;
    let mut tl = Timeline { segments: Vec::new(), hits: Vec::new(), continuous_damage: 0.0, casts: Vec::new(), action: vec![0.0; skills.len()], direct: vec![0.0; skills.len()], events: Vec::new(), warnings: Vec::new() };
    let mut warned: BTreeSet<usize> = BTreeSet::new();
    let advance = |walk: &mut Walk<'_>, tl: &mut Timeline, to: f64| {
        let to = to.min(w);
        let mut t = walk.t;
        while t < to - EPS {
            // Next state boundary inside (t, to].
            let mut next = to;
            for &(a, e) in &walk.windows {
                for x in [a, e] {
                    if x > t + EPS && x < next {
                        next = x;
                    }
                }
            }
            let mask = walk.mask(t + (next - t) * 0.5);
            let d = continuous_of(mask) * (next - t);
            tl.continuous_damage += d;
            match tl.segments.last_mut() {
                Some(s) if s.mask == mask && (s.t1 - t).abs() < EPS => s.t1 = next,
                _ => tl.segments.push(Segment { t0: t, t1: next, mask }),
            }
            t = next;
        }
        walk.t = to.max(walk.t);
    };
    let mut steps = 0;
    while walk.t < w - EPS && steps < MAX_STEPS {
        steps += 1;
        let mut acted = false;
        for (ri, r) in rules.iter().enumerate() {
            let rule_skill = match r.action {
                CAction::Cast(k) => Some(k),
                _ => None,
            };
            if let Some(c) = &r.cond {
                if walk.eval(c, rule_skill) == 0.0 {
                    continue;
                }
            }
            if !r.spend.iter().all(|(c, v)| {
                let have = walk.counters.get(c).copied().unwrap_or(0.0);
                if *v < 0.0 {
                    have >= 1.0 - EPS
                } else {
                    have >= v - EPS
                }
            }) {
                continue;
            }
            match r.action {
                CAction::Wait(s) => {
                    push_event(tl_events(&mut tl), walk.t, "wait", None, s);
                    let to = walk.t + s;
                    advance(&mut walk, &mut tl, to);
                    acted = true;
                }
                CAction::Swap(set) => {
                    if walk.ws == set {
                        continue;
                    }
                    walk.ws = set;
                    push_event(tl_events(&mut tl), walk.t, "swap", Some(format!("weapon set {set}")), WEAPON_SWAP_S);
                    let to = walk.t + WEAPON_SWAP_S;
                    advance(&mut walk, &mut tl, to);
                    acted = WEAPON_SWAP_S > 0.0;
                    if !acted {
                        // A 0 s swap changes state; re-scan the rules at the same instant.
                        acted = true;
                    }
                }
                CAction::Cast(k) => {
                    let s = &skills[k];
                    if s.persistent {
                        if warned.insert(ri) {
                            tl.warnings.push(format!("rule {}: {} is persistent (always up) and is never cast", ri + 1, s.name));
                        }
                        continue;
                    }
                    if walk.ready_uses(k) == 0 {
                        continue;
                    }
                    if let Some(set) = s.weapon_set {
                        if walk.ws != set {
                            walk.ws = set;
                            push_event(tl_events(&mut tl), walk.t, "swap", Some(format!("weapon set {set}")), WEAPON_SWAP_S);
                            let to = walk.t + WEAPON_SWAP_S;
                            advance(&mut walk, &mut tl, to);
                        }
                    }
                    // Consume the earliest ready use; it recovers one cooldown after use.
                    if s.cooldown > 0.0 {
                        let slot = walk.uses[k].iter().enumerate().filter(|(_, r)| **r <= walk.t + EPS).min_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i).unwrap_or(0);
                        walk.uses[k][slot] = walk.t + s.cooldown;
                    }
                    let dur = s.action_time.max(MIN_ACTION_S);
                    push_event(tl_events(&mut tl), walk.t, "cast", Some(s.name.clone()), dur);
                    let end = walk.t + dur;
                    advance(&mut walk, &mut tl, end);
                    let in_window = end <= w + EPS;
                    tl.action[k] += dur.min(w - (end - dur)).max(0.0);
                    walk.casts[k] += 1;
                    if in_window && s.damage_per_use > 0.0 {
                        tl.direct[k] += s.damage_per_use;
                        tl.hits.push((end, s.damage_per_use));
                    }
                    if let Some(si) = s.state.as_ref().and_then(|id| states.iter().position(|x| &x.id == id)) {
                        if !states[si].persistent {
                            let st = &states[si];
                            let applies = end + st.delay;
                            let expires = applies + st.duration;
                            let (a, e) = walk.windows[si];
                            // Refreshing before (or within the threshold step of) expiry keeps it up continuously.
                            walk.windows[si] = if a <= applies && e >= applies - 10.0 * THRESHOLD_S { (a, e.max(expires)) } else { (applies, expires) };
                        }
                    }
                    let raw = &raws[k];
                    for (c, v) in raw.counters_gain.iter().chain(r.gain.iter()) {
                        *walk.counters.entry(c.clone()).or_insert(0.0) += v;
                    }
                    for (c, v) in raw.counters_spend.iter().chain(r.spend.iter()) {
                        let e = walk.counters.entry(c.clone()).or_insert(0.0);
                        *e = if *v < 0.0 { 0.0 } else { (*e - v).max(0.0) };
                    }
                    acted = true;
                }
            }
            if acted {
                break;
            }
        }
        if !acted {
            // Idle until the next thing that can change a rule's outcome.
            let mut next = w;
            let t = walk.t;
            let mut consider = |x: f64| {
                if x > t + EPS && x < next {
                    next = x;
                }
            };
            for u in &walk.uses {
                for r in u {
                    consider(*r);
                }
            }
            for (i, &(a, e)) in walk.windows.iter().enumerate() {
                if states[i].persistent {
                    continue;
                }
                consider(a);
                consider(e);
                for r in rules {
                    for c in &r.consts {
                        for x in [e - c, a - c] {
                            consider(x);
                            consider(x + THRESHOLD_S);
                        }
                    }
                }
            }
            for r in rules {
                for c in &r.consts {
                    consider(*c);
                    consider(*c + THRESHOLD_S);
                    for u in &walk.uses {
                        for x in u {
                            consider(x - c);
                            consider(x - c + THRESHOLD_S);
                        }
                    }
                }
            }
            push_event(tl_events(&mut tl), t, "idle", None, next - t);
            advance(&mut walk, &mut tl, next);
        }
    }
    if steps >= MAX_STEPS {
        tl.warnings.push(format!("timeline stopped after {MAX_STEPS} steps"));
    }
    tl.casts = walk.casts.clone();
    tl
}

// @spec CAP-08#6.10
fn tl_events(tl: &mut Timeline) -> &mut Vec<ComboEvent> {
    &mut tl.events
}

/// Append an event (rounded to µs; consecutive idles merge; capped at [`MAX_EVENTS`]).
// @spec CAP-08#6.10
fn push_event(ev: &mut Vec<ComboEvent>, t: f64, action: &str, skill: Option<String>, duration: f64) {
    let r = |v: f64| (v * 1e6).round() / 1e6;
    if action == "idle" {
        if let Some(last) = ev.last_mut() {
            if last.action == "idle" && (last.t + last.duration - t).abs() < 1e-6 {
                last.duration = r(last.duration + duration);
                return;
            }
        }
    }
    if ev.len() < MAX_EVENTS {
        ev.push(ComboEvent { t: r(t), action: action.into(), skill, duration: r(duration) });
    }
}

/// Best burst window: max over windows starting or ending at every segment boundary or hit.
// @spec CAP-08#6.10
pub(super) fn best_window(tl: &Timeline, len: f64, continuous_of: &dyn Fn(u64) -> f64) -> (f64, f64) {
    let end = tl.segments.last().map_or(0.0, |s| s.t1);
    if len <= 0.0 || end <= 0.0 {
        return (0.0, 0.0);
    }
    let mut starts: BTreeSet<u64> = BTreeSet::new();
    let key = |t: f64| (t.clamp(0.0, (end - len).max(0.0)) * 1e6).round() as u64;
    for s in &tl.segments {
        starts.insert(key(s.t0));
        starts.insert(key(s.t1 - len));
    }
    for (t, _) in &tl.hits {
        starts.insert(key(*t));
        starts.insert(key(*t - len));
    }
    let damage = |a: f64| -> f64 {
        let b = a + len;
        let cont: f64 = tl.segments.iter().map(|s| (s.t1.min(b) - s.t0.max(a)).max(0.0) * continuous_of(s.mask)).sum();
        let hits: f64 = tl.hits.iter().filter(|(t, _)| *t >= a - EPS && *t <= b + EPS).map(|(_, d)| d).sum();
        cont + hits
    };
    let mut best = (f64::NEG_INFINITY, 0.0);
    for k in starts {
        let a = k as f64 / 1e6;
        let d = damage(a) / len;
        if d > best.0 + 1e-9 {
            best = (d, a);
        }
    }
    if best.0.is_finite() {
        best
    } else {
        (0.0, 0.0)
    }
}
