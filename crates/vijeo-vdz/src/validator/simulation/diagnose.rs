//! Counterfactual comparisons over independent replay states. Commands have
//! no side effects in this model. A shadow restriction can only close a gate.
use super::*;
use vijeo_core::{ControlEvidence, Diagnosis, DiagnosisSpec, DiagnosticRun, Intervention};

struct Row {
    at: String,
    permit: Option<bool>,
    reasons: Vec<&'static str>,
    uncertain: bool,
    gates: Vec<Option<bool>>,
}
pub(super) struct Probe<'a> {
    policy: &'a DiagnosisSpec,
    change: Option<&'a Intervention>,
    shadow: bool,
    case: &'static str,
    rows: Vec<Row>,
}
impl Probe<'_> {
    pub(super) fn inject(&self, tags: &mut Values) {
        if let Some(x) = self.change {
            tags.insert(x.tag.to_ascii_lowercase(), x.value);
        }
    }
    pub(super) fn begin(&mut self, t: &SimTick, tags: &Values, limit: u32) -> bool {
        let mut reasons = vec![];
        let mut uncertain = false;
        if t.restarted {
            reasons.push("first_sample")
        }
        if t.sample.is_none() {
            reasons.push("bad_quality")
        }
        if t.repeats >= limit {
            reasons.push("frozen")
        }
        match t.permit {
            Some(false) => reasons.push("inhibited"),
            None if self.policy.require_permit => uncertain = true,
            _ => (),
        }
        if let Some(v) = self.policy.min_user_level {
            match tags.get("_userlevel") {
                None => uncertain = true,
                Some(n) if *n < v => reasons.push("level"),
                _ => (),
            }
        }
        if let Some(key) = &self.policy.authorization {
            match tags.get(&key.to_ascii_lowercase()) {
                None => uncertain = true,
                Some(1) => (),
                _ => reasons.push("authorization"),
            }
        }
        let allow = reasons.is_empty() && !uncertain;
        self.rows.push(Row { at: format!("{} / {}", self.case, t.tick), permit: t.permit, reasons, uncertain, gates: vec![] });
        allow
    }
    pub(super) fn observe(&mut self, gate: Option<bool>, allow: bool) -> Option<bool> {
        let result = if self.shadow && !allow { Some(false) } else { gate };
        self.rows.last_mut().unwrap().gates.push(result);
        result
    }
}

fn dependencies(expr: &Expr, out: &mut Names) {
    match expr {
        Expr::Name(n) | Expr::Tag(n) | Expr::Quality(n) => {
            out.insert(n.to_ascii_lowercase());
        }
        Expr::Unary(_, x) => dependencies(x, out),
        Expr::Binary(_, x, y) => {
            dependencies(x, out);
            dependencies(y, out)
        }
        Expr::Ip => {
            out.insert("@startup_ip".into());
        }
        _ => (),
    }
}

fn replay(
    model: &Model,
    q: &SimRequest,
    s: &DiagnosisSpec,
    limit: u32,
    change: Option<&Intervention>,
    shadow: bool,
) -> VijeoResult<Vec<Row>> {
    let mut probe = Probe { policy: s, change, shadow, case: "", rows: vec![] };
    for case in suite(q.samples.clone(), limit) {
        probe.case = case.name;
        let mut runner = q.sequence.as_ref().filter(|_| case.name == "custom").map(sequence::Runner::start);
        let result = model.instrument(case, q, limit, runner.as_mut(), Some(&mut probe), None);
        if !result.completed {
            return Err(VijeoError::invalid(
                "diagnose",
                format!("Incomplete replay in {}. Inspect inputs and script coverage.", result.name),
            ));
        }
    }
    Ok(probe.rows)
}

pub(super) fn trace(model: &Model, req: &SimRequest, limit: u32) -> VijeoResult<super::GateTrace> {
    Ok(replay(model, req, &DiagnosisSpec::default(), limit, None, false)?.into_iter().map(|r| r.gates).collect())
}

