//! Finite trace model checking. Replaying every prefix avoids merging states
//! that share observations but differ in hidden script variables.
use super::*;
use vijeo_core::{Exploration, ExploreCheck, ExploreSpec, SequenceFrame, SequenceSpec};

const FIELDS: &[&str] = &[
    "@advance",
    "@rollback",
    "@negative",
    "@wrap",
    "@quality",
    "@sample",
    "@previous",
    "@restart",
    "@first",
    "@recovery",
    "@repeats",
    "@stale",
    "@permit",
    "@open",
    "@blocked",
    "@unknown",
];

pub(super) fn matches(rule: &Values, ticks: &[SimTick], i: usize, limit: u32) -> Option<bool> {
    let t = ticks.get(i)?;
    let prev = i.checked_sub(1).and_then(|j| ticks.get(j)).filter(|_| !t.restarted);
    let mut known = true;
    for (key, expected) in rule {
        let value = match key.as_str() {
            "@advance" => Some(t.sample.zip(prev.and_then(|x| x.sample)).is_some_and(|(v, p)| v > p && p > 0) as i32),
            "@rollback" => Some(t.sample.zip(prev.and_then(|x| x.sample)).is_some_and(|(v, p)| v > 0 && v < p) as i32),
            "@wrap" => Some((t.sample == Some(1) && prev.and_then(|x| x.sample) == Some(32767)) as i32),
            "@negative" => Some(t.sample.is_some_and(|v| v < 0) as i32),
            "@quality" => Some(t.sample.is_some() as i32),
            "@sample" => t.sample,
            "@previous" => prev.and_then(|x| x.sample),
            "@restart" => Some((t.restarted && i > 0) as i32),
            "@first" => Some(t.restarted as i32),
            "@recovery" => Some((prev.is_some_and(|x| x.sample.is_none()) && t.sample.is_some()) as i32),
            "@repeats" => Some(t.repeats as i32),
            "@stale" => Some((t.sample.is_none() || t.repeats >= limit) as i32),
            "@permit" => t.permit.map(i32::from),
            "@open" => Some(t.open as i32),
            "@blocked" => Some(t.blocked as i32),
            "@unknown" => Some(t.unknown as i32),
            _ => t.watched.get(key).copied().flatten(),
        };
        match value {
            Some(v) if v != *expected => return Some(false),
            None => known = false,
            _ => (),
        }
    }
    known.then_some(true)
}

pub(super) fn search(model: &Model, req: &SimRequest, s: &ExploreSpec, inputs: &Bounds, limit: u32) -> VijeoResult<Exploration> {
    bounded(model, req, s, inputs, limit, false)
}
pub(super) fn bounded(
    model: &Model,
    req: &SimRequest,
    s: &ExploreSpec,
    inputs: &Bounds,
    limit: u32,
    inferred: bool,
) -> VijeoResult<Exploration> {
    let invalid = |msg| VijeoError::invalid(if inferred { "infer" } else { "explore" }, msg);
    let count_ok = if inferred { s.properties.len() <= 288 } else { (1..=16).contains(&s.properties.len()) };
    let n = s.alphabet.len();
    let budget = s.budget.unwrap_or(1024);
    if !(1..=12).contains(&s.depth) || !(1..=4096).contains(&budget) || !(1..=16).contains(&n) || !count_ok {
        return Err(invalid("Expected depth 1..12, budget 1..4096, 1..16 steps and 1..16 properties"));
    }
    let mut names = Names::new();
    for p in &s.properties {
        if p.name.trim().is_empty()
            || p.name.len() > 64
            || !names.insert(p.name.clone())
            || p.after >= s.depth
            || p.expect.is_empty()
            || p.expect.len() > 16
            || p.when.len() > 16
            || p.when.keys().chain(p.expect.keys()).any(|k| !FIELDS.contains(&k.as_str()) && !req.watch.contains(k))
        {
            return Err(invalid("Use unique property names, after < depth, and 1..16 expected equalities on built-ins or watch keys"));
        }
    }
    let mut q = req.clone();
    q.explore = None;
    q.infer = None;
    q.attempts.clear();
    q.samples = Some(s.alphabet.iter().map(|a| a.sample).collect());
    if s.alphabet.iter().filter_map(|a| a.sample).any(|x| !inputs.get(&model.heartbeat).is_some_and(|b| b.contains(&x))) {
        return Err(invalid("Sample outside heartbeat storage bounds"));
    }
    let frame = |i: usize, k: usize| {
        let a = &s.alphabet[k];
        SequenceFrame { tick: i as u32 + 1, restart: a.restart, inputs: a.inputs.clone() }
    };
    let mut spec = SequenceSpec { frames: (0..n).map(|k| frame(k, k)).collect(), ..Default::default() };
    sequence::validate(&spec, &q, model, inputs)?;
    let mut out = Exploration {
        total_prefixes: (1..=s.depth).map(|d| (n as u64).pow(d)).sum(),
        evaluated: 0,
        complete_depth: 0,
        truncated: false,
        incomplete_replays: 0,
        checks: s.properties.iter().map(|p| ExploreCheck { name: p.name.clone(), ..Default::default() }).collect(),
    };
    // Enumerate base-n words without materializing the frontier.
    'depth: for d in 1..=s.depth {
        for mut number in 0..(n as u64).pow(d) {
            if out.evaluated == budget {
                out.truncated = true;
                break 'depth;
            }
            let mut word = vec![0; d as usize];
            for k in word.iter_mut().rev() {
                *k = (number % n as u64) as usize;
                number /= n as u64;
            }
            spec.frames = word.iter().enumerate().map(|(i, &k)| frame(i, k)).collect();
            let mut runner = sequence::Runner::start(&spec);
            q.sequence = Some(spec);
            let case = model.evaluate(
                Scenario { name: "custom", samples: word.iter().map(|&k| s.alphabet[k].sample).collect(), restart: None },
                &q,
                limit,
                Some(&mut runner),
            );
            spec = q.sequence.take().unwrap();
            out.evaluated += 1;
            out.incomplete_replays += u32::from(!case.completed);
            for (p, c) in s.properties.iter().zip(&mut out.checks) {
                if d <= p.after {
                    continue;
                }
                let end = d as usize - 1;
                let guard = matches(&p.when, &case.ticks, end - p.after as usize, limit);
                match (guard, matches(&p.expect, &case.ticks, end, limit)) {
                    (Some(false), _) => c.inactive += 1,
                    (Some(true), Some(true)) => c.passed += 1,
                    (Some(true), Some(false)) => {
                        c.violated += 1;
                        c.counterexample.get_or_insert_with(|| word.clone());
                    }
                    _ => {
                        c.unknown += 1;
                        c.first_unknown.get_or_insert_with(|| word.clone());
                    }
                }
            }
        }
        out.complete_depth = d;
    }
    for c in &mut out.checks {
        c.status = if c.violated > 0 {
            "counterexample"
        } else if out.truncated {
            "truncated"
        } else if c.unknown > 0 || out.incomplete_replays > 0 {
            "inconclusive"
        } else if c.passed == 0 {
            "untriggered"
        } else {
            "verified_bounded"
        }
        .into();
    }
    Ok(out)
}
