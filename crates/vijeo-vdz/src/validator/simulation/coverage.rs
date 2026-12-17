//! Runtime decision coverage. AST addresses are transient lookup keys only.
//! Stable report identifiers use script order and structural operand paths.
use super::*;
use std::cell::RefCell;
use vijeo_core::{CoverageCase, CoveragePoint, CoverageReport, CoverageSpec, SequenceFrame, SequenceSpec};

const FAMILIES: [&str; 15] = [
    "cold",
    "quality",
    "freeze",
    "restart",
    "zero",
    "negative",
    "bounds",
    "wrap",
    "rollback",
    "jump",
    "jitter",
    "recovery",
    "levels",
    "predicates",
    "combinations",
];

#[derive(Default)]
pub(super) struct Monitor {
    index: BTreeMap<usize, usize>,
    points: Vec<CoveragePoint>,
    bits: Vec<u8>,
}
impl Monitor {
    fn register(&mut self, e: &Expr, id: String, kind: &str) {
        self.index.insert(e as *const Expr as usize, self.points.len());
        self.points.push(CoveragePoint {
            id: id.clone(),
            kind: kind.into(),
            baseline: vec![],
            covered: vec![],
            unknown_seen: false,
            first_false: None,
            first_true: None,
        });
        self.bits.push(0);
        if let Expr::Binary(op, x, y) = e {
            if op == "&&" || op == "||" {
                self.register(x, format!("{id}/L"), "operand");
                self.register(y, format!("{id}/R"), "operand");
            }
        }
    }
    pub(super) fn hit(&mut self, e: &Expr, v: Option<bool>) {
        if let Some(&n) = self.index.get(&(e as *const Expr as usize)) {
            self.bits[n] |= match v {
                Some(false) => 1,
                Some(true) => 2,
                None => 4,
            };
        }
    }
    fn merge(&mut self, name: &str) -> Vec<String> {
        let mut gains = vec![];
        for (p, &bits) in self.points.iter_mut().zip(&self.bits) {
            p.unknown_seen |= bits & 4 != 0;
            for v in [false, true] {
                if bits & (1 << u8::from(v)) != 0 && !p.covered.contains(&v) {
                    p.covered.push(v);
                    if v {
                        p.first_true = Some(name.into())
                    } else {
                        p.first_false = Some(name.into())
                    }
                    gains.push(format!("{}={v}", p.id));
                }
            }
        }
        gains
    }
}

fn literals(e: &Expr, out: &mut BTreeMap<String, BTreeSet<i32>>) {
    match e {
        Expr::Binary(op, a, b) => {
            if matches!(op.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=") {
                for (x, y) in [(a.as_ref(), b.as_ref()), (b.as_ref(), a.as_ref())] {
                    if let (Expr::Name(key) | Expr::Tag(key), Expr::Num(v)) = (x, y) {
                        out.entry(key.to_ascii_lowercase()).or_default().insert(*v);
                    }
                }
            }
            literals(a, out);
            literals(b, out)
        }
        Expr::Unary(_, x) => literals(x, out),
        Expr::Name(k) | Expr::Tag(k) => {
            out.entry(k.to_ascii_lowercase()).or_default();
        }
        _ => (),
    }
}

fn cases(model: &Model, inputs: &Bounds, limit: u32, chosen: &Names, budget: usize) -> Vec<CoverageCase> {
    let mut pool = vec![];
    let mut seen = BTreeSet::new();
    let mut add = |family: &str, samples: Series, update: Values, restart: Option<u32>| {
        if pool.len() > budget || !chosen.contains(family) || !seen.insert((samples.clone(), update.clone(), restart)) {
            return;
        }
        pool.push(CoverageCase {
            name: format!("generated_{}", pool.len() + 1),
            generator: family.into(),
            samples,
            inputs: update,
            restart_tick: restart,
            gains: vec![],
        });
    };
    let hb = &inputs[&model.heartbeat];
    let (lo, hi) = (*hb.start(), *hb.end());
    for (family, seq) in [
        ("cold", vec![0]),
        ("cold", vec![hi]),
        ("zero", vec![0, 0, 1, 0, 2]),
        ("negative", vec![lo, -1, 0, 1, 2]),
        ("bounds", vec![lo, lo + 1, hi - 1, hi]),
        ("bounds", vec![hi, lo, 1]),
        ("wrap", vec![32765, 32766, 32767, 1, 2]),
        ("rollback", vec![3, 2, 1, 2]),
        ("jump", vec![1, hi, 2, hi - 1]),
        ("jitter", vec![1, 1, 2, 2, 3, 3, 3, 4]),
    ] {
        add(family, seq.into_iter().map(Some).collect(), Values::new(), None)
    }
    for i in 0..=6 {
        add("wrap", vec![Some(32767 - i), Some(1), Some(2)], Values::new(), None)
    }
    for i in 0..3 {
        let mut q = vec![Some(1), Some(2), Some(3)];
        q[i] = None;
        add("quality", q, Values::new(), None);
        let mut r = vec![None; i + 1];
        r.extend([Some(0), Some(1), Some(2)]);
        add("recovery", r, Values::new(), None);
        add("restart", vec![Some(1), Some(2), None, Some(3), Some(4)], Values::new(), Some(i as u32 + 2));
    }
    for count in [limit - 1, limit, limit + 1] {
        let mut q = vec![Some(1), Some(2)];
        q.extend(vec![Some(2); count as usize]);
        q.push(Some(3));
        add("freeze", q, Values::new(), None)
    }
    for level in [0, 1, 2] {
        add("levels", vec![Some(1), Some(2)], Values::from([("_userlevel".into(), level)]), None)
    }
    let valid = |k: &str, v| sequence::input_valid(k, Some(v), &model.heartbeat, inputs);
    let mut sets = BTreeSet::new();
    for site in &model.sites {
        let Some(expr) = &site.condition else { continue };
        let mut terms = BTreeMap::new();
        literals(expr, &mut terms);
        terms.retain(|k, _| valid(k, 0));
        if terms.is_empty() || terms.len() > 64 {
            continue;
        }
        let seed: Values = terms.iter().map(|(k, vs)| (k.clone(), vs.iter().copied().find(|v| valid(k, *v)).unwrap_or(1))).collect();
        sets.insert((seed, terms));
    }
    for (seed, _) in &sets {
        add("combinations", vec![Some(1), Some(2), None], seed.clone(), None)
    }
    for (seed, terms) in sets {
        for (key, mut vs) in terms {
            for n in vs.clone() {
                vs.extend([n.saturating_sub(1), n.saturating_add(1)])
            }
            vs.extend([0, 1]);
            for v in vs.into_iter().filter(|v| valid(&key, *v)) {
                let mut changed = seed.clone();
                changed.insert(key.clone(), v);
                add("predicates", vec![Some(1), Some(2)], Values::from([(key.clone(), v)]), None);
                add("combinations", vec![Some(1), Some(2), None], changed, None)
            }
        }
    }
    pool
}