pub(super) fn run(model: &Model, q: &SimRequest, s: &DiagnosisSpec, inputs: &Bounds, limit: u32) -> VijeoResult<Diagnosis> {
    let invalid = |v| VijeoError::invalid("diagnose", v);
    let mut seen = BTreeSet::new();
    if model.sites.len() > 64
        || s.contrasts.len() > 8
        || s.min_user_level.is_some_and(|x| x < 0)
        || s.contrasts.iter().any(|x| {
            !sequence::input_valid(&x.tag, Some(x.value), &model.heartbeat, inputs) || !seen.insert((x.tag.to_ascii_lowercase(), x.value))
        })
    {
        return Err(invalid(
            "Use at most 64 controls, a nonnegative level and up to eight distinct valid external interventions excluding heartbeat",
        ));
    }
    let mut ids = Names::new();
    if model.sites.iter().any(|site| !ids.insert(site.info.id.clone())) {
        return Err(invalid("Ambiguous control IDs"));
    }
    let mut policy = vec!["not first sample".into(), "good heartbeat quality".into(), format!("repeats < {limit}")];
    policy.push(if s.require_permit { "permit == 1" } else { "permit not explicitly false" }.into());
    if let Some(n) = s.min_user_level {
        policy.push(format!("_UserLevel >= {n}"))
    }
    if let Some(name) = &s.authorization {
        if model.writable.get(&name.to_ascii_lowercase()) != Some(&(0..=1)) {
            return Err(invalid("Authorization must be an internal Boolean"));
        }
        policy.push(format!("{name} == 1"));
    }
    let guard = format!("existing AND known_true({})", policy.join(" AND "));
    let base = replay(model, q, s, limit, None, false)?;
    let writers = model.writers.iter().map(|(k, v)| (k.clone(), v.iter().cloned().collect())).collect();
    let mut result = Diagnosis { policy, writers, permit_conflicts: 0, first_permit_conflict: None, supervisor_review: None, runs: vec![] };
    for row in &base {
        if row.permit == Some(true) && row.reasons.iter().any(|r| matches!(*r, "first_sample" | "bad_quality" | "frozen")) {
            result.permit_conflicts += 1;
            result.first_permit_conflict.get_or_insert_with(|| row.at.clone());
            result.supervisor_review=Some(format!("Review writers of {} against startup, quality and the assumed limit of {limit} repeats. Shadow guards do not change the supervisor.",model.permit));
        }
    }
    for change in std::iter::once(None).chain(s.contrasts.iter().map(Some)) {
        let variant;
        let rows = if change.is_some() {
            variant = replay(model, q, s, limit, change, false)?;
            &variant
        } else {
            &base
        };
        let shadow = replay(model, q, s, limit, change, true)?;
        let mut run = DiagnosticRun {
            intervention: change.map(|x| format!("{}={}", x.tag, x.value)),
            ticks: rows.len() as u32,
            permit_flips: 0,
            controls: vec![],
        };
        for (i, site) in model.sites.iter().enumerate() {
            let mut deps = Names::new();
            if let Some(expr) = &site.condition {
                dependencies(expr, &mut deps)
            }
            let mut c = ControlEvidence { control: site.info.id.clone(), dependencies: deps.into_iter().collect(), ..Default::default() };
            for ((b, r), p) in base.iter().zip(rows).zip(&shadow) {
                let (before, now, after) = (b.gates[i], r.gates[i], p.gates[i]);
                match (before, now) {
                    (Some(false), Some(true)) => c.opened_by_change += 1,
                    (Some(true), Some(false)) => c.closed_by_change += 1,
                    (x, y) if x != y => c.knowledge_changes += 1,
                    _ => (),
                }
                if before.is_some() && now.is_some() && before != now {
                    c.first_flip.get_or_insert_with(|| r.at.clone());
                }
                c.unknown += u32::from(now.is_none());
                c.shadow_unknown += u32::from(after.is_none());
                c.shadow_open += u32::from(after == Some(true));
                c.newly_opened += u32::from(now != Some(true) && after == Some(true));
                c.residual_violations += u32::from(after == Some(true) && !r.reasons.is_empty());
                if now != Some(true) {
                    continue;
                }
                c.open += 1;
                if !r.reasons.is_empty() {
                    c.violations += 1;
                    c.first_violation.get_or_insert_with(|| r.at.clone());
                    for reason in &r.reasons {
                        *c.reasons.entry((*reason).into()).or_default() += 1;
                    }
                } else if r.uncertain {
                    c.uncertain_policy_open += 1
                } else if after != Some(true) {
                    c.allowed_openings_lost += 1
                }
            }
            let changed = c.violations + c.uncertain_policy_open > 0 || c.shadow_unknown < c.unknown;
            if changed && site.condition.is_some() {
                c.proposed_guard = Some(guard.clone());
            }
            c.verdict = if site.condition.is_none() {
                "unsupported_guard"
            } else if c.newly_opened + c.residual_violations + c.allowed_openings_lost > 0 {
                "regression"
            } else if c.unknown + c.uncertain_policy_open > 0 {
                "inconclusive"
            } else if c.shadow_open == 0 {
                "availability_unproven"
            } else if changed {
                "restricted_in_model"
            } else {
                "unchanged"
            }
            .into();
            run.controls.push(c)
        }
        run.permit_flips =
            base.iter().zip(rows).filter(|(b, r)| b.permit.is_some() && r.permit.is_some() && b.permit != r.permit).count() as u32;
        result.runs.push(run)
    }
    Ok(result)
}
