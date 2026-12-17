//! Bounded analysis of a user-supplied contract. Graph facts describe the
//! contract; observations describe the trace. Neither implies PLC behavior.
use super::{Bounds, Model, Names, SimCase, SimControl, SimRequest, SimTick, Values};
use std::collections::BTreeMap as Map;
use vijeo_core::{SequenceEvent, SequenceResult, SequenceSpec, SimTransition, StateMachine, VijeoError, VijeoResult};

type Edges = Map<(String, String), u32>;
fn edges(map: Edges) -> Vec<SimTransition> {
    map.into_iter().map(|((from, to), count)| SimTransition { from, to, count }).collect()
}
pub(super) fn communication(cases: &[SimCase], limit: u32) -> Vec<SimTransition> {
    let mut map = Edges::new();
    for case in cases {
        let mut prior = None;
        for t in &case.ticks {
            let state = match (t.sample, t.permit) {
                (None, _) => "bad_quality",
                (Some(n), _) if !(1..=32767).contains(&n) => "invalid_counter",
                _ if t.repeats >= limit => "stale",
                (_, Some(true)) => "permit_on",
                (_, Some(false)) => "permit_off",
                _ => "unknown",
            };
            if let Some(p) = prior {
                if !t.restarted && p != state {
                    *map.entry((String::from(p), state.into())).or_default() += 1;
                }
            }
            prior = Some(state);
        }
    }
    edges(map)
}

fn invalid(reason: &str) -> VijeoError {
    VijeoError::invalid("sequence", reason)
}
pub(super) fn input_valid(name: &str, v: Option<i32>, hb: &str, inputs: &Bounds) -> bool {
    let key = name.to_ascii_lowercase();
    if key == "_userlevel" {
        return v.is_none_or(|n| n >= 0);
    }
    key != hb && inputs.get(&key).is_some_and(|r| v.is_none_or(|n| r.contains(&n)))
}
pub(super) fn validate(spec: &SequenceSpec, req: &SimRequest, model: &Model, inputs: &Bounds) -> VijeoResult<()> {
    let len = req.samples.as_ref().ok_or_else(|| invalid("Provide custom samples for a sequence"))?.len();
    if spec.frames.len() > len || spec.feedback.len() > 64 {
        return Err(invalid("Too many frames or feedback mappings"));
    }
    let mut ticks = std::collections::BTreeSet::new();
    for frame in &spec.frames {
        if frame.tick == 0 || frame.tick as usize > len || !ticks.insert(frame.tick) || frame.inputs.len() > 64 {
            return Err(invalid("Frames require unique 1-based ticks inside samples and at most 64 updates"));
        }
        let mut keys = Names::new();
        for (name, value) in &frame.inputs {
            if !keys.insert(name.to_ascii_lowercase()) || !input_valid(name, *value, &model.heartbeat, inputs) {
                return Err(invalid("Frame input is ambiguous, reserved, unknown or out of bounds"));
            }
        }
    }
    for (id, f) in &spec.feedback {
        if model.sites.iter().filter(|s| s.info.id == *id).count() != 1
            || !(1..=128).contains(&f.within)
            || f.tag.eq_ignore_ascii_case("_userlevel")
            || !input_valid(&f.tag, Some(f.expected), &model.heartbeat, inputs)
            || model.sites.iter().any(|s| s.info.destination.eq_ignore_ascii_case(&f.tag))
        {
            return Err(invalid(
                "Feedback requires one control, a separate external input, a valid expected value and a deadline of 1..128 ticks",
            ));
        }
    }
    if let Some(m) = &spec.machine {
        if m.states.is_empty() || m.states.len() > 32 || m.goals.is_empty() || m.goals.len() > 32 {
            return Err(invalid("Specify 1..32 states and goals"));
        }
        let names: Names = m.states.iter().map(|s| s.name.clone()).collect();
        if names.len() != m.states.len() || !names.contains(&m.initial) || m.goals.iter().any(|n| !names.contains(n)) {
            return Err(invalid("State names must be unique, with a declared initial state and goals"));
        }
        for s in &m.states {
            if s.name.trim().is_empty()
                || s.name.len() > 64
                || s.next.len() > 32
                || s.next.iter().any(|n| !names.contains(n))
                || s.when.is_empty()
                || s.when.len() > 16
                || s.max_ticks == Some(0)
            {
                return Err(invalid("Invalid state name, transition, predicate or dwell limit"));
            }
            let mut seen = Names::new();
            for (name, &v) in &s.when {
                let key = name.to_ascii_lowercase();
                let valid = match key.as_str() {
                    "@quality" | "@stale" | "@permit" => matches!(v, 0 | 1),
                    "@pending" | "@open" | "@unknown" | "@blocked" => v >= 0,
                    "@sample" => inputs.get(&model.heartbeat).is_some_and(|r| r.contains(&v)),
                    "_userlevel" => v >= 0,
                    _ => inputs.get(&key).or_else(|| model.writable.get(&key)).is_some_and(|r| r.contains(&v)),
                };
                if !seen.insert(key) || !valid {
                    return Err(invalid("Undeclared, repeated or out-of-range state predicate"));
                }
            }
        }
    }
    Ok(())
}
fn emit(out: &mut SequenceResult, tick: u32, kind: &str, detail: impl Into<String>) {
    out.events.push(SequenceEvent { tick, kind: kind.into(), detail: detail.into() });
}