fn states(case: &SimCase, limit: u32, set: &mut Names, gains: &mut Vec<String>) {
    let mut prior = None;
    for t in &case.ticks {
        let quality = if t.sample.is_none() {
            "bad"
        } else if t.repeats >= limit {
            "stale"
        } else {
            "fresh"
        };
        let permit = match t.permit {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        let id = format!("{quality}/{permit}");
        if t.restarted {
            prior = None;
        }
        if set.insert(id.clone()) {
            gains.push(format!("state {id}"))
        }
        if let Some(p) = prior {
            let edge = format!("{p} -> {id}");
            if set.insert(edge.clone()) {
                gains.push(format!("transition {edge}"))
            }
        }
        prior = Some(id)
    }
}

pub(super) fn run(model: &Model, req: &SimRequest, s: &CoverageSpec, inputs: &Bounds, limit: u32) -> VijeoResult<CoverageReport> {
    let err = |msg| VijeoError::invalid("coverage", msg);
    let budget = s.budget.unwrap_or(256);
    let chosen: Names =
        if s.generators.is_empty() { FAMILIES.iter().map(|k| k.to_string()).collect() } else { s.generators.iter().cloned().collect() };
    if !(1..=512).contains(&budget)
        || chosen.len() < s.generators.len()
        || chosen.iter().any(|k| !FAMILIES.contains(&k.as_str()))
        || model.sites.len() > 128
    {
        return Err(err("Use unique known generators, budget 1..512 and at most 128 controls"));
    }
    let mut report = CoverageReport::default();
    let mut monitor = Monitor::default();
    for (phase, programs) in [("startup", &model.startup), ("periodic", &model.periodic)] {
        for (i, p) in programs.iter().enumerate() {
            let mut branches = vec![];
            p.branches(&mut branches);
            for (j, e) in branches.into_iter().enumerate() {
                monitor.register(e, format!("{phase}/{}/if/{}", i + 1, j + 1), "branch")
            }
        }
    }
    for (i, site) in model.sites.iter().enumerate() {
        match (&site.info.interlock, &site.condition) {
            (None, _) => report.unconditional.push(site.info.id.clone()),
            (_, None) => report.unsupported.push(site.info.id.clone()),
            (_, Some(e)) => monitor.register(e, format!("control/{}/{}", i + 1, site.info.id), "gate"),
        }
    }
    if monitor.points.len() > 1024 {
        return Err(err("Too many decisions and operands"));
    }
    let log = RefCell::new(monitor);
    let mut reached = Names::new();
    for case in suite(req.samples.clone(), limit) {
        let mut runner = req.sequence.as_ref().filter(|_| case.name == "custom").map(sequence::Runner::start);
        log.borrow_mut().bits.fill(0);
        let result = model.instrument(case, req, limit, runner.as_mut(), None, Some(&log));
        if !result.completed {
            return Err(err("Incomplete baseline replay"));
        }
        log.borrow_mut().merge(&result.name);
        states(&result, limit, &mut reached, &mut vec![]);
        report.baseline_cases += 1;
    }
    report.baseline_states = reached.iter().cloned().collect();
    for p in &mut log.borrow_mut().points {
        p.baseline = p.covered.clone()
    }
    let pool = cases(model, inputs, limit, &chosen, budget);
    report.truncated = pool.len() > budget;
    let mut q = req.clone();
    q.attempts.clear();
    for mut c in pool.into_iter().take(budget) {
        *report.tried.entry(c.generator.clone()).or_default() += 1;
        report.evaluated += 1;
        let frame = SequenceFrame { tick: 1, restart: false, inputs: c.inputs.iter().map(|(k, v)| (k.clone(), Some(*v))).collect() };
        let spec = SequenceSpec { frames: vec![frame], ..Default::default() };
        let mut runner = sequence::Runner::start(&spec);
        q.sequence = Some(spec);
        log.borrow_mut().bits.fill(0);
        let result = model.instrument(
            Scenario { name: "generated", samples: c.samples.clone(), restart: c.restart_tick.map(|i| i as usize - 1) },
            &q,
            limit,
            Some(&mut runner),
            None,
            Some(&log),
        );
        if !result.completed {
            report.incomplete += 1;
            continue;
        }
        c.gains = log.borrow_mut().merge(&c.name);
        states(&result, limit, &mut reached, &mut c.gains);
        if !c.gains.is_empty() {
            report.selected.push(c)
        }
    }
    report.states = reached.into_iter().collect();
    report.points = log.into_inner().points;
    Ok(report)
}
