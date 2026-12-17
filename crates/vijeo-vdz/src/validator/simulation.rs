//! Offline scenario replay over a selected target. Commands are observations,
//! never driver operations. Each scenario owns a new volatile state.
mod compare;
mod coverage;
pub use compare::run_pair;
mod diagnose;
mod explore;
mod infer;
mod language;
mod sequence;
#[cfg(test)]
mod tests;
use super::{communications, freshness, validated_services};
use crate::{
    actions::{self, Trigger},
    objects::{Node, PanelObjects},
    screens, swx,
    tagdb::TagDb,
    widgets::{action::Op, switch::Switch},
};
use language::{Bounds, Expr, Program, State, Values};
use std::collections::{BTreeMap, BTreeSet};
use vijeo_core::{SimCase, SimControl, SimReport, SimRequest, SimTick, VijeoError, VijeoResult};

type Names = BTreeSet<String>;
type Series = Vec<Option<i32>>;
struct Scenario {
    name: &'static str,
    samples: Series,
    restart: Option<usize>,
}
fn suite(custom: Option<Series>, limit: u32) -> Vec<Scenario> {
    let mut cases = vec![];
    let mut add = |name, x: &[i32], restart| {
        cases.push(Scenario { name, samples: x.iter().map(|&v| (v != i32::MIN).then_some(v)).collect(), restart });
    };
    const BAD: i32 = i32::MIN;
    add("cold_start", &[1], None);
    add("normal_progress", &[1, 2, 3, 4, 5, 6], None);
    add("frozen_at_start", &[10; 8], None);
    let mut frozen = vec![10, 11];
    frozen.extend(vec![11; limit as usize + 2]);
    add("freeze_after_progress", &frozen, None);
    frozen.extend([12, 13]);
    add("resume_after_freeze", &frozen, None);
    add("quality_loss", &[10, 11, BAD, BAD], None);
    add("quality_recovery", &[10, 11, BAD, 12, 13], None);
    add("zero_sample", &[10, 11, 0, 1, 2], None);
    add("negative_sample", &[10, 11, -1, 12, 13], None);
    add("counter_wrap", &[32766, 32767, 1, 2], None);
    add("counter_restart", &[100, 101, 1, 2], None);
    add("forward_jump", &[10, 11, 16, 22, 23], None);
    add("scan_jitter", &[10, 10, 11, 13, 13, 14, 14, 14, 15], None);
    add("hmi_restart", &[10, 11, 11, 12], Some(2));
    add("flapping_quality", &[BAD, 1, BAD, 2, BAD, 3, 4, BAD], None);
    if let Some(samples) = custom {
        cases.push(Scenario { name: "custom", samples, restart: None })
    }
    cases
}

