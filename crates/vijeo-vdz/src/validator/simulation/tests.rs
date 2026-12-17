use super::*;
use vijeo_core::SimAttempt;

fn request() -> SimRequest {
    SimRequest {
        path: Default::default(),
        target: None,
        heartbeat: None,
        permit: None,
        startup_ip: None,
        inputs: Values::new(),
        signal_quality: Default::default(),
        watch: vec!["last".into()],
        samples: None,
        stale_after: None,
        attempts: vec![],
        sequence: None,
        explore: None,
        infer: None,
        diagnose: None,
        compare: None,
        coverage: None,
    }
}
fn model() -> Model {
    let mut m = Model { heartbeat: "hb".into(), permit: "ok".into(), ..Default::default() };
    m.writable.insert("ok".into(), 0..=1);
    m.writable.insert("last".into(), -32768..=32767);
    m.startup.push(Program::parse("end:{TagDB.OK.write(0);TagDB.Last.write(0);}").unwrap());
    m.periodic.push(
        Program::parse(
            "end:{
        int x=0;
        if(TagDB.HB.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD){ x=TagDB.HB.getIntValue(0); }
        int prior=TagDB.Last.getIntValue(0);
        if (prior>0 && x>0 && x!=prior) {TagDB.OK.write(1);} else {TagDB.OK.write(0);}
        TagDB.Last.write(x);
    }",
        )
        .unwrap(),
    );
    m
}
fn trace(m: &Model, s: Series, req: &SimRequest) -> SimCase {
    m.replay(Scenario { name: "custom", samples: s, restart: None }, req, 5)
}
fn site(name: &str, op: &str, gate: &str) -> Site {
    Site {
        info: SimControl { id: name.into(), destination: "Command".into(), operation: op.into(), interlock: Some(gate.into()) },
        condition: Some(Expr::guard(gate).unwrap()),
    }
}

#[test]
fn signal_quality_is_independent_of_heartbeat_and_cached_value() {
    let mut m = model();
    m.initial.insert("sensor".into(), 1);
    m.periodic.push(Program::parse("end:{if(TagDB.Sensor.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD){TagDB.OK.write(1);}else{TagDB.OK.write(0);}}").unwrap());
    assert!(!trace(&m, vec![Some(1)], &request()).completed);
    for good in [false, true] {
        m.signal_quality.insert("sensor".into(), good);
        let result = trace(&m, vec![Some(1), Some(2)], &request());
        assert!(result.completed);
        assert_eq!(result.ticks[1].permit, Some(good));
    }
}
#[test]
fn independent_cases_and_restart() {
    let m = model();
    let cases = suite(None, 5);
    assert_eq!(cases.len(), 15);
    assert_eq!(cases.iter().map(|s| s.name).collect::<BTreeSet<_>>().len(), 15);
    for c in cases {
        let r = m.replay(c, &request(), 5);
        assert!(r.completed);
        for t in r.ticks.iter().filter(|t| t.restarted) {
            assert_eq!(t.permit, Some(false))
        }
    }
}
#[test]
fn quality_loss_recovery_and_cached_value() {
    let c = trace(&model(), vec![Some(1), Some(2), None, Some(3), Some(4)], &request());
    assert_eq!(c.ticks.iter().map(|t| t.permit.unwrap()).collect::<Vec<_>>(), [false, true, false, false, true]);
    assert_eq!(c.ticks[2].watched["last"], Some(0));
}
#[test]
fn unknown_guards_are_not_false_and_false_short_circuits() {
    let mut m = model();
    m.sites.push(site("A", "set", "TagDB.Missing.getIntValue(0)==1 && TagDB.OK.getIntValue(0)==1"));
    m.sites.push(site("B", "reset", "Missing || OK"));
    let c = trace(&m, vec![Some(1), Some(2)], &request());
    assert_eq!((c.ticks[0].blocked, c.ticks[0].unknown), (1, 1));
    assert_eq!((c.ticks[1].open, c.ticks[1].unknown), (1, 1));
}
#[test]
fn opposing_requests_require_open_interlocks() {
    let mut m = model();
    m.sites.push(site("A", "set", "OK"));
    m.sites.push(site("B", "reset", "OK"));
    let mut req = request();
    for (tick, name) in [(1, "A"), (2, "B"), (3, "A")] {
        req.attempts.push(SimAttempt { tick, control: name.into() })
    }
    let r = trace(&m, vec![Some(1), Some(2), Some(3)], &req);
    assert_eq!(r.ticks[0].attempts, ["A: blocked"]);
    assert_eq!(r.observations.len(), 1);
    assert!(r.observations[0].contains("Ticks 2/3"));
}
#[test]
fn stale_detection_independent_of_script() {
    let mut m = model();
    m.periodic = vec![Program::parse("end:{OK.write(1);}").unwrap()];
    let c = trace(&m, vec![Some(1); 6], &request());
    assert!(c.observations.iter().any(|x| x.contains("Tick 6: permission remains")));
    assert_eq!(c.ticks[5].repeats, 5);
}
#[test]
fn compiled_startup_address_and_blank_whitelist() {
    let mut m = model();
    let src = r#"end:{String allowed=""; if(allowed.length()>0 && allowed.equals(CgpSystem.getInfoString(CgpSystemConst.IP_ADDRESS_1))){OK.write(1);}else{OK.write(0);}}"#;
    m.periodic = vec![Program::parse(src).unwrap()];
    assert_eq!(trace(&m, vec![Some(1)], &request()).ticks[0].permit, Some(false));
    m.periodic = vec![Program::parse(&src.replace("\"\"", "\"192.0.2.1\"")).unwrap()];
    assert!(!trace(&m, vec![Some(1)], &request()).completed);
    for (ip, expected) in [("192.0.2.1", true), ("192.0.2.2", false)] {
        let mut req = request();
        req.startup_ip = Some(ip.into());
        assert_eq!(trace(&m, vec![Some(1)], &req).ticks[0].permit, Some(expected));
    }
}
#[test]
fn unsupported_code_or_unsafe_write_is_inconclusive() {
    for src in ["end:{while(true){OK.write(1);}}", "end:{Runtime.exec();}", "OK.write(1);", "end:{if(true){}} junk"] {
        assert!(Program::parse(src).is_err(), "{src}")
    }
    for src in ["end:{HB.write(1);}", "end:{OK.write(2);}", "end:{Last.write(1/0);}", "end:{if(X){OK.write(1);}}"] {
        let mut m = model();
        m.periodic = vec![Program::parse(src).unwrap()];
        let c = trace(&m, vec![Some(1)], &request());
        assert!(!c.completed && c.ticks.is_empty() && !c.observations.is_empty());
    }
}
#[test]
fn arithmetic_precedence_else_if_and_bounds() {
    let mut m = model();
    m.periodic =
        vec![Program::parse("end:{int x=2+3*4;if(x==9){OK.write(0);}else if(x>=14 && (x-1)<14){OK.write(1);}else{OK.write(0);}}").unwrap()];
    assert_eq!(trace(&m, vec![Some(1)], &request()).ticks[0].permit, Some(true));
    let deep = format!("end:{{OK.write({}1);}}", "!".repeat(150));
    assert!(Program::parse(&deep).is_err());
}
#[test]
fn original_without_periodic_script_does_not_invent_authorization() {
    let mut m = model();
    m.periodic.clear();
    m.sites.push(site("A", "set", "true"));
    let c = trace(&m, vec![None], &request());
    assert_eq!(c.ticks[0].permit, None);
    assert!(c.observations[0].contains("open interlocks"));
}
mod sequences {
    use super::*;
    use serde_json::{json, Value};
    use vijeo_core::{SequenceResult, SequenceSpec};

