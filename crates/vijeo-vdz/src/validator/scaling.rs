//! Nominal engineering spans and explicit unit hints. Scaling can extrapolate.
use crate::tagdb::{prop, NumericAlarmInfo, NumericAlarmType, TagDb, Var};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn check(db: &TagDb, var: &Var, mut warn: impl FnMut(u32, String)) {
    let Some([raw_min, raw_max, a, b]) = db.scaling_limits(var) else { return };
    let ty = db.data_type_name(var.props.iter().find(|p| p.id == prop::TYPE).and_then(|p| p.int()));
    if a == b {
        warn(99180, format!("Both scaled endpoints are {a}. Raw {raw_min}..{raw_max} maps to a constant and has no unique inverse."));
        return;
    }
    if ty == "REAL"
        && [[raw_min, raw_max], [a, b]].iter().any(|&[x, y]| {
            let (x, y) = (x as f32, y as f32);
            !x.is_finite() || !y.is_finite() || x == y
        })
    {
        warn(99181, format!("Raw {raw_min}..{raw_max} or scaled {a}..{b} loses distinct finite endpoints at REAL precision."));
        return;
    }
    // A negative slope is intentional for some instruments.
    let (lo, hi) = (a.min(b), a.max(b));
    if let Some((min, max)) = db.input_limits(var, &ty) {
        if min < lo || max > hi {
            warn(
                99182,
                format!("Manual input {min}..{max} extends outside nominal scaled {lo}..{hi}. Verify extrapolation and engineering units."),
            );
        }
    }
    if let Some(alarm) = db.alarm_info_of(&var.props, &ty).filter(|x| x.enabled).and_then(|x| x.numeric) {
        let outside = outside_levels(&alarm, lo, hi);
        if !outside.is_empty() {
            warn(
                99183,
                format!(
                    "{} outside nominal scaled {lo}..{hi}. Check engineering units or intentional overrange detection.",
                    outside.join(", ")
                ),
            );
        }
    }
}

fn outside_levels(n: &NumericAlarmInfo, lo: f64, hi: f64) -> Vec<String> {
    let levels = if n.alarm_type == NumericAlarmType::Limit {
        vec![("LoLo", n.lolo), ("Lo", n.lo), ("Hi", n.hi), ("HiHi", n.hihi)]
    } else {
        vec![("Target", n.target)]
    };
    levels.into_iter().filter_map(|(name, v)| v.filter(|x| x.is_finite() && (*x < lo || *x > hi)).map(|x| format!("{name}={x}"))).collect()
}