fn graph(m: &StateMachine, out: &mut SequenceResult) {
    let mut reachable = Names::from([m.initial.clone()]);
    let mut finish: Names = m.goals.iter().cloned().collect();
    for _ in 0..m.states.len() {
        for s in &m.states {
            if reachable.contains(&s.name) {
                reachable.extend(s.next.iter().cloned())
            }
            if s.next.iter().any(|n| finish.contains(n)) {
                finish.insert(s.name.clone());
            }
        }
    }
    for s in &m.states {
        if !reachable.contains(&s.name) {
            emit(out, 0, "unreachable", s.name.clone())
        } else if !finish.contains(&s.name) {
            emit(out, 0, "no_goal_path", s.name.clone())
        }
    }
}

struct Pending {
    control: String,
    start: u32,
    prior: Option<i32>,
    expired: bool,
}
#[derive(Default)]
pub(super) struct Runner {
    pub result: SequenceResult,
    history: Vec<String>,
    seen: Names,
    dwell: u32,
    edges: Edges,
    requests: Map<String, Pending>,
    changes: Map<String, Option<i32>>,
}
impl Runner {
    pub fn start(spec: &SequenceSpec) -> Self {
        let mut r = Self::default();
        if let Some(m) = &spec.machine {
            graph(m, &mut r.result)
        }
        r
    }
    pub fn frame(&mut self, spec: &SequenceSpec, tick: u32, tags: &mut Values) {
        if let Some(f) = spec.frames.iter().find(|f| f.tick == tick) {
            for (k, v) in &f.inputs {
                self.changes.insert(k.to_ascii_lowercase(), *v);
            }
        }
        for (k, v) in &self.changes {
            if let Some(n) = v {
                tags.insert(k.clone(), *n);
            } else {
                tags.remove(k);
            }
        }
    }
    pub fn step(&mut self, req: &SimRequest, t: &SimTick, stale: bool, tags: &Values, gates: &Map<&str, (&SimControl, Option<bool>)>) {
        let Some(spec) = &req.sequence else { return };
        let out = &mut self.result;
        let tick = t.tick;
        if t.restarted {
            for (_, p) in std::mem::take(&mut self.requests) {
                if !p.expired {
                    emit(out, tick, "restart_pending", p.control)
                }
            }
            self.history.clear();
            self.dwell = 0;
        }
        // Process feedback before new attempts. Only a fresh transition
        // after the attempt counts, including on the deadline itself.
        self.requests.retain(|_, p| {
            let f = &spec.feedback[&p.control];
            let value = if stale { None } else { tags.get(&f.tag.to_ascii_lowercase()).copied() };
            if value == Some(f.expected) && p.prior.is_some_and(|n| n != f.expected) {
                emit(
                    out,
                    tick,
                    if p.expired { "late_feedback" } else { "feedback_edge" },
                    format!("{} after {} ticks", p.control, tick - p.start),
                );
                return false;
            }
            if value.is_none() && p.prior.is_some() && !p.expired {
                emit(out, tick, "feedback_interrupted", p.control.clone())
            }
            p.prior = value;
            if !p.expired && tick - p.start >= f.within {
                emit(out, tick, "timeout", p.control.clone());
                p.expired = true
            }
            true
        });
        let mut simultaneous = Map::new();
        for a in req.attempts.iter().filter(|a| a.tick == tick) {
            let (site, gate) = gates[a.control.as_str()];
            if gate != Some(true) {
                emit(out, tick, if gate.is_none() { "unknown_gate" } else { "blocked" }, a.control.clone());
                continue;
            }
            let dest = site.destination.to_ascii_lowercase();
            if stale || t.permit == Some(false) {
                emit(out, tick, "open_during_inhibition", a.control.clone())
            }
            if let Some(other) = simultaneous.insert(dest.clone(), site.operation.as_str()) {
                if other != site.operation {
                    emit(out, tick, "simultaneous_conflict", site.destination.clone())
                }
            }
            if let Some(prior) = self.requests.get(&dest).filter(|p| !p.expired) {
                let kind = if prior.control == a.control { "duplicate_pending" } else { "competing_pending" };
                emit(out, tick, kind, format!("{} while waiting for {}", a.control, prior.control));
                continue;
            }
            self.requests.remove(&dest);
            let Some(f) = spec.feedback.get(&a.control) else {
                emit(out, tick, "no_feedback_contract", a.control.clone());
                continue;
            };
            let prior = if stale { None } else { tags.get(&f.tag.to_ascii_lowercase()).copied() };
            if prior == Some(f.expected) {
                emit(out, tick, "preexisting_feedback", a.control.clone())
            }
            self.requests.insert(dest, Pending { control: a.control.clone(), start: tick, prior, expired: false });
            emit(out, tick, "tracking", a.control.clone());
        }
        let pending = self.requests.values().filter(|p| !p.expired).count() as u32;
        out.pending.push(pending);
        let Some(m) = &spec.machine else { return };
        let mut matches = vec![];
        let mut ambiguous = false;
        for s in &m.states {
            let mut unknown = false;
            let possible = s.when.iter().all(|(key, &expected)| {
                let name = key.to_ascii_lowercase();
                let value = match name.as_str() {
                    "@quality" => Some(i32::from(t.sample.is_some())),
                    "@stale" => Some(i32::from(stale)),
                    "@permit" => t.permit.map(i32::from),
                    "@sample" => t.sample,
                    "@pending" => Some(pending as i32),
                    "@open" => Some(t.open as i32),
                    "@blocked" => Some(t.blocked as i32),
                    "@unknown" => Some(t.unknown as i32),
                    _ => tags.get(&name).copied(),
                };
                if let Some(v) = value {
                    v == expected
                } else {
                    unknown = true;
                    true
                }
            });
            if possible {
                if unknown {
                    ambiguous = true
                } else {
                    matches.push(s)
                }
            }
        }
        if matches.len() != 1 || ambiguous {
            let kind = if matches.len() > 1 {
                "overlap"
            } else if ambiguous {
                "unknown_state"
            } else {
                "gap"
            };
            emit(out, tick, kind, matches.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "));
            self.history.clear();
            self.dwell = 0;
            out.state_trace.push(None);
            return;
        }
        let current = matches[0];
        let name = &current.name;
        if t.restarted && *name != m.initial {
            emit(out, tick, "unexpected_initial", name.clone())
        }
        if self.history.last() != Some(name) {
            if let Some(prev) = self.history.last() {
                *self.edges.entry((prev.clone(), name.clone())).or_default() += 1;
                let source = m.states.iter().find(|s| s.name == *prev).unwrap();
                if !source.next.contains(name) {
                    emit(out, tick, "forbidden_transition", format!("{prev} -> {name}"))
                }
            }
            self.history.push(name.clone());
            self.dwell = 0;
            if let [.., a, b, c, d] = &self.history[..] {
                if a == c && b == d {
                    emit(out, tick, "alternating_states", format!("{a} / {b}"))
                }
            }
        }
        self.dwell += 1;
        if current.max_ticks == Some(self.dwell - 1) {
            emit(out, tick, "dwell_exceeded", name.clone())
        }
        self.seen.insert(name.clone());
        out.state_trace.push(Some(name.clone()));
    }
    pub fn finish(mut self, spec: &SequenceSpec, case: &SimCase) -> SequenceResult {
        let tick = case.ticks.len() as u32;
        if !case.completed {
            emit(&mut self.result, tick + 1, "incomplete_replay", "No conclusion for remaining ticks")
        }
        for p in self.requests.into_values().filter(|p| !p.expired) {
            emit(&mut self.result, tick, "pending_at_end", p.control)
        }
        if let Some(m) = &spec.machine {
            self.result.unvisited = m.states.iter().filter(|s| !self.seen.contains(&s.name)).map(|s| s.name.clone()).collect();
            if case.completed {
                if let Some(last) = self.history.last() {
                    if !m.goals.contains(last) {
                        emit(&mut self.result, tick, "non_goal_end", last.clone())
                    }
                }
            }
        }
        self.result.transitions = edges(self.edges);
        self.result
    }
}
