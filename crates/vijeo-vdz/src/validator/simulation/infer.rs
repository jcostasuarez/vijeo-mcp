//! Template mining on training traces, followed by independent bounded replay.
//! Guard templates fix the context only. Output values come from the model.
use super::*;
use vijeo_core::{ExploreProperty, ExploreSpec, ExploreStep, InferSpec, Inference, InferenceFamily, InferredProperty};

fn contexts() -> Vec<(String, Values, u32)> {
    let mut result = vec![("constant".into(), Values::new(), 0)];
    for (name, key, v, after) in [
        ("first", "@first", 1, 0),
        ("restart", "@restart", 1, 0),
        ("loss", "@quality", 0, 0),
        ("recovery", "@recovery", 1, 0),
        ("zero", "@sample", 0, 0),
        ("negative", "@negative", 1, 0),
        ("advance", "@advance", 1, 0),
        ("rollback", "@rollback", 1, 0),
        ("wrap", "@wrap", 1, 0),
        ("stale", "@stale", 1, 0),
        ("permit_on", "@permit", 1, 0),
        ("permit_off", "@permit", 0, 0),
        ("after_loss", "@quality", 0, 1),
    ] {
        let mut rule = Values::from([(key.into(), v)]);
        if name == "zero" {
            rule.insert("@quality".into(), 1);
        }
        result.push((name.into(), rule, after));
    }
    for n in 1..=8 {
        result.push(("repeats".into(), Values::from([("@repeats".into(), n)]), 0));
    }
    result
}

fn output(t: &SimTick, key: &str) -> Option<i32> {
    match key {
        "@permit" => t.permit.map(i32::from),
        "@open" => Some(t.open as i32),
        "@blocked" => Some(t.blocked as i32),
        "@unknown" => Some(t.unknown as i32),
        _ => t.watched.get(key).copied().flatten(),
    }
}

pub(super) fn run(
    model: &Model,
    req: &SimRequest,
    s: &InferSpec,
    inputs: &Bounds,
    limit: u32,
    cases: &[SimCase],
) -> VijeoResult<Inference> {
    let invalid = |msg| VijeoError::invalid("infer", msg);
    if cases.is_empty() || cases.iter().any(|c| !c.completed) {
        return Err(invalid("Training requires completed replays. Inspect cases without infer."));
    }
    let min = s.min_support.unwrap_or(2) as usize;
    let distinct = s.min_cases.unwrap_or(1) as usize;
    let depth = s.depth.unwrap_or(5);
    let contexts = contexts();
    let requested: Names = s.families.iter().cloned().collect();
    if !(1..=4096).contains(&min)
        || !(1..=16).contains(&distinct)
        || requested.len() != s.families.len()
        || requested.iter().any(|n| !contexts.iter().any(|(name, _, _)| n == name))
    {
        return Err(invalid("Use unique known families, min_support 1..4096 and min_cases 1..16"));
    }
    if depth < 2 && (requested.is_empty() || requested.contains("after_loss")) {
        return Err(invalid("after_loss requires depth >= 2"));
    }
    let mut keys = vec!["@permit", "@open", "@blocked", "@unknown"];
    keys.extend(req.watch.iter().map(String::as_str));
    let unique: Names = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
    if unique.len() != keys.len() || req.watch.iter().any(|k| k.starts_with('@')) {
        return Err(invalid("Use distinct watch keys outside the reserved @ namespace"));
    }
    let mut families = vec![];
    let mut candidates = vec![];
    for (name, when, after) in contexts {
        if !requested.is_empty() && !requested.contains(&name) {
            continue;
        }
        let mut rows = vec![];
        let mut sources = vec![];
        let mut uncertain = 0;
        for case in cases {
            let start = rows.len();
            for i in after as usize..case.ticks.len() {
                match explore::matches(&when, &case.ticks, i - after as usize, limit) {
                    Some(true) => rows.push(&case.ticks[i]),
                    Some(false) => (),
                    None => uncertain += 1,
                }
            }
            if rows.len() > start {
                sources.push(case.name.clone())
            }
        }
        let mut stats = InferenceFamily {
            name: if name == "repeats" { format!("repeats_{}", when["@repeats"]) } else { name.clone() },
            support: rows.len(),
            distinct_cases: sources.len(),
            uncertain_guards: uncertain,
            unknown_outputs: vec![],
            varying_outputs: vec![],
            emitted: 0,
        };
        for &key in &keys {
            if rows.is_empty() || when.contains_key(key) || (when.contains_key("@permit") && key.eq_ignore_ascii_case(&model.permit)) {
                continue;
            }
            if rows.iter().any(|t| output(t, key).is_none()) {
                stats.unknown_outputs.push(key.into());
                continue;
            }
            let v = output(rows[0], key).unwrap();
            if rows.iter().any(|t| output(t, key) != Some(v)) {
                stats.varying_outputs.push(key.into());
                continue;
            }
            if rows.len() < min || sources.len() < distinct || uncertain != 0 {
                continue;
            }
            let also_constant = name != "constant" && cases.iter().flat_map(|c| &c.ticks).all(|t| output(t, key) == Some(v));
            let property = ExploreProperty {
                name: format!("{}_{}", stats.name, stats.emitted + 1),
                when: when.clone(),
                expect: Values::from([(key.into(), v)]),
                after,
            };
            candidates.push(InferredProperty {
                family: stats.name.clone(),
                property,
                support: rows.len(),
                cases: sources.clone(),
                also_constant,
            });
            stats.emitted += 1;
        }
        families.push(stats);
    }
    let search = ExploreSpec {
        depth,
        budget: Some(s.budget.unwrap_or(4096)),
        alphabet: s.alphabet.clone().unwrap_or_else(|| {
            [(Some(1), false), (Some(2), false), (None, false), (Some(1), true)]
                .into_iter()
                .map(|(sample, restart)| ExploreStep { sample, restart, inputs: Default::default() })
                .collect()
        }),
        properties: candidates.iter().map(|p| p.property.clone()).collect(),
    };
    let validation = explore::bounded(model, req, &search, inputs, limit, true)?;
    Ok(Inference {
        training_cases: cases.len(),
        training_ticks: cases.iter().map(|c| c.ticks.len()).sum(),
        families,
        candidates,
        validation,
    })
}
