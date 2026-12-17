//! Differential replay over one common input schedule. Gate states are
//! compared independently of the operator's ability to reach a control.
use super::*;
use vijeo_core::{Comparison, ComparisonSpec, ControlDelta, DeltaCounts, ExpectationResult};

fn invalid(msg: &str) -> VijeoError {
    VijeoError::invalid("compare", msg)
}
pub fn run_pair(base: &mut swx::Cfb, candidate: &mut swx::Cfb, q: &SimRequest) -> VijeoResult<SimReport> {
    let s = q.compare.as_ref().ok_or_else(|| invalid("Missing comparison spec"))?;
    if q.coverage.is_some()
        || q.diagnose.is_some()
        || q.infer.is_some()
        || q.explore.is_some()
        || !q.attempts.is_empty()
        || q.sequence.as_ref().is_some_and(|x| x.machine.is_some() || !x.feedback.is_empty())
    {
        return Err(invalid("Use shared samples, inputs, watch, sequence frames and compare.expectations. Run other analyses separately"));
    }
    if s.expectations.len() > 128 {
        return Err(invalid("At most 128 expectations"));
    }
    let (mut a, left) = simulate(base, q)?;
    let (b, right) = simulate(candidate, q)?;
    a.comparison = Some(diff(&a, &left, &b, &right, s)?);
    a.notes.push("Comparison covers decoded operations only. Candidate gate closure is not proof of availability. Inspect missing controls, unknowns, notes and changes in supervisor scope.".into());
    Ok(a)
}