    fn check(frames: Value, attempts: &[(u32, &str)], machine: Value, values: Series) -> SequenceResult {
        let mut m = model();
        m.sites.push(site("A", "set", "true"));
        m.sites.push(site("B", "reset", "true"));
        m.sites.push(site("C", "set", "false"));
        m.sites.push(site("D", "set", "Unknown"));
        m.initial.insert("feedback".into(), 0);
        let mut r = request();
        r.samples = Some(values.clone());
        r.attempts = attempts.iter().map(|(tick, c)| SimAttempt { tick: *tick, control: c.to_string() }).collect();
        r.sequence = Some(
            serde_json::from_value(json!({
                "frames":frames,"machine":machine,
                "feedback":{"A":{"tag":"Feedback","expected":1,"within":2}}
            }))
            .unwrap(),
        );
        let s = r.sequence.as_ref().unwrap();
        let inputs = Bounds::from([("feedback".into(), 0..=2), ("hb".into(), -32768..=32767)]);
        sequence::validate(s, &r, &m, &inputs).unwrap();
        let mut runner = sequence::Runner::start(s);
        let result = m.evaluate(Scenario { name: "custom", samples: values, restart: None }, &r, 5, Some(&mut runner));
        assert!(result.completed);
        runner.finish(s, &result)
    }
    fn events(frames: Value, attempts: &[(u32, &str)]) -> Vec<(u32, String)> {
        check(frames, attempts, Value::Null, (1..=6).map(Some).collect()).events.into_iter().map(|e| (e.tick, e.kind)).collect()
    }
    fn machine() -> Value {
        json!({"initial":"A","goals":["B"],"states":[
            {"name":"A","when":{"Feedback":0},"max_ticks":2,"next":["B"]},
            {"name":"B","when":{"Feedback":1},"next":["A"]}
        ]})
    }
    #[test]
    fn response_at_deadline_is_not_late() {
        let e = events(json!([{"tick":4,"inputs":{"Feedback":1}}]), &[(2, "A")]);
        assert_eq!(e, vec![(2, "tracking".into()), (4, "feedback_edge".into())]);
    }
    #[test]
    fn late_response_and_retry_do_not_move_deadline() {
        let e = events(json!([{"tick":5,"inputs":{"Feedback":1}}]), &[(2, "A"), (3, "A")]);
        assert_eq!(e, vec![(2, "tracking".into()), (3, "duplicate_pending".into()), (4, "timeout".into()), (5, "late_feedback".into())]);
    }
    #[test]
    fn matching_level_before_request_is_not_feedback() {
        let e = events(json!([{"tick":2,"inputs":{"Feedback":1}}]), &[(2, "A")]);
        assert!(e.contains(&(2, "preexisting_feedback".into())));
        assert!(e.contains(&(4, "timeout".into())));
    }
    #[test]
    fn simultaneous_commands_are_scoped_to_open_gates() {
        let e = events(json!([]), &[(2, "A"), (2, "C"), (2, "D"), (2, "B")]);
        assert_eq!(e.iter().filter(|(_, k)| k == "simultaneous_conflict").count(), 1);
        for k in ["competing_pending", "blocked", "unknown_gate"] {
            assert!(e.contains(&(2, k.into())))
        }
    }
    #[test]
    fn restart_clears_pending_and_new_attempts_can_start() {
        let e = events(json!([{"tick":3,"restart":true}]), &[(2, "A"), (6, "A")]);
        assert!(e.contains(&(3, "restart_pending".into())));
        assert!(e.contains(&(6, "pending_at_end".into())));
        assert!(!e.iter().any(|(_, k)| k == "timeout"));
    }
    #[test]
    fn loss_of_signal_breaks_continuity() {
        for unknown in [true, false] {
            let mut samples: Series = (1..=5).map(Some).collect();
            let mut frames = json!([{"tick":4,"inputs":{"Feedback":1}}]);
            if unknown {
                frames.as_array_mut().unwrap().push(json!({"tick":3,"inputs":{"Feedback":null}}))
            } else {
                samples[2] = None
            }
            let r = check(frames, &[(2, "A")], Value::Null, samples);
            assert!(r.events.iter().any(|e| e.kind == "feedback_interrupted"));
            assert!(r.events.iter().any(|e| e.kind == "timeout"));
            assert_eq!(r.pending, [0, 1, 1, 0, 0]);
        }
    }
    #[test]
    fn graph_facts_are_distinct_from_unvisited_states() {
        let mut graph = machine();
        graph["states"]
            .as_array_mut()
            .unwrap()
            .extend([json!({"name":"trap","when":{"@open":9}}), json!({"name":"isolated","when":{"@open":10}})]);
        graph["states"][0]["next"] = json!(["B", "trap"]);
        let r = check(json!([]), &[], graph, vec![Some(1); 4]);
        assert!(r.events.iter().any(|e| e.kind == "no_goal_path" && e.detail == "trap" && e.tick == 0));
        assert!(r.events.iter().any(|e| e.kind == "unreachable" && e.detail == "isolated"));
        assert!(!r.events.iter().any(|e| e.kind == "unreachable" && e.detail == "B"));
        assert!(r.events.iter().any(|e| e.kind == "dwell_exceeded" && e.tick == 3));
        assert_eq!(r.unvisited, ["B", "trap", "isolated"]);
    }
    #[test]
    fn gaps_and_unknowns_never_fabricate_transitions() {
        let r = check(
            json!([{"tick":2,"inputs":{"Feedback":2}},{"tick":3,"inputs":{"Feedback":null}},{"tick":4,"inputs":{"Feedback":1}}]),
            &[],
            machine(),
            vec![Some(1); 4],
        );
        assert_eq!(r.state_trace, vec![Some("A".into()), None, None, Some("B".into())]);
        assert!(r.transitions.is_empty());
        assert_eq!(r.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["gap", "unknown_state"]);
    }
    #[test]
    fn detect_overlapping_predicates() {
        let mut graph = machine();
        graph["states"][1]["when"] = json!({"@quality":1});
        let r = check(json!([]), &[], graph, vec![Some(1)]);
        assert_eq!(r.events[0].kind, "overlap");
        assert_eq!(r.state_trace, [None]);
    }
    #[test]
    fn oscillations_and_forbidden_changes() {
        let mut graph = machine();
        graph["states"][1]["next"] = json!([]);
        let r = check(
            json!([{"tick":2,"inputs":{"Feedback":1}},{"tick":3,"inputs":{"Feedback":0}},{"tick":4,"inputs":{"Feedback":1}}]),
            &[],
            graph,
            vec![Some(1); 4],
        );
        assert!(r.events.iter().any(|e| e.kind == "forbidden_transition" && e.tick == 3));
        assert!(r.events.iter().any(|e| e.kind == "alternating_states" && e.tick == 4));
        assert_eq!(r.transitions[0].count, 2);
    }
    #[test]
    fn restart_never_connects_two_runs() {
        let m = model();
        let req = request();
        let a = m.replay(Scenario { name: "custom", samples: vec![Some(1), Some(2), Some(1)], restart: Some(2) }, &req, 5);
        let b = m.replay(Scenario { name: "custom", samples: vec![None], restart: None }, &req, 5);
        let edges = sequence::communication(&[a, b], 5);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to, "permit_on");
    }
    #[test]
    fn changed_order_detects_hidden_dependency_and_respects_script_order() {
        let mut m = model();
        m.periodic = vec![Program::parse("end:{Last.write(1);}").unwrap(), Program::parse("end:{OK.write(Last.getIntValue());}").unwrap()];
        m.periodic_groups = vec![0..1, 1..2];
        let c = trace(&m, vec![Some(1)], &request());
        assert!(!c.completed && c.observations[0].contains("order"));
        m.periodic_groups = std::iter::once(0..2).collect();
        assert!(trace(&m, vec![Some(1)], &request()).completed);
        m.periodic[1] = Program::parse("end:{OK.write(1);}").unwrap();
        m.periodic_groups = vec![0..1, 1..2];
        assert!(trace(&m, vec![Some(1)], &request()).completed);
    }
    #[test]
    fn reject_invalid_frames_feedback_and_graph() {
        let mut m = model();
        m.sites.push(site("A", "set", "true"));
        let mut r = request();
        r.samples = Some(vec![Some(1)]);
        let inputs = Bounds::from([("command".into(), 0..=1), ("hb".into(), -32768..=32767)]);
        for payload in [
            json!({"frames":[{"tick":2}]}),
            json!({"frames":[{"tick":1},{"tick":1}]}),
            json!({"frames":[{"tick":1,"inputs":{"OK":1}}]}),
            json!({"frames":[{"tick":1,"inputs":{"HB":2}}]}),
            json!({"feedback":{"A":{"tag":"Command","expected":1,"within":1}}}),
            json!({"machine":{"initial":"A","goals":["B"],"states":[{"name":"A","when":{"@quality":1}}]}}),
        ] {
            let spec: SequenceSpec = serde_json::from_value(payload).unwrap();
            assert!(sequence::validate(&spec, &r, &m, &inputs).is_err());
        }
    }
}
#[cfg(test)]
mod verification {
    use super::*;
    use serde_json::{json, Value};
    use vijeo_core::{Exploration, ExploreSpec};