type Unit = (&'static str, &'static str);
fn unit(s: &str, suffix: bool) -> Option<Unit> {
    // Preserve SI prefix case. Avoid ambiguous single-letter tag suffixes.
    if suffix && s.len() == 1 {
        return None;
    }
    Some(match s {
        "kPa" => ("pressure", "kPa"),
        "Pa" => ("pressure", "Pa"),
        "MPa" => ("pressure", "MPa"),
        "bar" => ("pressure", "bar"),
        "mbar" => ("pressure", "mbar"),
        "psi" => ("pressure", "psi"),
        "degC" | "°C" => ("temperature", "°C"),
        "degF" | "°F" => ("temperature", "°F"),
        "K" => ("temperature", "K"),
        "ms" => ("time", "ms"),
        "s" | "sec" => ("time", "s"),
        "min" if !suffix => ("time", "min"),
        "h" => ("time", "h"),
        "m" => ("length", "m"),
        "mm" => ("length", "mm"),
        "cm" => ("length", "cm"),
        "A" => ("current", "A"),
        "mA" => ("current", "mA"),
        "V" => ("voltage", "V"),
        "mV" => ("voltage", "mV"),
        "W" => ("power", "W"),
        "kW" => ("power", "kW"),
        "MW" => ("power", "MW"),
        "Hz" => ("frequency", "Hz"),
        "kHz" => ("frequency", "kHz"),
        "L" | "l" => ("volume", "L"),
        "m3" | "m³" => ("volume", "m³"),
        "L/min" | "l/min" => ("flow", "L/min"),
        "m3/h" | "m³/h" => ("flow", "m³/h"),
        "kg" => ("mass", "kg"),
        "g" => ("mass", "g"),
        "%" | "pct" => ("ratio", "%"),
        _ => return None,
    })
}
#[derive(Default)]
pub(super) struct Units(BTreeMap<String, (String, Unit)>);
impl Units {
    pub(super) fn register(&mut self, name: &str, ty: &str, desc: Option<&str>) -> Option<String> {
        if !matches!(ty, "INT" | "UINT" | "DINT" | "UDINT" | "Integer" | "REAL") {
            return None;
        }
        let suffix = name.rsplit('.').next()?.rsplit_once('_').and_then(|(_, s)| unit(s, true));
        let text = desc.unwrap_or("").trim();
        let hint = text.strip_suffix(']').and_then(|v| v.rsplit_once('[')).and_then(|(_, s)| unit(s.trim(), false));
        if let (Some((_, x)), Some((_, y))) = (suffix, hint) {
            if x != y {
                return Some(format!("'{name}' suggests {x} but its description ends in [{y}]. Verify the unit before using this value."));
            }
        }
        let u = hint.or(suffix)?;
        self.0.insert(name.to_ascii_lowercase(), (name.into(), u));
        None
    }
    pub(super) fn copies(&self, site: &str, items: &[(String, String)], issues: &mut BTreeSet<(u32, String)>) {
        for (src, dst) in items {
            let (Some((from, a)), Some((to, b))) = (self.0.get(src), self.0.get(dst)) else { continue };
            if a == b {
                continue;
            }
            let (code, reason) =
                if a.0 == b.0 { (99185, "verify unit conversion") } else { (99186, "verify different physical quantities") };
            issues.insert((code, format!("{site}: direct copy from '{from}' [{}] to '{to}' [{}], {reason}.", a.1, b.1)));
        }
    }
}

