//! Nominal action delays and scan windows. An acquisition rate is not a PLC cycle.
use super::{Audit, Event, Map, Trace, Trigger};

pub(crate) fn period(trigger: Option<&Trigger>) -> Option<u64> {
    let Trigger::Periodic { frequency, .. } = trigger? else { return None };
    let ms = (f64::from(*frequency) * 1000.).round();
    (ms.is_finite() && ms >= 1. && ms < u64::MAX as f64).then_some(ms as u64)
}

impl Audit {
    pub(super) fn timing(&mut self, label: &str, trace: &Trace, trigger: Option<&Trigger>) {
        let period = period(trigger);
        if self.rates.is_empty() && period.is_none() {
            return;
        }
        let mut elapsed = 0u64;
        let mut writes = Map::new();
        let mut awaited = Map::new();
        let mut longest = 0;
        for event in &trace.events {
            match event {
                Event::Boundary | Event::Delay(None) => {
                    writes.clear();
                    awaited.clear();
                    elapsed = 0;
                }
                Event::Delay(Some(ms)) => {
                    elapsed = elapsed.saturating_add(u64::from(*ms));
                    longest = longest.max(elapsed);
                }
                Event::Read(key, false) => {
                    let Some((name, rate, _)) = self.rates.get(key) else { continue };
                    if let Some((at, _)) = writes.get(key) {
                        let gap = elapsed - at;
                        if gap < *rate {
                            self.issues.insert((
                                99175,
                                format!(
                                    "{label}: '{name}' read {gap} ms after write, within its {rate} ms scan. Verify independent readback."
                                ),
                            ));
                        }
                    }
                    if let Some((at, request)) = awaited.remove(key) {
                        let gap = elapsed - at;
                        if gap > 0 && gap < *rate {
                            self.issues.insert((99176,format!("{label}: '{name}' checked {gap} ms after '{request}', before a full {rate} ms feedback scan. Verify response freshness.")));
                        }
                    }
                }
                Event::Read(_, true) => {}
                Event::Modify(key) | Event::Word(key, _) | Event::Write(key, ..) => {
                    let value = match event {
                        Event::Write(_, high, false, _) => Some(if *high { "1" } else { "0" }),
                        Event::Word(_, v) => Some(v.as_str()),
                        _ => None,
                    };
                    if let Some(pair) = self.pairs.get(key) {
                        for reply in &pair.feedback {
                            if value == Some("1") {
                                awaited.insert(reply, (elapsed, pair.name.as_str()));
                            } else {
                                awaited.remove(reply);
                            }
                        }
                    }
                    if let Some((name, rate, bit)) = self.rates.get(key) {
                        if let Some((at, old)) = writes.insert(key, (elapsed, value)) {
                            let gap = elapsed - at;
                            if let (Some(before), Some(after)) = (old, value) {
                                // Immediate opposite bit operations already have 99116.
                                if before != after && gap < *rate && (!bit || gap > 0) {
                                    let (code, kind) = if *bit { (99173, "pulse") } else { (99174, "value change") };
                                    self.issues.insert((code,format!("{label}: '{name}' {kind} ({before} to {after}) after {gap} ms, shorter than its {rate} ms acquisition interval. Verify intermediate value visibility.")));
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(ms) = period.filter(|p| longest >= *p) {
            self.issues.insert((99177,format!("{label}: consecutive configured delays total {longest} ms for a {ms} ms period. Check scheduling and missed activations.")));
        }
    }
}