fn equivalent(a: &SimControl, b: &SimControl) -> bool {
    a.destination.eq_ignore_ascii_case(&b.destination) && a.operation == b.operation
}
fn record(delta: &mut DeltaCounts, key: &str, at: &str) {
    *delta.counts.entry(key.into()).or_default() += 1;
    delta.first.entry(key.into()).or_insert_with(|| at.into());
}
fn signal<T: Eq>(x: Option<T>, y: Option<T>) -> &'static str {
    match (x, y) {
        (None, None) => "both_unknown",
        (None, Some(_)) => "resolved",
        (Some(_), None) => "lost",
        (Some(a), Some(b)) if a == b => "same",
        _ => "changed",
    }
}
fn state(x: Option<bool>) -> &'static str {
    match x {
        None => "unknown",
        Some(true) => "open",
        Some(false) => "blocked",
    }
}
fn diff(a: &SimReport, left: &GateTrace, b: &SimReport, right: &GateTrace, s: &ComparisonSpec) -> VijeoResult<Comparison> {
    if a.target != b.target
        || a.heartbeat != b.heartbeat
        || a.permit != b.permit
        || a.stale_after != b.stale_after
        || a.cases.len() != b.cases.len()
    {
        return Err(invalid("Targets, heartbeat, permission and scenario definitions must agree"));
    }
    let mut out = Comparison {
        candidate_scope: b.scope.clone(),
        candidate_period_ms: b.period_ms,
        candidate_notes: b.notes.clone(),
        candidate_controls: b.controls.clone(),
        cases: a.cases.len(),
        expect_locked: s.expect_locked,
        ..Default::default()
    };
    let mut used = BTreeSet::new();
    let mut mapping = vec![];
    for v in [&a.controls, &b.controls] {
        if v.iter().map(|c| &c.id).collect::<BTreeSet<_>>().len() != v.len() {
            return Err(invalid("Duplicate control IDs"));
        }
    }
    // A surviving ID always takes precedence. Never reinterpret a reused
    // ID with changed semantics as a rename of another operation.
    for c in &a.controls {
        let exact = b.controls.iter().position(|z| z.id == c.id);
        let candidates: Vec<_> = b
            .controls
            .iter()
            .enumerate()
            .filter(|(_, z)| equivalent(c, z) && !a.controls.iter().any(|x| x.id == z.id))
            .map(|(i, _)| i)
            .collect();
        let unmatched = a.controls.iter().filter(|x| equivalent(c, x) && !b.controls.iter().any(|z| z.id == x.id)).count();
        let (pair, j) = match exact {
            Some(j) if equivalent(c, &b.controls[j]) => ("exact", Some(j)),
            Some(j) => ("retargeted", Some(j)),
            None if candidates.is_empty() => ("removed", None),
            None if candidates.len() == 1 && unmatched == 1 => ("renamed", Some(candidates[0])),
            None => ("ambiguous", None),
        };
        if let Some(k) = j {
            used.insert(k);
        }
        let paired = j.filter(|_| pair != "retargeted");
        mapping.push(paired);
        out.controls.push(ControlDelta {
            baseline: Some(c.id.clone()),
            candidate: j.map(|k| b.controls[k].id.clone()),
            pairing: pair.into(),
            expression_changed: paired.map(|k| c.interlock != b.controls[k].interlock),
            ..Default::default()
        });
    }
    for (k, c) in b.controls.iter().enumerate() {
        if !used.contains(&k) {
            let ambiguous = out.controls.iter().enumerate().any(|(i, d)| d.pairing == "ambiguous" && equivalent(&a.controls[i], c));
            out.controls.push(ControlDelta {
                candidate: Some(c.id.clone()),
                pairing: if ambiguous { "unresolved" } else { "added" }.into(),
                ..Default::default()
            });
        }
    }
    let mut custom = BTreeMap::new();
    for (x, y) in a.cases.iter().zip(&b.cases) {
        if !x.completed || !y.completed || x.name != y.name || x.ticks.len() != y.ticks.len() {
            return Err(invalid("Incomplete or misaligned scenario"));
        }
        for (u, v) in x.ticks.iter().zip(&y.ticks) {
            if (u.tick, u.sample, u.restarted, u.repeats) != (v.tick, v.sample, v.restarted, v.repeats)
                || u.watched.keys().ne(v.watched.keys())
            {
                return Err(invalid("Incompatible stimuli or watch keys"));
            }
            let n = out.ticks;
            if n >= left.len() || n >= right.len() || left[n].len() != a.controls.len() || right[n].len() != b.controls.len() {
                return Err(invalid("Invalid replay dimensions"));
            }
            if x.name == "custom" {
                custom.insert(u.tick, n);
            }
            let at = format!("{} / {}", x.name, u.tick);
            record(out.signals.entry("@permit".into()).or_default(), signal(u.permit, v.permit), &at);
            for (k, value) in &u.watched {
                record(out.signals.entry(k.clone()).or_default(), signal(*value, v.watched[k]), &at)
            }
            for (j, value) in right[n].iter().enumerate() {
                match value {
                    Some(true) => {
                        out.candidate_open += 1;
                        out.first_open.get_or_insert_with(|| format!("{} / {}", at, b.controls[j].id));
                    }
                    None => {
                        out.candidate_unknown += 1;
                        out.first_unknown.get_or_insert_with(|| format!("{} / {}", at, b.controls[j].id));
                    }
                    _ => (),
                }
            }
            let fault = v.restarted || v.sample.is_none() || v.repeats >= b.stale_after || v.permit == Some(false);
            for (i, j) in mapping.iter().enumerate() {
                let Some(j) = j else { continue };
                let (p, q) = (left[n][i], right[n][*j]);
                let d = &mut out.controls[i];
                record(&mut d.outcomes, &format!("{}_to_{}", state(p), state(q)), &at);
                if p == Some(true) && q == Some(false) {
                    if fault {
                        d.closures_on_fault += 1
                    } else {
                        d.closures_outside_fault += 1
                    }
                }
                d.reopened_on_fault += usize::from(fault && p == Some(false) && q == Some(true));
            }
            out.ticks += 1;
        }
    }
    if left.len() != out.ticks || right.len() != out.ticks {
        return Err(invalid("Unexpected extra gate data"));
    }
    let mut seen = BTreeSet::new();
    for e in &s.expectations {
        if !seen.insert((&e.control, e.tick)) || s.expect_locked && e.open {
            return Err(invalid("Duplicate or contradictory expectations"));
        }
        let n = *custom.get(&e.tick).ok_or_else(|| invalid("Expected a 1-based custom tick"))?;
        let i = a.controls.iter().position(|z| z.id == e.control).ok_or_else(|| invalid("Unknown baseline control"))?;
        let value = mapping[i].and_then(|j| right[n][j]);
        out.expectations.push(ExpectationResult {
            control: e.control.clone(),
            tick: e.tick,
            expected_open: e.open,
            baseline: left[n][i],
            candidate: value,
            status: match value {
                None => "unknown",
                Some(x) if x == e.open => "met",
                _ => "failed",
            }
            .into(),
        });
    }
    let structural = out.controls.iter().any(|d| !matches!(d.pairing.as_str(), "exact" | "renamed"));
    let changed = out.controls.iter().any(|d| {
        d.pairing != "exact"
            || d.expression_changed == Some(true)
            || d.outcomes.counts.keys().any(|k| !matches!(k.as_str(), "open_to_open" | "blocked_to_blocked" | "unknown_to_unknown"))
    });
    out.status = if out.expectations.iter().any(|e| e.status == "failed") || s.expect_locked && out.candidate_open > 0 {
        "expectation_failed"
    } else if !a.undecoded_switches.is_empty()
        || !b.undecoded_switches.is_empty()
        || structural
        || out.ticks == 0
        || b.controls.is_empty()
        || out.candidate_unknown > 0
        || out.expectations.iter().any(|e| e.status == "unknown")
    {
        "inconclusive"
    } else if s.expect_locked {
        "locked_observed"
    } else if changed
        || a.scope != b.scope
        || a.period_ms != b.period_ms
        || out.signals.values().any(|v| v.counts.keys().any(|k| k != "same"))
    {
        "review"
    } else {
        "unchanged_on_trace"
    }
    .into();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vijeo_core::GateExpectation;
    fn spec() -> ComparisonSpec {
        ComparisonSpec { path: Default::default(), expect_locked: false, expectations: vec![] }
    }
    fn report(names: &[&str]) -> SimReport {
        let controls = names
            .iter()
            .map(|n| SimControl { id: n.to_string(), destination: "dest".into(), operation: "set".into(), interlock: None })
            .collect();
        let tick = SimTick {
            tick: 1,
            sample: Some(1),
            restarted: true,
            repeats: 0,
            permit: Some(false),
            open: 0,
            blocked: 0,
            unknown: 0,
            attempts: vec![],
            watched: Default::default(),
        };
        SimReport {
            controls,
            stale_after: 5,
            cases: vec![SimCase { name: "custom".into(), completed: true, ticks: vec![tick], observations: vec![] }],
            ..Default::default()
        }
    }
    fn gates(v: &[Option<bool>]) -> GateTrace {
        vec![v.to_vec()]
    }
    const O: Option<bool> = Some(true);
    const B: Option<bool> = Some(false);
    #[test]
    fn undecoded_switch_prevents_false_lockout_success() {
        let a = report(&["existing"]);
        let mut b = a.clone();
        b.undecoded_switches.push("unreadable".into());
        let mut s = spec();
        s.expect_locked = true;
        assert_eq!(diff(&a, &gates(&[B]), &b, &gates(&[B]), &s).unwrap().status, "inconclusive");
        assert_eq!(diff(&b, &gates(&[B]), &a, &gates(&[B]), &s).unwrap().status, "inconclusive");
        assert_eq!(diff(&a, &gates(&[B]), &b, &gates(&[O]), &s).unwrap().status, "expectation_failed");
    }
    #[test]
    fn unique_rename_survives_reorder() {
        let a = report(&["a", "b"]);
        let b = report(&["b", "c"]);
        let r = diff(&a, &gates(&[O, B]), &b, &gates(&[B, O]), &spec()).unwrap();
        assert_eq!(r.controls[0].pairing, "renamed");
        assert_eq!(r.controls[0].candidate.as_deref(), Some("c"));
        assert_eq!(r.controls[0].outcomes.counts["open_to_open"], 1);
        assert_eq!(r.controls[1].pairing, "exact");
    }
    #[test]
    fn ambiguous_pairs_do_not_get_guessed() {
        let r = diff(&report(&["a", "b"]), &gates(&[O, B]), &report(&["c", "d"]), &gates(&[O, B]), &spec()).unwrap();
        assert_eq!(r.status, "inconclusive");
        assert_eq!(r.controls.len(), 4);
        assert!(r.controls.iter().all(|c| c.outcomes.counts.is_empty()));
    }
    #[test]
    fn retargeted_id_does_not_pair() {
        let a = report(&["a"]);
        let mut b = a.clone();
        b.controls[0].operation = "reset".into();
        let r = diff(&a, &gates(&[O]), &b, &gates(&[O]), &spec()).unwrap();
        assert_eq!(r.controls[0].pairing, "retargeted");
        assert_eq!(r.status, "inconclusive");
    }
    #[test]
    fn missing_and_new_destination() {
        let a = report(&["a"]);
        let mut b = report(&["b"]);
        b.controls[0].destination = "other".into();
        let r = diff(&a, &gates(&[O]), &b, &gates(&[B]), &spec()).unwrap();
        assert_eq!(r.controls[0].pairing, "removed");
        assert_eq!(r.controls[1].pairing, "added");
    }
    #[test]
    fn all_nine_gate_transitions_are_distinct() {
        let a = report(&["a"]);
        let mut keys = Names::new();
        for x in [O, B, None] {
            for y in [O, B, None] {
                let r = diff(&a, &gates(&[x]), &a, &gates(&[y]), &spec()).unwrap();
                keys.extend(r.controls[0].outcomes.counts.keys().cloned());
                assert_eq!(r.controls[0].reopened_on_fault, usize::from(x == B && y == O));
                assert_eq!(r.controls[0].closures_on_fault, usize::from(x == O && y == B));
                if x == y && x.is_some() {
                    assert_eq!(r.status, "unchanged_on_trace");
                }
            }
        }
        assert_eq!(keys.len(), 9)
    }
    #[test]
    fn lockout_needs_evidence_including_new_controls() {
        let a = report(&["a"]);
        let mut s = spec();
        s.expect_locked = true;
        for (v, status) in [(O, "expectation_failed"), (B, "locked_observed"), (None, "inconclusive")] {
            let r = diff(&a, &gates(&[O]), &a, &gates(&[v]), &s).unwrap();
            assert_eq!(r.status, status)
        }
        let empty = report(&[]);
        assert_eq!(diff(&empty, &gates(&[]), &empty, &gates(&[]), &s).unwrap().status, "inconclusive");
        assert_eq!(diff(&empty, &gates(&[]), &a, &gates(&[O]), &s).unwrap().status, "expectation_failed");
    }
    #[test]
    fn availability_expectation_follows_rename() {
        let a = report(&["a"]);
        let b = report(&["new"]);
        let mut s = spec();
        s.expectations.push(GateExpectation { control: "a".into(), tick: 1, open: true });
        for (v, status) in [(O, "met"), (B, "failed"), (None, "unknown")] {
            let r = diff(&a, &gates(&[O]), &b, &gates(&[v]), &s).unwrap();
            assert_eq!(r.expectations[0].status, status)
        }
        s.expect_locked = true;
        assert!(diff(&a, &gates(&[O]), &b, &gates(&[B]), &s).is_err());
        s.expect_locked = false;
        s.expectations[0].tick = 2;
        assert!(diff(&a, &gates(&[O]), &b, &gates(&[B]), &s).is_err());
    }
    #[test]
    fn distinguish_signal_resolution_and_lost_values() {
        let mut a = report(&["a"]);
        a.cases[0].ticks[0].permit = None;
        a.cases[0].ticks[0].watched.insert("value".into(), Some(1));
        let mut b = a.clone();
        let t = &mut b.cases[0].ticks[0];
        t.permit = Some(true);
        t.restarted = false;
        t.watched.insert("value".into(), None);
        a.cases[0].ticks[0].restarted = false;
        let r = diff(&a, &gates(&[O]), &b, &gates(&[B]), &spec()).unwrap();
        assert_eq!(r.signals["@permit"].counts["resolved"], 1);
        assert_eq!(r.signals["value"].counts["lost"], 1);
        assert_eq!(r.controls[0].closures_outside_fault, 1)
    }
    #[test]
    fn refuse_incomplete_misaligned_or_duplicate_controls() {
        let a = report(&["a"]);
        let mut b = a.clone();
        b.cases[0].completed = false;
        assert!(diff(&a, &gates(&[B]), &b, &gates(&[O]), &spec()).is_err());
        b.cases[0].completed = true;
        b.cases[0].ticks[0].sample = None;
        assert!(diff(&a, &gates(&[B]), &b, &gates(&[O]), &spec()).is_err());
        assert!(diff(&a, &gates(&[B]), &report(&["a", "a"]), &gates(&[O, O]), &spec()).is_err());
    }
}