    fn spec() -> Value {
        json!({"depth":3,"alphabet":[{"sample":1},{"sample":2}],"properties":[{"name":"off","expect":{"@permit":0}}]})
    }
    fn run(m: &Model, v: Value) -> VijeoResult<Exploration> {
        let s: ExploreSpec = serde_json::from_value(v).unwrap();
        let inputs = Bounds::from([("hb".into(), 0..=10), ("sensor".into(), 0..=1)]);
        explore::search(m, &request(), &s, &inputs, 5)
    }
    #[test]
    fn shortest_word_and_exact_coverage() {
        let r = run(&model(), spec()).unwrap();
        assert_eq!((r.evaluated, r.total_prefixes, r.complete_depth, r.truncated), (14, 14, 3, false));
        let c = &r.checks[0];
        assert_eq!(c.counterexample.as_deref(), Some([0, 1].as_slice()));
        assert_eq!((c.violated, c.passed, c.unknown, c.inactive), (6, 8, 0, 0));
    }
    #[test]
    fn partial_frontier_never_proves() {
        let mut s = spec();
        s["budget"] = json!(3);
        let r = run(&model(), s.clone()).unwrap();
        assert_eq!((r.complete_depth, r.evaluated, r.truncated), (1, 3, true));
        assert_eq!(r.checks[0].status, "truncated");
        s["budget"] = json!(4);
        assert_eq!(run(&model(), s.clone()).unwrap().checks[0].status, "counterexample");
        s["budget"] = json!(14);
        assert!(!run(&model(), s).unwrap().truncated);
    }
    #[test]
    fn separate_vacuity_unknown_and_verified() {
        let mut s = spec();
        s["properties"] = json!([
        {"name":"initial","when":{"@first":1},"expect":{"@permit":0}},
        {"name":"missing","when":{"@quality":0},"expect":{"@permit":0}},
        {"name":"unknown","expect":{"@previous":1},"when":{"@first":1}},
        {"name":"and","when":{"@previous":1,"@quality":0},"expect":{"@permit":1}}
        ]);
        let r = run(&model(), s).unwrap();
        assert_eq!(
            r.checks.iter().map(|c| c.status.as_str()).collect::<Vec<_>>(),
            ["verified_bounded", "untriggered", "inconclusive", "untriggered"]
        );
        assert_eq!(r.checks[2].first_unknown, Some(vec![0]));
    }
    #[test]
    fn delay_and_restart_boundary() {
        let mut s = spec();
        s["alphabet"][1]["restart"] = json!(true);
        s["properties"] = json!([
        {"name":"reset","when":{"@restart":1},"expect":{"@permit":0}},
        {"name":"later","when":{"@sample":1},"after":1,"expect":{"last":1}},
        {"name":"startup","when":{"@restart":1},"expect":{"@previous":1}}
        ]);
        let r = run(&model(), s).unwrap();
        assert_eq!(r.checks[0].status, "verified_bounded");
        assert_eq!(r.checks[1].counterexample, Some(vec![0, 1]));
        assert_eq!(r.checks[1].passed + r.checks[1].violated + r.checks[1].inactive, 12);
        assert_eq!(r.checks[2].status, "inconclusive");
    }
    #[test]
    fn external_inputs_hold_and_null_removes_evidence() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor"));
        let mut s = spec();
        s["alphabet"] = json!([{"sample":1,"inputs":{"sensor":1}},{"sample":2},{"sample":null,"inputs":{"Sensor":null}}]);
        s["properties"] = json!([{"name":"closed","when":{"@sample":2,"@quality":1},"expect":{"@open":0}},
{"name":"unknown","when":{"@quality":0},"expect":{"@unknown":1}}]);
        let r = run(&m, s).unwrap();
        assert_eq!(r.checks[0].counterexample, Some(vec![0, 1]));
        assert_eq!(r.checks[1].status, "verified_bounded");
    }
    #[test]
    fn missing_permit_and_failed_script() {
        let mut m = model();
        m.periodic.clear();
        assert_eq!(run(&m, spec()).unwrap().checks[0].status, "inconclusive");
        m.periodic.push(Program::parse("end:{TagDB.OK.write(TagDB.Missing.getIntValue(0));}").unwrap());
        let r = run(&m, spec()).unwrap();
        assert_eq!(r.incomplete_replays, 14);
        assert_eq!(r.checks[0].unknown, 14);
    }
    #[test]
    fn reject_invalid_search_spaces() {
        for (k, v) in [
            ("depth", json!(0)),
            ("depth", json!(13)),
            ("budget", json!(4097)),
            ("alphabet", json!([])),
            ("alphabet", json!([{"sample":11}])),
            ("alphabet", json!([{"sample":1,"inputs":{"ok":1}}])),
            ("properties", json!([])),
            ("properties", json!([{"name":"bad","expect":{"@no":1}}])),
            ("properties", json!([{"name":"bad","after":3,"expect":{"last":1}}])),
        ] {
            let mut s = spec();
            s[k] = v;
            assert!(run(&model(), s).is_err(), "{k}");
        }
    }
}