// Only an entire getter argument is a direct copy. Arithmetic can implement a conversion.
pub(super) fn getter(tokens: &[&str]) -> Option<String> {
    // The executable form can carry a trailing zero on both the getter and write.
    let arg = tokens.strip_suffix(&[",", "0"]).unwrap_or(tokens);
    let path = match arg {
        [path @ .., ".", "getIntValue" | "getFloatValue", "(", ")"] | [path @ .., ".", "getIntValue" | "getFloatValue", "(", "0", ")"] => {
            path
        }
        _ => return None,
    };
    if path.len() % 2 == 0
        || path.iter().enumerate().any(|(i, s)| if i % 2 == 1 { *s != "." } else { !crate::widgets::expr::is_valid_var_path(s) })
    {
        return None;
    }
    Some(path.concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        swx,
        tagdb::{DataScalingSpec, ExtraSettings, InputRangeSpec, NumericAlarmSettings, Settings},
        validator::{
            self, flow,
            synchronization::{Audit, Trace},
            writes,
        },
        vdz_validate,
    };
    fn project() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        db.add_scan_group(9800, "PLC").unwrap();
        (c, db)
    }
    fn add(db: &mut TagDb, name: &str, ty: &str, i: u32, min: f64, max: f64) {
        let cfg = Settings {
            source: Some("External".into()),
            scan_group: Some("PLC".into()),
            address: Some(format!("%MW{}", 10 * i)),
            ..Default::default()
        };
        let extra = ExtraSettings {
            input_range: Some(InputRangeSpec { enabled: true, min: -10., max: 100. }),
            data_scaling: Some(DataScalingSpec { enabled: true, raw_min: 0., raw_max: 1000., scaled_min: min, scaled_max: max }),
            ..Default::default()
        };
        db.add_variable_ext(name, ty, &cfg, &extra).unwrap();
    }
    #[test]
    fn scaled_limits_in_both_reports() {
        let (mut c, mut db) = project();
        add(&mut db, "Fixed", "INT", 1, 20., 20.);
        add(&mut db, "Rounded", "REAL", 2, 16777216., 16777217.);
        add(&mut db, "Pressure_bar", "INT", 3, 0., 100.);
        add(&mut db, "Inverse", "INT", 4, 100., -10.);
        db.add_variable("Sensor_degC", "INT", &Settings { description: Some("Sensor [degF]".into()), ..Default::default() }).unwrap();
        let mut lang = crate::langdb::load(&mut c, 0).unwrap().1.unwrap();
        db.set_numeric_alarm(
            "Pressure_bar",
            &NumericAlarmSettings { message: Some("High".into()), hi: Some(Some(125.)), ..Default::default() },
            &mut lang,
        )
        .unwrap();
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        for code in 99180..=99184 {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1, "code {code}");
            assert_eq!(b.diagnostics.iter().filter(|d| d.rule == "scaling_integrity" && d.code == Some(code)).count(), 1, "code {code}");
        }
    }
    #[test]
    fn deviation_is_relative_to_target() {
        let mut n = NumericAlarmInfo {
            alarm_type: NumericAlarmType::DeviationPercent,
            target: Some(15.),
            major: Some(85.),
            minor: None,
            lo: None,
            lolo: None,
            hi: None,
            hihi: None,
            deadband: 0.,
        };
        assert!(outside_levels(&n, 0., 20.).is_empty());
        n.target = Some(21.);
        assert_eq!(outside_levels(&n, 0., 20.), ["Target=21"]);
    }
    #[test]
    fn direct_copies_only() {
        let (_, mut db) = project();
        for n in ["Flow_bar", "Set_kPa", "Hold_ms", "Other_bar"] {
            db.add_variable(n, "INT", &Default::default()).unwrap();
        }
        let mut a = Audit::configured(&db, None);
        let mut t = Trace::default();
        t.word("Set_kPa", "Flow_bar");
        t.word("Other_bar", "Flow_bar");
        t.script(&flow::live_calls("end:{TagDB.Hold_ms.write(TagDB.Flow_bar.getIntValue(0),0);}", true, &writes::resolver(&db)).unwrap());
        a.trace("Panel", &t, None, false);
        let mut codes = vec![];
        a.report(|c, _| codes.push(c));
        assert_eq!(codes, [99185, 99186]);
        let mut a = Audit::configured(&db, None);
        let mut t = Trace::default();
        t.script(
            &flow::live_calls(
                "Set_kPa.write(Flow_bar.getIntValue()*100); if(false){Hold_ms.write(Flow_bar.getIntValue());}",
                false,
                &writes::resolver(&db),
            )
            .unwrap(),
        );
        a.trace("Conversion", &t, None, false);
        a.report(|_, msg| panic!("{msg}"));
    }
    #[test]
    fn conservative_hints() {
        assert_eq!(getter(&["Line", ".", "Temp_degC", ".", "getFloatValue", "(", ")"]).as_deref(), Some("Line.Temp_degC"));
        assert_eq!(getter(&["Tag", ".", "getFloatValue", "(", "1", ")"]), None);
        assert_eq!(getter(&["Tag", ".", "getFloatValue", "(", ")", ",", "2"]), None);
        let mut units = Units::default();
        for (name, ty, desc) in [
            ("Tank_min", "INT", None),
            ("Alarm_ms", "BOOL", None),
            ("Time_s", "INT", None),
            ("Cycle_ms", "REAL", Some("Timer [ms]")),
            ("Other", "INT", Some("Time [s]")),
        ] {
            assert!(units.register(name, ty, desc).is_none());
        }
        assert_eq!(units.0.len(), 2);
        assert_eq!(unit("°C", false), unit("degC", true));
        assert_ne!(unit("MPa", true), unit("mPa", true));
    }
}