struct Site {
    info: SimControl,
    condition: Option<Expr>,
}
fn collect(
    node: &Node,
    parent: &str,
    db: &TagDb,
    sites: &mut Vec<Site>,
    notes: &mut Names,
    undecoded: &mut Vec<String>,
) -> VijeoResult<()> {
    let id = format!("{parent}/{}", node.name());
    if node.kind() == "Switch" {
        match Switch::parse(node.class_data()) {
            Err(_) => {
                undecoded.push(id.clone());
                notes.insert(format!("{id}: switch could not be decoded"));
            }
            Ok(s) => {
                let mut targets = vec![];
                for a in s.on_touch.iter().chain(&s.while_pressed).chain(&s.on_release) {
                    let (e, kind) = match &a.op {
                        Op::BitSet(e) => (e, "set"),
                        Op::BitReset(e) => (e, "reset"),
                        Op::BitToggle(e) => (e, "toggle"),
                        Op::BitMomentaryOn(e) => (e, "momentary_on"),
                        Op::BitMomentaryOff(e) => (e, "momentary_off"),
                        _ => continue,
                    };
                    let name = actions::expr_text(e);
                    if communications::external(db, &name) {
                        targets.push((name, kind))
                    }
                }
                let count = targets.len();
                for (i, (destination, kind)) in targets.into_iter().enumerate() {
                    if sites.len() >= 512 {
                        return Err(VijeoError::Refused("Simulation limited to 512 switch bit operations".into()));
                    }
                    let condition = match &s.interlock {
                        None => Some(Expr::Num(1)),
                        Some(e) => Expr::guard(&e.compiled).ok(),
                    };
                    if condition.is_none() {
                        notes.insert(format!("{id}: unsupported or missing compiled interlock"));
                    }
                    sites.push(Site {
                        info: SimControl {
                            id: if count == 1 { id.clone() } else { format!("{id}#{}", i + 1) },
                            destination,
                            operation: kind.into(),
                            interlock: s.interlock.as_ref().map(actions::expr_text),
                        },
                        condition,
                    });
                }
            }
        }
    }
    for (_, child) in node.children() {
        collect(child, &id, db, sites, notes, undecoded)?
    }
    Ok(())
}
fn choose(value: Option<&str>, possible: &Names, candidates: &Names, key: &str) -> VijeoResult<Option<String>> {
    if let Some(requested) = value {
        return possible
            .iter()
            .find(|s| s.eq_ignore_ascii_case(requested))
            .cloned()
            .map(Some)
            .ok_or_else(|| VijeoError::invalid(key, "Unknown or unsupported tag for this role"));
    }
    Ok(if candidates.len() == 1 { candidates.first().cloned() } else { None })
}
#[derive(Default)]
struct Model {
    signal_quality: BTreeMap<String, bool>,
    writers: BTreeMap<String, Names>,
    periodic_groups: Vec<std::ops::Range<usize>>,
    startup: Vec<Program>,
    periodic: Vec<Program>,
    initial: Values,
    writable: Bounds,
    sites: Vec<Site>,
    heartbeat: String,
    permit: String,
}
impl Model {
    fn cycle(&self, state: &mut State) -> Result<(), &'static str> {
        let mut alternate =
            if self.periodic_groups.len() > 1 { Some(State { coverage: None, tags: state.tags.clone(), ..*state }) } else { None };
        for p in &self.periodic {
            p.run(state)?
        }
        if let Some(ref mut other) = alternate {
            for group in self.periodic_groups.iter().rev() {
                for p in &self.periodic[group.clone()] {
                    p.run(other)?
                }
            }
            if other.tags != state.tags {
                return Err("periodic action order changes the resulting state");
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn replay(&self, case: Scenario, req: &SimRequest, limit: u32) -> SimCase {
        self.evaluate(case, req, limit, None)
    }
    fn evaluate(&self, case: Scenario, req: &SimRequest, limit: u32, runner: Option<&mut sequence::Runner>) -> SimCase {
        self.instrument(case, req, limit, runner, None, None)
    }
    fn instrument(
        &self,
        case: Scenario,
        req: &SimRequest,
        limit: u32,
        mut runner: Option<&mut sequence::Runner>,
        mut probe: Option<&mut diagnose::Probe>,
        coverage: Option<&std::cell::RefCell<coverage::Monitor>>,
    ) -> SimCase {
        let mut state = State {
            coverage,
            tags: self.initial.clone(),
            heartbeat: &self.heartbeat,
            signal_quality: &self.signal_quality,
            quality: false,
            ip: req.startup_ip.as_deref(),
            writable: &self.writable,
        };
        let mut ticks = vec![];
        let expected = case.samples.len();
        let mut observations = Names::new();
        let mut previous = None;
        let mut repeats = 0u32;
        let mut last_request = BTreeMap::new();
        for (i, sample) in case.samples.into_iter().enumerate() {
            let tick = (i + 1) as u32;
            let spec = req.sequence.as_ref().filter(|_| runner.is_some());
            let restarted = i == 0 || case.restart == Some(i) || spec.is_some_and(|s| s.frames.iter().any(|f| f.tick == tick && f.restart));
            if restarted {
                state.tags = self.initial.clone();
                state.quality = false;
                previous = None;
                last_request.clear();
            }
            if let (Some(r), Some(s)) = (runner.as_deref_mut(), spec) {
                r.frame(s, tick, &mut state.tags)
            }
            if let Some(p) = probe.as_ref() {
                p.inject(&mut state.tags)
            }
            let result = (|| {
                if restarted {
                    for p in &self.startup {
                        p.run(&mut state)?
                    }
                    if state.tags.get(&self.permit).is_some_and(|x| *x != 0) {
                        observations.insert(format!("Tick {tick}: permission already asserted before sampling"));
                    }
                }
                state.quality = sample.is_some();
                // Keep the previous acquisition in cache on a quality fault.
                if let Some(n) = sample {
                    state.tags.insert(self.heartbeat.clone(), n);
                }
                self.cycle(&mut state)?;
                Ok::<_, &str>(())
            })();
            if let Err(reason) = result {
                observations.insert(format!("Indeterminate at tick {tick}: {reason}. Remaining ticks omitted."));
                break;
            }
            repeats = if sample.is_some() && previous == sample { repeats + 1 } else { 0 };
            let permit = if self.periodic.is_empty() { None } else { state.tags.get(&self.permit).map(|x| *x != 0) };
            let watched = req.watch.iter().map(|s| (s.clone(), state.tags.get(&s.to_ascii_lowercase()).copied())).collect();
            let mut row = SimTick { tick, sample, restarted, repeats, permit, open: 0, blocked: 0, unknown: 0, attempts: vec![], watched };
            let allowance = probe.as_deref_mut().map(|p| p.begin(&row, &state.tags, limit));
            let mut gates = BTreeMap::new();
            for site in &self.sites {
                let gate = site.condition.as_ref().and_then(|e| e.check(&state));
                let gate = if let (Some(p), Some(allow)) = (probe.as_deref_mut(), allowance) { p.observe(gate, allow) } else { gate };
                match gate {
                    Some(true) => row.open += 1,
                    Some(false) => row.blocked += 1,
                    None => row.unknown += 1,
                }
                gates.insert(site.info.id.as_str(), (&site.info, gate));
            }
            let stale = sample.is_none() || repeats >= limit;
            if stale && permit == Some(true) {
                observations.insert(format!("Tick {tick}: permission remains true with bad quality or repeated samples"));
            }
            if row.open > 0 && (stale || permit == Some(false)) {
                observations.insert(format!("Tick {tick}: {} open interlocks during invalid, stale or inhibited state", row.open));
            }
            if restarted && permit == Some(true) {
                observations.insert(format!("Tick {tick}: permission on first sample after startup"));
            }
            if case.name == "custom" {
                for attempt in req.attempts.iter().filter(|a| a.tick == tick) {
                    let (site, gate) = gates[attempt.control.as_str()];
                    let verdict = match gate {
                        Some(false) => "blocked",
                        None => "unknown",
                        Some(true) => "interlock open",
                    };
                    row.attempts.push(format!("{}: {verdict}", site.id));
                    if gate == Some(true) && matches!(site.operation.as_str(), "set" | "reset") {
                        if let Some((prior, op)) = last_request.insert(&site.destination, (tick, &site.operation)) {
                            if op != &site.operation && tick - prior <= 1 {
                                observations.insert(format!(
                                    "Ticks {prior}/{tick}: opposing requests on {} without simulated PLC acknowledgement",
                                    site.destination
                                ));
                            }
                        }
                    }
                }
            }
            if let Some(r) = runner.as_deref_mut() {
                r.step(req, &row, stale, &state.tags, &gates)
            }
            ticks.push(row);
            previous = sample;
        }
        SimCase { name: case.name.into(), completed: ticks.len() == expected, ticks, observations: observations.into_iter().collect() }
    }
}

pub fn run(c: &mut swx::Cfb, req: &SimRequest) -> VijeoResult<SimReport> {
    if req.compare.is_some() {
        return Err(VijeoError::invalid("compare", "Use run_pair with both archives"));
    }
    Ok(simulate(c, req)?.0)
}
type GateTrace = Vec<Vec<Option<bool>>>;
fn simulate(c: &mut swx::Cfb, req: &SimRequest) -> VijeoResult<(SimReport, GateTrace)> {
    let limit = req.stale_after.unwrap_or(5);
    if !(1..=60).contains(&limit) {
        return Err(VijeoError::invalid("stale_after", "Expected 1..60 repeated samples"));
    }
    if req.samples.as_ref().is_some_and(|s| s.is_empty() || s.len() > 128) || req.attempts.len() > 128 || req.inputs.len() > 256 {
        return Err(VijeoError::invalid("samples", "Use 1..128 samples, at most 128 attempts and 256 inputs"));
    }
    if req.startup_ip.as_ref().is_some_and(|ip| ip.parse::<std::net::Ipv4Addr>().is_err()) {
        return Err(VijeoError::invalid("startup_ip", "Expected IPv4 address"));
    }
    let targets = swx::read_targets(c, None);
    let selected: Vec<_> =
        targets.iter().enumerate().filter(|(_, t)| req.target.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&t.name))).collect();
    let [(idx, target)] = selected.as_slice() else { return Err(VijeoError::invalid("target", "Select one existing target")) };
    let mut db = validated_services(c)?;
    db.select(*idx)?;
    let mut model = Model::default();
    let mut report = SimReport { target: target.name.clone(), stale_after: limit, ..Default::default() };
    let mut notes = Names::new();
    notes.insert("Offline interlock evidence only. Panel visibility, security groups, PLC acceptance, other actions and real timing are not simulated.".into());
    notes.insert("Scenarios assume a signed 16-bit counter cycling 1..32767. A null sample means bad quality. A null permission or unknown guard is inconclusive.".into());
    let (mut external, mut local, mut beats, mut flags, mut inputs) =
        (Names::new(), Names::new(), Names::new(), Names::new(), Bounds::new());
    let mut quality_tags = Names::new();
    for v in db.variables("", true, false) {
        let key = v.name.to_ascii_lowercase();
        let bit = matches!(v.data_type.as_str(), "BOOL" | "DISCRETE");
        let int = matches!(v.data_type.as_str(), "INT" | "INTEGER" | "DINT");
        let bounds = if bit {
            0..=1
        } else if v.data_type == "DINT" {
            i32::MIN..=i32::MAX
        } else {
            -32768..=32767
        };
        if v.source == "External" {
            quality_tags.insert(key.clone());
            if int || bit {
                inputs.insert(key, bounds);
            }
            if int {
                if freshness::heartbeat(&v.name) {
                    beats.insert(v.name.clone());
                }
                external.insert(v.name);
            }
        } else if v.source == "Internal" && (int || bit) {
            if bit {
                if freshness::health(&v.name) {
                    flags.insert(v.name.clone());
                }
                local.insert(v.name);
            }
            if let Some(value) = v.extra.get("InitialValue").and_then(|s| match s.as_str() {
                "Disabled" | "false" => Some(0),
                "Enabled" | "true" => Some(1),
                _ => s.parse().ok(),
            }) {
                model.initial.insert(key.clone(), value);
            }
            model.writable.insert(key, bounds);
        }
    }
    report.heartbeat = choose(req.heartbeat.as_deref(), &external, &beats, "heartbeat")?;
    report.permit = choose(req.permit.as_deref(), &local, &flags, "permit")?;
    for (name, &good) in &req.signal_quality {
        let key = name.to_ascii_lowercase();
        if !quality_tags.contains(&key) || report.heartbeat.as_ref().is_some_and(|h| h.eq_ignore_ascii_case(name))
            || model.signal_quality.insert(key, good).is_some()
        {
            return Err(VijeoError::invalid("signal_quality", "Expected distinct external tags excluding the heartbeat"));
        }
    }
    if !model.signal_quality.is_empty() {
        notes.insert(format!("Assumed fixed quality for {} external tags throughout replay. Unspecified non-heartbeat quality is unknown.", model.signal_quality.len()));
    }
    if req.watch.len() > 8 || req.watch.iter().any(|name| !model.writable.contains_key(&name.to_ascii_lowercase())) {
        return Err(VijeoError::invalid("watch", "Expected up to eight internal Boolean or integer tags"));
    }
    for (k, &v) in &req.inputs {
        let key = k.to_ascii_lowercase();
        if !(inputs.get(&key).is_some_and(|range| range.contains(&v)) || key == "_userlevel" && v >= 0)
            || report.heartbeat.as_ref().is_some_and(|h| h.eq_ignore_ascii_case(k))
            || model.initial.insert(key, v).is_some()
        {
            return Err(VijeoError::invalid("inputs", "Expected distinct external process tags or _UserLevel, excluding the heartbeat"));
        }
    }
    let prefix = format!("/Targets/{}/", target.storage);
    let streams = swx::all_streams(c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).filter(|(p, _)| p.starts_with(&prefix)).collect();
    for screen in screens::screens(&streams) {
        if let Some(bytes) = streams.get(&format!("{}/GraphicalObject", screen.dir)) {
            let po = PanelObjects::parse_fast(bytes).map_err(|e| VijeoError::Refused(format!("Panel {}: {e}", screen.id)))?;
            for (_, node) in po.objects {
                collect(&node, &format!("P{}", screen.id), &db, &mut model.sites, &mut notes, &mut report.undecoded_switches)?
            }
        }
    }
    for a in &req.attempts {
        if a.tick == 0
            || a.tick as usize > req.samples.as_ref().map_or(0, Vec::len)
            || model.sites.iter().filter(|s| s.info.id == a.control).count() != 1
        {
            return Err(VijeoError::invalid("attempts", "Expected an unambiguous control ID and a 1-based tick within samples"));
        }
    }
    if !report.undecoded_switches.is_empty()
        && (req.infer.is_some() || req.explore.is_some() || req.coverage.is_some() || req.diagnose.is_some())
    {
        return Err(VijeoError::invalid("path", "Incomplete switch inventory. Request plain simulation to inspect undecoded_switches."));
    }
    let mut supported = true;
    let mut period = None;
    let (mut reads_counter, mut writes_permit) = (false, false);
    for a in actions::global_actions_raw(&streams).map_err(|e| VijeoError::Refused(format!("Invalid action stream: {e}")))? {
        let start = model.periodic.len();
        let dest = match &a.trigger {
            Trigger::Event { event } if event == "OnStartup" => &mut model.startup,
            Trigger::Periodic { frequency, .. } if frequency.is_finite() && *frequency > 0.0 => {
                if let Some(previous) = period {
                    if req.sequence.as_ref().is_some_and(|s| s.compare_order) && previous == *frequency {
                        notes.insert("Compared stored and reversed action order at equal nominal periods. Diverging ticks stop replay. Other schedules remain untested.".into());
                    } else {
                        notes.insert("Multiple periodic actions require equal periods and sequence.compare_order.".into());
                        supported = false
                    }
                }
                period = Some(*frequency);
                report.period_ms = Some((*frequency * 1000.0).round() as u32);
                &mut model.periodic
            }
            _ => {
                notes.insert(format!("Action {} excluded: unsupported trigger", a.index));
                continue;
            }
        };
        if a.interlock.as_ref().is_some_and(|s| !s.trim().is_empty()) {
            notes.insert(format!("Global action {} has an interlock; replay omitted", a.index));
            supported = false
        }
        for op in a.operations {
            let parsed = match op.op {
                Op::Script { compiled, .. } => {
                    if req.diagnose.is_some() {
                        for call in super::flow::live_calls(&compiled, true, &super::writes::resolver(&db)).unwrap_or_default() {
                            if call.method == "write" {
                                model.writers.entry(call.name.to_ascii_lowercase()).or_default().insert(format!(
                                    "action {} / {} / line {}",
                                    a.index,
                                    if matches!(a.trigger, Trigger::Periodic { .. }) { "periodic" } else { "startup" },
                                    call.line
                                ));
                            }
                        }
                    }
                    if matches!(a.trigger, Trigger::Periodic { .. }) {
                        for call in super::flow::live_calls(&compiled, true, &super::writes::resolver(&db)).unwrap_or_default() {
                            reads_counter |= call.method == "getIntValue"
                                && report.heartbeat.as_ref().is_some_and(|h| h.eq_ignore_ascii_case(&call.name));
                            writes_permit |=
                                call.method == "write" && report.permit.as_ref().is_some_and(|p| p.eq_ignore_ascii_case(&call.name));
                        }
                    }
                    Program::parse(&compiled)
                }
                _ => Err("unsupported global operation"),
            };
            match parsed {
                Ok(p) => dest.push(p),
                Err(e) => {
                    notes.insert(format!("Global action {}: {e}", a.index));
                    supported = false
                }
            }
        }
        if model.periodic.len() > start {
            model.periodic_groups.push(start..model.periodic.len())
        }
    }
    if model.periodic.is_empty() {
        notes.insert(
            "No periodic supervisor modeled. Only switch interlocks are evaluated. Ticks are hypothetical and permission is unknown."
                .into(),
        );
    } else if !reads_counter || !writes_permit {
        supported = false;
        notes.insert("No live periodic read of the selected heartbeat or write to the selected permit. Replay omitted.".into());
    }
    if model.periodic.len() + model.startup.len() > 16 {
        return Err(VijeoError::Refused("Too many scripts for bounded replay".into()));
    }
    if let (Some(h), Some(p)) = (&report.heartbeat, &report.permit) {
        model.heartbeat = h.to_ascii_lowercase();
        model.permit = p.to_ascii_lowercase();
        if req.samples.iter().flatten().flatten().any(|v| !inputs[&model.heartbeat].contains(v)) {
            return Err(VijeoError::invalid("samples", "Sample outside heartbeat storage bounds"));
        }
    } else {
        supported = false;
        notes.insert("Select a unique external integer heartbeat and internal Boolean permit to replay.".into());
    }
    report.scope = if !supported {
        "unsupported"
    } else if model.periodic.is_empty() {
        "interlocks_only"
    } else {
        "periodic"
    }
    .into();
    if let Some(spec) = &req.sequence {
        sequence::validate(spec, req, &model, &inputs)?;
        notes.insert("Custom states and feedback are hypotheses. A matching edge is not a PLC acknowledgment. Null input removes evidence. Deadlines include the last tick.".into());
    }
    if let Some(spec) = &req.explore {
        if !supported {
            return Err(VijeoError::invalid("explore", "Unsupported replay model. Inspect scope and notes without explore."));
        }
        report.exploration = Some(explore::search(&model, req, spec, &inputs, limit)?);
        notes.insert("Bounded implications use the declared alphabet only. Witness indices are zero-based. Unknown or untriggered checks cannot establish a property.".into());
    }
    if supported {
        for case in suite(req.samples.clone(), limit) {
            let spec = req.sequence.as_ref().filter(|_| case.name == "custom");
            let mut runner = spec.map(sequence::Runner::start);
            let result = model.evaluate(case, req, limit, runner.as_mut());
            if let (Some(r), Some(s)) = (runner, spec) {
                report.sequence = Some(r.finish(s, &result))
            }
            report.cases.push(result)
        }
        report.transitions = sequence::communication(&report.cases, limit);
    }
    if let Some(spec) = &req.infer {
        if !supported {
            return Err(VijeoError::invalid("infer", "Unsupported replay model. Inspect scope and notes without infer."));
        }
        report.inference = Some(infer::run(&model, req, spec, &inputs, limit, &report.cases)?);
        notes.insert("Inferred equalities describe simulated observations, including counts of unknown gates. A bounded check is neither a safety requirement nor evidence of PLC behavior.".into());
    }
    if let Some(spec) = &req.diagnose {
        if !supported {
            return Err(VijeoError::invalid("diagnose", "Unsupported replay model"));
        }
        report.diagnosis = Some(diagnose::run(&model, req, spec, &inputs, limit)?);
        notes.insert("Single-input contrasts are model interventions. Writers are static candidates. Shadow proposals are restrictive policy tests only. Review loss of command availability separately.".into());
    }
    if let Some(spec) = &req.coverage {
        if !supported {
            return Err(VijeoError::invalid("coverage", "Unsupported replay model"));
        }
        report.coverage = Some(coverage::run(&model, req, spec, &inputs, limit)?);
        notes.insert("Coverage concerns modeled decisions only. Unknown outcomes and skipped operands do not cover true or false. Generated input cases are hypothetical and leave project data untouched.".into());
    }
    let trace = if req.compare.is_some() {
        if !supported || model.sites.len() > 128 {
            return Err(VijeoError::invalid("compare", "Both models must support replay and have at most 128 controls each"));
        }
        diagnose::trace(&model, req, limit)?
    } else {
        vec![]
    };
    report.controls = model.sites.into_iter().map(|s| s.info).collect();
    report.notes = notes.into_iter().collect();
    Ok((report, trace))
}