#[cfg(test)]
mod inference_tests {
    use super::*;
    use serde_json::{json, Value};
    use vijeo_core::{InferSpec, Inference};
    fn learn(m: &Model, cases: &[SimCase], spec: Value) -> VijeoResult<Inference> {
        let s: InferSpec = serde_json::from_value(spec).unwrap();
        let inputs = Bounds::from([("hb".into(), -32768..=32767), ("sensor".into(), 0..=1)]);
        infer::run(m, &request(), &s, &inputs, 5, cases)
    }
    fn training(m: &Model) -> Vec<SimCase> {
        suite(None, 5).into_iter().map(|s| m.replay(s, &request(), 5)).collect()
    }
    #[test]
    fn infer_from_all_cases_and_cross_check() {
        let m = model();
        let cases = training(&m);
        let r = learn(&m, &cases, json!({})).unwrap();
        assert_eq!((r.training_cases, r.training_ticks, r.validation.evaluated), (15, 88, 1364));
        assert_eq!(r.candidates.len(), r.validation.checks.len());
        assert!(r.candidates.len() > 16);
        let index = r.candidates.iter().position(|p| p.family == "first" && p.property.expect.get("@permit") == Some(&0)).unwrap();
        assert_eq!(r.validation.checks[index].status, "verified_bounded");
        assert!(!r.candidates[index].also_constant);
        assert_eq!(r.candidates[index].cases.len(), 15);
        assert!(r.candidates.iter().any(|p| p.family == "first" && p.also_constant));
        assert!(r.candidates.iter().all(|p| p.support >= 2 && !p.property.when.keys().any(|k| p.property.expect.contains_key(k))));
    }
    #[test]
    fn challenge_learned_constant_with_unseen_inputs() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor"));
        m.initial.insert("sensor".into(), 0);
        let r = learn(
            &m,
            &training(&m),
            json!({"families":["constant"],"alphabet":[{"sample":1},{"sample":2,"inputs":{"sensor":1}}],"depth":2}),
        )
        .unwrap();
        let i = r.candidates.iter().position(|p| p.property.expect.contains_key("@open")).unwrap();
        assert_eq!(r.validation.checks[i].counterexample, Some(vec![1]));
        assert_eq!(r.validation.checks[i].violated, 4);
        assert!(r.families[0].varying_outputs.contains(&"@permit".to_string()));
    }
    #[test]
    fn absent_permit_is_not_learned_as_zero() {
        let mut m = model();
        m.periodic.clear();
        let r = learn(&m, &training(&m), json!({"families":["constant","permit_on","permit_off"],"depth":2})).unwrap();
        assert!(r.families[0].unknown_outputs.contains(&"@permit".to_string()));
        assert_eq!(r.families[1].uncertain_guards, 88);
        assert_eq!(r.families[2].emitted, 0);
        assert!(r.candidates.iter().all(|p| !p.property.expect.contains_key("@permit")));
    }
    #[test]
    fn reject_sparse_or_unobserved_contexts() {
        let m = model();
        let mut s = json!({"families":["wrap"],"depth":2});
        let cases = training(&m);
        assert!(learn(&m, &cases, s.clone()).unwrap().candidates.is_empty());
        s["min_support"] = json!(1);
        let r = learn(&m, &cases, s.clone()).unwrap();
        assert!(!r.candidates.is_empty());
        assert!(r.validation.checks.iter().all(|c| c.status == "untriggered"));
        s["min_cases"] = json!(2);
        assert!(learn(&m, &cases, s).unwrap().candidates.is_empty());
    }
    #[test]
    fn partial_search_not_certified() {
        let m = model();
        let r = learn(&m, &training(&m), json!({"families":["constant"],"budget":2})).unwrap();
        assert!(r.validation.truncated);
        assert!(r.validation.checks.iter().all(|c| c.status == "truncated"));
    }
    #[test]
    fn no_temporal_link_across_cases() {
        let m = model();
        let cases = [trace(&m, vec![None], &request()), trace(&m, vec![Some(1)], &request())];
        let s = json!({"families":["after_loss"],"min_support":1,"depth":2});
        let r = learn(&m, &cases, s.clone()).unwrap();
        assert_eq!(r.families[0].support, 0);
        let r = learn(&m, &training(&m), s).unwrap();
        assert!(r.candidates.iter().all(|p| p.property.after == 1));
        assert!(r.candidates.iter().any(|p| p.property.expect.get("@permit") == Some(&0)));
    }
    #[test]
    fn contexts_respect_quality_and_restart() {
        let m = model();
        let case = m.replay(
            Scenario { name: "custom", samples: vec![Some(1), Some(2), Some(32767), Some(1), None, Some(-1), Some(0)], restart: Some(3) },
            &request(),
            5,
        );
        let r = learn(&m, &[case], json!({"depth":2,"min_support":1})).unwrap();
        for (name, count) in [("advance", 2), ("rollback", 0), ("wrap", 0), ("first", 2), ("restart", 1), ("negative", 1), ("zero", 1)] {
            let f = r.families.iter().find(|f| f.name == name).unwrap();
            assert_eq!((f.support, f.uncertain_guards), (count, 0));
        }
    }
    #[test]
    fn invalid_inference_and_incomplete_training() {
        let m = model();
        let mut cases = training(&m);
        for s in [
            json!({"families":["wrong"]}),
            json!({"families":["wrap","wrap"]}),
            json!({"min_support":0}),
            json!({"min_cases":0}),
            json!({"depth":1}),
            json!({"alphabet":[]}),
            json!({"alphabet":[{"sample":1,"inputs":{"ok":1}}]}),
        ] {
            assert!(learn(&m, &cases, s).is_err());
        }
        cases[1].completed = false;
        assert!(learn(&m, &cases, json!({})).is_err());
    }
}
#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use serde_json::{json, Value};
    use vijeo_core::{Diagnosis, DiagnosisSpec};

    fn run(m: &Model, s: Value) -> VijeoResult<Diagnosis> {
        let spec: DiagnosisSpec = serde_json::from_value(s).unwrap();
        diagnose::run(m, &request(), &spec, &Bounds::from([("sensor".into(), 0..=1), ("hb".into(), 0..=100)]), 5)
    }
    #[test]
    fn direct_interventions_and_preservation() {
        let mut m = model();
        m.initial.insert("sensor".into(), 0);
        m.sites.push(site("a", "set", "Sensor == 1"));
        m.sites.push(site("b", "reset", "!Sensor"));
        let r = run(&m, json!({"contrasts":[{"tag":"Sensor","value":1}]})).unwrap();
        assert_eq!(r.runs.len(), 2);
        let changed = &r.runs[1].controls;
        assert_eq!(changed[0].dependencies, vec!["sensor"]);
        assert_eq!((changed[0].opened_by_change, changed[1].closed_by_change), (88, 88));
        assert_eq!(changed[0].first_flip.as_deref(), Some("cold_start / 1"));
        assert_eq!(changed[0].open, changed[0].violations + changed[0].shadow_open);
        assert!(changed[0].violations > 0 && changed[0].shadow_open > 0);
        assert_eq!(changed[0].verdict, "restricted_in_model");
        assert_eq!(changed[0].allowed_openings_lost + changed[0].newly_opened + changed[0].residual_violations, 0);
        assert_eq!(m.initial["sensor"], 0);
    }
    #[test]
    fn unknowns_are_not_causal_flips() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor"));
        let r = run(&m, json!({"contrasts":[{"tag":"sensor","value":1}]})).unwrap();
        let c = &r.runs[1].controls[0];
        assert_eq!((c.knowledge_changes, c.opened_by_change, c.closed_by_change), (88, 0, 0));
        assert_eq!(r.runs[0].controls[0].verdict, "inconclusive");
    }
    #[test]
    fn policy_unknown_separate_from_concrete_conflicts() {
        let mut m = Model::default();
        m.sites.push(site("a", "set", "1"));
        let r = run(&m, json!({"require_permit":true})).unwrap();
        let c = &r.runs[0].controls[0];
        assert_eq!(c.uncertain_policy_open + c.violations, 88);
        assert!(c.uncertain_policy_open > 0 && c.violations > 0);
        assert_eq!(c.shadow_open, 0);
        assert_eq!(c.verdict, "inconclusive");
    }
    #[test]
    fn shadow_does_not_approve_total_lockout() {
        let mut m = model();
        m.writable.insert("auth".into(), 0..=1);
        m.initial.insert("auth".into(), 0);
        m.sites.push(site("a", "set", "1"));
        let r = run(&m, json!({"authorization":"Auth"})).unwrap();
        let c = &r.runs[0].controls[0];
        assert_eq!(c.reasons["authorization"], 88);
        assert_eq!(c.verdict, "availability_unproven");
        assert_eq!(c.shadow_open, 0);
    }
    #[test]
    fn unknown_compiled_guard_never_generates_patch() {
        let mut m = model();
        let mut a = site("a", "set", "1");
        a.condition = None;
        m.sites.push(a);
        let r = run(&m, json!({})).unwrap();
        let c = &r.runs[0].controls[0];
        assert_eq!(c.verdict, "unsupported_guard");
        assert!(c.proposed_guard.is_none());
    }
    #[test]
    fn mediated_change_replays_script() {
        let mut m = model();
        m.initial.insert("sensor".into(), 0);
        m.periodic = vec![Program::parse("end:{TagDB.OK.write(TagDB.Sensor.getIntValue(0));}").unwrap()];
        m.sites.push(site("a", "set", "OK"));
        let r = run(&m, json!({"contrasts":[{"tag":"sensor","value":1}]})).unwrap();
        assert_eq!(r.runs[1].permit_flips, 88);
        assert_eq!(r.runs[1].controls[0].opened_by_change, 88);
        assert_eq!(r.runs[1].controls[0].dependencies, vec!["ok"]);
        m.initial.insert("sensor".into(), 1);
        let r = run(&m, json!({})).unwrap();
        assert!(r.permit_conflicts > 0 && r.supervisor_review.is_some());
    }
    #[test]
    fn restrict_bad_contrasts_and_ambiguous_sites() {
        let mut m = model();
        for s in [
            json!({"contrasts":[{"tag":"ok","value":1}]}),
            json!({"contrasts":[{"tag":"hb","value":1}]}),
            json!({"contrasts":[{"tag":"sensor","value":2}]}),
            json!({"contrasts":[{"tag":"sensor","value":1},{"tag":"Sensor","value":1}]}),
            json!({"min_user_level":-1}),
            json!({"authorization":"last"}),
        ] {
            assert!(run(&m, s).is_err());
        }
        m.sites.push(site("a", "set", "1"));
        m.sites.push(site("a", "reset", "0"));
        assert!(run(&m, json!({})).is_err());
    }
    #[test]
    fn never_use_partial_trace() {
        let mut m = model();
        m.periodic = vec![Program::parse("end:{TagDB.OK.write(TagDB.Sensor.getIntValue(0));}").unwrap()];
        assert!(run(&m, json!({})).is_err());
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use vijeo_core::{CoverageReport, CoverageSpec};
    fn run(m: &Model, families: &[&str], budget: usize) -> VijeoResult<CoverageReport> {
        let inputs = Bounds::from([("hb".into(), -32768..=32767), ("sensor".into(), 0..=1), ("speed".into(), -100..=100)]);
        let spec = CoverageSpec { generators: families.iter().map(|s| s.to_string()).collect(), budget: Some(budget) };
        coverage::run(m, &request(), &spec, &inputs, 5)
    }
    #[test]
    fn counts_both_branches_and_stable_first_hits() {
        let m = model();
        let r = run(&m, &[], 128).unwrap();
        let b: Vec<_> = r.points.iter().filter(|p| p.kind == "branch").collect();
        assert_eq!(b.len(), 2);
        assert!(b.iter().all(|p| p.baseline.len() == 2 && p.covered.len() == 2));
        assert_eq!(r.baseline_cases, 15);
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::to_value(run(&m, &[], 128).unwrap()).unwrap());
    }
    #[test]
    fn skipped_right_operand_is_uncovered() {
        let mut m = model();
        m.sites.push(site("a", "set", "0 && Sensor == 1"));
        let r = run(&m, &["predicates"], 128).unwrap();
        let p = r.points.iter().find(|p| p.id == "control/1/a/R").unwrap();
        assert!(p.covered.is_empty() && !p.unknown_seen);
        let g = r.points.iter().find(|p| p.kind == "gate").unwrap();
        assert_eq!(g.covered, vec![false]);
    }
    #[test]
    fn missing_value_is_not_a_false_observation() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor == 1"));
        let r = run(&m, &["cold"], 128).unwrap();
        let p = r.points.iter().find(|p| p.kind == "gate").unwrap();
        assert!(p.covered.is_empty() && p.unknown_seen);
        let r = run(&m, &["predicates"], 128).unwrap();
        let p = r.points.iter().find(|p| p.kind == "gate").unwrap();
        assert!(p.baseline.is_empty() && p.covered.len() == 2);
    }
    #[test]
    fn combinations_reach_gate_and_respect_bounds() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor == 1 && Speed >= 50 && OK"));
        let r = run(&m, &["combinations"], 128).unwrap();
        assert_eq!(r.points.iter().find(|p| p.kind == "gate").unwrap().covered.len(), 2);
        assert!(r.selected.iter().any(|s| s.inputs.get("speed") == Some(&50)));
        assert!(r.selected.iter().all(|s| !s.inputs.contains_key("ok") && s.inputs["sensor"] <= 1 && s.inputs["speed"] <= 100));
    }
    #[test]
    fn default_budget_covers_medium_inventory_and_preserves_explicit_cap() {
        let mut m = model();
        let mut inputs = Bounds::from([("hb".into(), -32768..=32767)]);
        for i in 0..18 {
            let name = format!("sensor{i}");
            inputs.insert(name.clone(), 0..=100);
            m.sites.push(site(&name, "set", &format!("{name} >= 50")));
        }
        let baseline = coverage::run(&m, &request(), &CoverageSpec::default(), &inputs, 5).unwrap();
        assert!(baseline.evaluated > 128 && !baseline.truncated);
        let restricted = CoverageSpec { budget: Some(128), ..Default::default() };
        let partial = coverage::run(&m, &request(), &restricted, &inputs, 5).unwrap();
        assert!(partial.truncated && partial.evaluated == 128);
    }
    #[test]
    fn rejects_invalid_budgets_and_generators() {
        for (names, n) in [(vec![], 0), (vec!["cold"], 513), (vec!["cold", "cold"], 2), (vec!["missing"], 1)] {
            assert!(run(&model(), &names, n).is_err())
        }
        let r = run(&model(), &["cold"], 1).unwrap();
        assert!(r.truncated && r.evaluated == 1);
        assert!(!run(&model(), &["cold"], 2).unwrap().truncated);
    }
    #[test]
    fn unsupported_and_unguarded_are_outside_denominator() {
        let mut m = model();
        let mut x = site("x", "set", "1");
        x.condition = None;
        let mut y = site("y", "reset", "1");
        y.info.interlock = None;
        m.sites.extend([x, y]);
        let r = run(&m, &[], 128).unwrap();
        assert_eq!(r.unconditional, ["y"]);
        assert_eq!(r.unsupported, ["x"]);
        assert!(!r.points.iter().any(|p| p.kind == "gate"));
    }
    #[test]
    fn reverse_schedule_probe_does_not_inflate_coverage() {
        let mut m = model();
        m.initial.insert("last".into(), 0);
        m.periodic = vec![
            Program::parse("end:{Last.write(1);}").unwrap(),
            Program::parse("end:{if(Last.getIntValue() == 1){OK.write(1);}else{OK.write(1);}}").unwrap(),
        ];
        m.periodic_groups = vec![0..1, 1..2];
        let r = run(&m, &["cold"], 2).unwrap();
        assert_eq!(r.points[0].covered, [true]);
    }
    #[test]
    fn generated_threshold_hits_rare_branch() {
        let mut m = model();
        m.periodic.push(Program::parse("end:{if(TagDB.HB.getIntValue(0) == 32763){ TagDB.OK.write(0); }}").unwrap());
        m.initial.insert("hb".into(), 0);
        let r = run(&m, &["wrap"], 128).unwrap();
        let p = r.points.iter().find(|p| p.id == "periodic/2/if/1").unwrap();
        assert_eq!(p.baseline, [false]);
        assert_eq!(p.covered.len(), 2);
        assert!(r.selected.iter().any(|s| s.samples[0] == Some(32763)));
    }
    #[test]
    fn failed_generation_never_credits_partial_outcomes() {
        let mut m = model();
        m.periodic.push(Program::parse("end:{if(TagDB.HB.getIntValue(0) == 32763){ TagDB.OK.write(2); }}").unwrap());
        m.initial.insert("hb".into(), 0);
        let r = run(&m, &["wrap"], 128).unwrap();
        assert_eq!(r.incomplete, 1);
        assert_eq!(r.points.iter().find(|p| p.id == "periodic/2/if/1").unwrap().covered, [false]);
    }
    #[test]
    fn all_families_exercised_and_generated_cases_add_evidence() {
        let mut m = model();
        m.sites.push(site("a", "set", "Sensor == 1 && Speed == 2"));
        let r = run(&m, &[], 512).unwrap();
        assert_eq!(r.tried.len(), 15);
        assert!(r.selected.iter().all(|s| !s.gains.is_empty()));
        assert!(r.points.iter().all(|p| p.baseline.iter().all(|v| p.covered.contains(v))));
    }
}
