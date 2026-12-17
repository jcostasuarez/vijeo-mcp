//! Cross-target warnings require evidence from two selected HMI configurations.
//! No probes, inferred network routes or assumed Modbus defaults.
use super::communications::{groups, span};
use crate::tagdb::TagDb;
use std::{collections::BTreeMap as Map, net::Ipv4Addr, rc::Rc};
use vijeo_core::{TargetConfig, VariableInfo};

fn unicast(s: &str) -> Option<Ipv4Addr> {
    let ip = s.trim().parse::<Ipv4Addr>().ok()?;
    (!ip.is_unspecified() && !ip.is_loopback() && !ip.is_broadcast() && !ip.is_multicast()).then_some(ip)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Endpoint(Ipv4Addr, u16, u8);
impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{} unit {}", self.0, self.1, self.2)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    device: Endpoint,
    area: &'static str,
    start: u64,
    // A word and its bit zero can legitimately have independent meanings.
    bit: bool,
}

fn scale(v: &VariableInfo) -> Option<[f64; 4]> {
    let [Some(a), Some(b), Some(c), Some(d)] =
        ["RawMin", "RawMax", "ScaledMin", "ScaledMax"].map(|k| v.extra.get(k)?.parse::<f64>().ok().filter(|v| v.is_finite()))
    else {
        return None;
    };
    (a < b && (a != c || b != d)).then_some([a, b, c, d])
}

fn alarm(v: &VariableInfo) -> Option<Map<&'static str, String>> {
    if v.extra.get("Alarm")?.as_str() != "Enabled" {
        return None;
    }
    Some(
        [
            "AlarmType",
            "AlarmTriggerCondition",
            "AlarmDeadband",
            "AlarmLoLo",
            "AlarmLo",
            "AlarmHi",
            "AlarmHiHi",
            "AlarmTarget",
            "AlarmMinor",
            "AlarmMajor",
        ]
        .into_iter()
        .filter_map(|k| Some((k, v.extra.get(k)?.clone())))
        .collect(),
    )
}

struct Signal {
    owner: String,
    name: String,
    address: String,
    ty: String,
    scale: Option<[f64; 4]>,
    alarm: Option<Map<&'static str, String>>,
}

type SignalKey = (Point, String, String);
type NamedEndpoint = (Endpoint, &'static str, bool, String);

#[derive(Default)]
pub(crate) struct Audit {
    identities: Map<(u32, String), String>,
    // Compare each distinct point and path to its first unambiguous definition.
    by_point: Map<Point, Rc<Signal>>,
    by_tag: Map<SignalKey, Rc<Signal>>,
    by_name: Map<NamedEndpoint, SignalKey>,
}

#[derive(Default)]
struct Summary {
    count: usize,
    examples: Vec<String>,
}
impl Summary {
    fn add(&mut self, text: String) {
        self.count += 1;
        if self.examples.len() < 3 {
            self.examples.push(text);
        }
    }
}
impl Audit {
    pub(crate) fn observe(&mut self, target: &TargetConfig, db: &TagDb, mut emit: impl FnMut(u32, String)) {
        let owner = format!("{} ({})", target.name, target.storage);
        let mut identity = |code, label: &str, value: &str| {
            let value = value.trim();
            if value.is_empty() {
                return;
            }
            let first = self.identities.entry((code, value.to_ascii_lowercase())).or_insert_with(|| owner.clone());
            if first != &owner {
                emit(code, format!("{owner} and {first} use the same {label} '{value}'. Verify target identity and deployment scope."));
            }
        };
        identity(99193, "target name", &target.name);
        if let Some(ext) = &target.extended {
            if let Some(host) = ext.target_host_name.as_deref() {
                identity(99195, "host name", host.trim_end_matches('.'))
            }
            if !ext.set_ip_at_runtime && target.secondary.as_ref().is_some_and(|s| !s.eth1_dhcp_enabled) {
                if let Some(ip) = target.download.ip_address.as_deref().and_then(unicast) {
                    identity(99194, "configured IPv4 address", &ip.to_string());
                }
            }
        }
        let endpoints: Map<_, _> = target
            .drivers
            .iter()
            .flat_map(|d| d.equipment.iter().map(move |e| (d, e)))
            .enumerate()
            .filter_map(|(idx, (d, e))| {
                let tcp = [d.driver_id.as_deref(), e.protocol_id.as_deref()].into_iter().flatten().any(|p| {
                    let p = p.to_ascii_lowercase();
                    p.contains("modbus") && p.contains("tcp")
                });
                if !tcp {
                    return None;
                }
                Some((idx, Endpoint(unicast(e.ip_address.as_deref()?)?, e.port.filter(|p| *p != 0)?, e.unit_id?)))
            })
            .collect();
        if endpoints.is_empty() {
            return;
        }
        let groups = groups(target);
        let mut local = Map::new();
        let mut issues = Map::<(u32, String), Summary>::new();
        for v in db.variables("", true, false) {
            if v.source != "External" || v.extra.contains_key("Reference") {
                continue;
            }
            let Some(Some(group)) = v.extra.get("ScanGroup").and_then(|g| groups.get(&g.to_ascii_lowercase())) else { continue };
            let Some(&device) = endpoints.get(&group.equipment) else { continue };
            let Some(addr) = v.address.as_deref() else { continue };
            let Ok(Some(s)) = span(addr, &v.data_type) else { continue };
            let point = Point { device, area: s.area, start: s.first, bit: s.end - s.first == 1 };
            // Local aliases already have their own checks and do not pick an arbitrary peer.
            local.entry(point).and_modify(|v| *v = None).or_insert(Some(v));
        }
        for (point, v) in local {
            let Some(v) = v else { continue };
            let Some(addr) = v.address.as_deref() else { continue };
            let device = point.device;
            let key = (device, point.area, point.bit, v.name.to_ascii_lowercase());
            let (old, peer, address) = self.by_name.entry(key).or_insert_with(|| (point, owner.clone(), addr.into()));
            if *old != point && peer != &owner {
                issues.entry((99199, peer.clone())).or_default().add(format!("{} at {device}: {address} vs {addr}", v.name));
            }
            let current = Signal {
                owner: owner.clone(),
                name: v.name.clone(),
                address: addr.into(),
                ty: v.data_type.clone(),
                scale: scale(&v),
                alarm: alarm(&v),
            };
            // An earlier HMI may use another name for this point. Keep the
            // first matching path separately for scale and alarm comparisons.
            let current = Rc::new(current);
            let first = self.by_point.entry(point).or_insert_with(|| current.clone());
            let matching =
                self.by_tag.entry((point, current.name.to_ascii_lowercase(), current.ty.clone())).or_insert_with(|| current.clone());
            let mut record = |first: &Signal, code, detail: String| {
                issues
                    .entry((code, first.owner.clone()))
                    .or_default()
                    .add(format!("{device}, {} '{}' vs {} '{}': {detail}", first.address, first.name, addr, v.name));
            };
            if first.ty != current.ty {
                record(first, 99196, format!("{} vs {}", first.ty, current.ty));
            }
            if !Rc::ptr_eq(matching, &current) {
                let first = matching;
                if first.scale != current.scale {
                    let label =
                        |scale: Option<[f64; 4]>| scale.map_or_else(|| "unscaled".into(), |[a, b, c, d]| format!("{a}..{b} to {c}..{d}"));
                    record(first, 99197, format!("{} vs {}", label(first.scale), label(current.scale)));
                } else if let (Some(a), Some(b)) = (&first.alarm, &current.alarm) {
                    if a != b {
                        let fields =
                            a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).copied().collect::<std::collections::BTreeSet<_>>();
                        record(
                            first,
                            99198,
                            fields
                                .into_iter()
                                .map(|k| {
                                    format!("{k} {} vs {}", a.get(k).map_or("off", String::as_str), b.get(k).map_or("off", String::as_str))
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                        );
                    }
                }
            }
        }
        for ((code, peer), summary) in issues {
            let detail = match code {
                99196 => "register data types",
                99197 => "engineering scales",
                99198 => "active alarm conditions",
                _ => "addresses for the same variable path",
            };
            emit(
                code,
                format!(
                    "{peer} and {owner} differ in {detail} ({}). Verify common equipment and intended mappings. {}",
                    summary.count,
                    summary.examples.join(" | ")
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        swx,
        tagdb::{DataScalingSpec, ExtraSettings, NumericAlarmSettings, Settings},
        validator, vdz_validate,
    };
    use vijeo_core::{IoDriverConfig, IoEquipmentConfig, ScanGroupInfo};
    fn fixture(name: &str, changed: bool) -> (TargetConfig, TagDb) {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut target = swx::read_targets(&mut c, None).remove(0);
        target.name = name.into();
        target.storage = name.into();
        target.download.ip_address = None;
        target.extended = Some(Default::default());
        target.secondary = Some(Default::default());
        target.drivers = vec![IoDriverConfig {
            name: "Link".into(),
            manufacturer: None,
            driver_id: Some("Modbus_TCP".into()),
            storage: "Driver1".into(),
            settings: Map::new(),
            equipment: vec![IoEquipmentConfig {
                name: "PLC".into(),
                storage: "Equipment1".into(),
                protocol_id: None,
                address: None,
                ip_address: Some("192.0.2.10".into()),
                port: Some(502),
                unit_id: Some(1),
                scan_groups: vec!["Slow".into()],
                scan_group_details: vec![ScanGroupInfo::from_raw("Slow".into(), "SG1".into(), Some(1000), None)],
            }],
        }];
        let mut db = validator::validated_services(&mut c).unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "Slow").unwrap();
        for (n, ty, address) in [
            ("Temp", if changed { "UINT" } else { "INT" }, if changed { "%MW0010" } else { "%MW10" }),
            ("Pressure", "INT", "%MW11"),
            ("Limit", "INT", "%MW12"),
            ("Flow", "INT", if changed { "%MW14" } else { "%MW13" }),
            ("PumpBit", "BOOL", "%MW10:X0"),
        ] {
            let cfg = Settings {
                source: Some("External".into()),
                scan_group: Some("Slow".into()),
                address: Some(address.into()),
                ..Default::default()
            };
            let data_scaling = (n == "Pressure").then_some(DataScalingSpec {
                enabled: true,
                raw_min: 0.,
                raw_max: 1000.,
                scaled_min: 0.,
                scaled_max: if changed { 90. } else { 100. },
            });
            db.add_variable_ext(n, ty, &cfg, &ExtraSettings { data_scaling, ..Default::default() }).unwrap();
        }
        let mut lang = crate::langdb::load(&mut c, 0).unwrap().1.unwrap();
        db.set_numeric_alarm(
            "Limit",
            &NumericAlarmSettings { message: Some("High".into()), hi: Some(Some(if changed { 80. } else { 90. })), ..Default::default() },
            &mut lang,
        )
        .unwrap();
        (target, db)
    }
    fn codes(a: &(TargetConfig, TagDb), b: &(TargetConfig, TagDb)) -> Vec<u32> {
        let mut audit = Audit::default();
        audit.observe(&a.0, &a.1, |_, m| panic!("{m}"));
        let mut out = vec![];
        audit.observe(&b.0, &b.1, |c, _| out.push(c));
        out.sort();
        out
    }
    #[test]
    fn common_endpoint() {
        let a = fixture("East", false);
        let mut b = fixture("West", true);
        assert_eq!(codes(&a, &b), [99196, 99197, 99198, 99199]);
        b.1.add_variable(
            "Alias",
            "INT",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("Slow".into()),
                address: Some("%MW10".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(codes(&a, &b), [99197, 99198, 99199]);
        b.0.drivers[0].equipment[0].unit_id = Some(2);
        assert!(codes(&a, &b).is_empty());
        b.0.drivers[0].equipment[0].unit_id = None;
        assert!(codes(&a, &b).is_empty());
        b.0.drivers[0].equipment[0].unit_id = Some(1);
        b.0.drivers[0].equipment[0].port = Some(503);
        assert!(codes(&a, &b).is_empty());
        b.0.drivers[0].equipment[0].port = Some(502);
        b.0.drivers[0].equipment[0].ip_address = Some("0.0.0.0".into());
        assert!(codes(&a, &b).is_empty());
        b.0.drivers[0].equipment[0].ip_address = Some("192.0.2.10".into());
        let other = b.0.drivers[0].equipment[0].clone();
        b.0.drivers[0].equipment.push(other);
        assert!(codes(&a, &b).is_empty());
    }
    #[test]
    fn third_target_can_match_the_second_by_path() {
        let (first, mut db) = fixture("First", false);
        db.rename_variable("Pressure", "PressureAlias").unwrap();
        db.rename_variable("Limit", "LimitAlias").unwrap();
        let mut audit = Audit::default();
        audit.observe(&first, &db, |_, m| panic!("{m}"));
        let (second, db) = fixture("Second", false);
        audit.observe(&second, &db, |_, m| panic!("{m}"));
        let (third, db) = fixture("Third", true);
        let mut matched = vec![];
        audit.observe(&third, &db, |code, text| {
            if matches!(code, 99197 | 99198) {
                assert!(text.contains("Second") && text.contains("Third"));
                matched.push(code)
            }
        });
        assert_eq!(matched, [99197, 99198]);
    }
    #[test]
    fn identity_and_dynamic_addresses() {
        let mut a = fixture("East", false);
        let mut b = fixture("West", false);
        assert!(codes(&a, &b).is_empty());
        for (t, _) in [&mut a, &mut b] {
            t.download.ip_address = Some("192.0.2.5".into());
            t.extended.as_mut().unwrap().target_host_name = Some("Line".into());
        }
        b.0.name = "EAST".into();
        b.0.extended.as_mut().unwrap().target_host_name = Some("line.".into());
        assert_eq!(codes(&a, &b), [99193, 99194, 99195]);
        b.0.secondary.as_mut().unwrap().eth1_dhcp_enabled = true;
        assert_eq!(codes(&a, &b), [99193, 99195]);
        b.0.secondary.as_mut().unwrap().eth1_dhcp_enabled = false;
        b.0.extended.as_mut().unwrap().set_ip_at_runtime = true;
        assert_eq!(codes(&a, &b), [99193, 99195]);
    }
    #[test]
    fn duplicate_name_is_rendered_once() {
        use validator::catalog;
        let diagnostics = [catalog::RawDiagnostic {
            severity: catalog::Severity::Warning,
            code: 99193,
            section: catalog::hmi_section("Panel"),
            line: catalog::format_diag(catalog::Severity::Warning, 99193, "Duplicate name"),
        }];
        let result = validator::render_build_result(true, &["Panel".into(), "Panel".into()], &diagnostics, 0, vec![]);
        assert_eq!(result.messages.len(), 1);
        assert_eq!(result.warnings, 1);
    }
    #[test]
    fn reports_and_target_filter() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpDosTargets.vdz");
        if !file.is_file() {
            return;
        }
        let mut c = swx::open_vdz(&file).unwrap();
        let targets = swx::read_targets(&mut c, None);
        assert_eq!(targets.len(), 2);
        for t in &targets {
            swx::edit_target_extended_settings_in_cfb(
                &mut c,
                &t.storage,
                &swx::TargetExtendedSettingsEdits { target_host_name: Some("HMI-TEST-HOST".into()), ..Default::default() },
            )
            .unwrap();
        }
        for filter in [None, Some(targets[0].name.clone()), Some(targets[1].name.clone())] {
            let expected = usize::from(filter.is_none());
            let a = validator::collect_cfb(&mut c, None, filter.as_deref()).unwrap();
            let b =
                vdz_validate::validate_cfb(&mut c, None, &vdz_validate::ValidateOptions { target: filter, ..Default::default() }).unwrap();
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99195 && d.line.contains("HMI-TEST-HOST")).count(), expected);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(99195) && d.rule == "multitarget_integrity").count(), expected);
        }
    }
}
