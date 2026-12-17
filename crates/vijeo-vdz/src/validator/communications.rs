//! Offline communication checks. Quality is a path fact, never a live connection test.
use super::{conflicts::path, java, writes::Resolve};
use crate::{
    actions::{self, Trigger},
    tagdb::{prop, TagDb},
    widgets::action::{Action, Op},
};
use std::collections::{BTreeMap, BTreeSet};
use vijeo_core::TargetConfig;

pub(super) fn external(db: &TagDb, mut name: &str) -> bool {
    loop {
        if let Some(v) = db.find_var(name) {
            return !v.system
                && v.props.iter().any(|p| p.id == prop::SCAN_GROUP || p.id == prop::EXTERNAL && p.int().is_some_and(|x| x != 0));
        }
        let Some((parent, _)) = name.rsplit_once('.') else { return false };
        name = parent
    }
}

#[derive(Default, Clone)]
pub(super) struct Quality {
    known: BTreeMap<String, bool>,
    aliases: BTreeMap<String, (String, bool)>,
}
impl Quality {
    fn test(&self, mut t: &[&str]) -> Option<(String, bool)> {
        let mut positive = true;
        while let ["!", rest @ ..] = t {
            positive = !positive;
            t = rest
        }
        if let [rest @ .., op @ ("==" | "!="), b @ ("true" | "false")] = t {
            positive ^= (*op == "!=") ^ (*b == "false");
            t = rest;
        }
        if let [alias] = t {
            let (tag, polarity) = self.aliases.get(*alias)?;
            return Some((tag.clone(), positive == *polarity));
        }
        let [receiver @ .., ".", "isDataQualityGood", "(", ")"] = t else { return None };
        let key = path(receiver)?;
        // Do not mistake the last receiver of a compound condition for the whole test.
        if key != receiver.join("") {
            return None;
        }
        Some((key, positive))
    }
    pub(super) fn assign(&mut self, name: &str, t: &[&str]) {
        let test = self.test(t);
        self.aliases.remove(name);
        if let Some(pair) = test {
            self.aliases.insert(name.into(), pair);
        }
    }
    pub(super) fn assume(&mut self, t: &[&str], yes: bool) {
        if let Some((tag, polarity)) = self.test(t) {
            self.known.insert(tag, polarity == yes);
        }
    }
    pub(super) fn merge(&mut self, b: &Self) {
        self.known.retain(|k, v| b.known.get(k) == Some(v));
        self.aliases.retain(|k, v| b.aliases.get(k) == Some(v));
    }
    pub(super) fn leave_scope(&mut self, b: Self) {
        self.known = b.known;
        self.aliases.retain(|k, v| b.aliases.get(k) == Some(v));
    }
    pub(super) fn failed(&self, name: &str) -> bool {
        self.known.get(name) == Some(&false)
    }
    pub(super) fn good(&self, name: &str) -> bool {
        self.known.get(name) == Some(&true)
    }
    // Only attribute a reset to a specific heartbeat when unambiguous.
    pub(super) fn good_heartbeat(&self) -> Option<String> {
        let mut matches = self.known.iter().filter(|(name, good)| **good && super::freshness::heartbeat(name));
        let (name, _) = matches.next()?;
        matches.next().is_none().then(|| name.to_ascii_lowercase())
    }
    pub(super) fn access(&self, t: &[&str], method: &str, resolve: &Resolve) -> Option<(u32, String)> {
        let write = access_kind(method)?;
        let tag = path(t)?;
        let base = tag.split('[').next()?;
        if !resolve(base)?.external {
            return None;
        }
        match self.known.get(&tag) {
            Some(true) => None,
            Some(false) => Some((99068, format!("'{tag}.{method}' executes on a failed data quality check. Review fallback behavior."))),
            None => Some((
                if write { 99067 } else { 99066 },
                format!(
                    "External {} '{tag}.{method}' without a recognized isDataQualityGood() guard.",
                    if write { "write" } else { "read" }
                ),
            )),
        }
    }
}

pub(super) fn access_kind(method: &str) -> Option<bool> {
    match method {
        "getIntValue" | "getFloatValue" | "getStringValue" | "getIntValues" | "getFloatValues" | "X" => Some(false),
        "write" | "add" | "XW" | "sendData" => Some(true),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Scan {
    pub(super) equipment: usize,
    pub(super) rate: Option<u32>,
    pub(super) modbus: bool,
    pub(super) unavailable: bool,
}
pub(super) type Groups = BTreeMap<String, Option<Scan>>;
pub(super) fn groups(target: &TargetConfig) -> Groups {
    let mut groups = Groups::new();
    for (equipment, (driver, eq)) in target.drivers.iter().flat_map(|d| d.equipment.iter().map(move |e| (d, e))).enumerate() {
        let protocol = format!("{} {}", driver.driver_id.as_deref().unwrap_or_default(), eq.protocol_id.as_deref().unwrap_or_default())
            .to_ascii_lowercase();
        for sg in &eq.scan_group_details {
            let scan = Scan {
                equipment,
                rate: sg.scan_rate_ms.filter(|x| *x > 0),
                modbus: protocol.contains("modbus"),
                unavailable: protocol.contains("tcp") && eq.ip_address.as_deref().is_some_and(|ip| ip.trim() == "0.0.0.0"),
            };
            let mut add = |key: &str| {
                groups
                    .entry(key.to_ascii_lowercase())
                    .and_modify(|old| {
                        if *old != Some(scan) {
                            *old = None
                        }
                    })
                    .or_insert(Some(scan));
            };
            add(&sg.name);
            if eq.scan_group_details.len() == 1 {
                add(&eq.name);
            }
        }
    }
    groups
}

// Bit intervals within one equipment and one address space. Keep IEC and
// numeric notation separate because driver base-address options vary.
#[derive(Debug, PartialEq)]
pub(super) struct Span {
    pub(super) area: &'static str,
    pub(super) first: u64,
    pub(super) end: u64,
}
pub(super) fn span(address: &str, ty: &str) -> Result<Option<Span>, &'static str> {
    let upper = address.trim().to_ascii_uppercase();
    let (raw, bit) = if let Some((raw, bit)) = upper.split_once(":X").or_else(|| upper.split_once('.')) {
        let Ok(bit) = bit.parse::<u32>() else { return Ok(None) };
        (raw, Some(bit))
    } else {
        (upper.as_str(), None)
    };
    let (area, n, bits) = if let Some(n) = raw.strip_prefix("%MW") {
        ("MW", n, 16)
    } else if let Some(n) = raw.strip_prefix("%IW") {
        ("IW", n, 16)
    } else if let Some(n) = raw.strip_prefix("%MF") {
        ("MF", n, 32)
    } else if let Some(n) = raw.strip_prefix("%MD") {
        ("MD", n, 32)
    } else if let Some(n) = raw.strip_prefix("%M") {
        ("M", n, 1)
    } else if let Some(n) = raw.strip_prefix("%I") {
        ("I", n, 1)
    } else if matches!(raw.len(), 5 | 6) && raw.bytes().all(|x| x.is_ascii_digit()) {
        match &raw[..1] {
            "0" => ("coil", &raw[1..], 1),
            "1" => ("discrete", &raw[1..], 1),
            "3" => ("input", &raw[1..], 16),
            "4" => ("holding", &raw[1..], 16),
            _ => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    let Ok(index) = n.parse::<u32>() else { return Ok(None) };
    let start = u64::from(index) * bits;
    let width = match ty {
        "BOOL" => 1,
        "INT" | "UINT" => 16,
        "DINT" | "UDINT" | "REAL" => 32,
        _ => return Ok(None),
    };
    if let Some(bit) = bit {
        if bits == 1 || u64::from(bit) >= bits {
            return Err("invalid bit selector for the address width");
        }
        if width != 1 {
            return Err("bit selector on a non-BOOL variable");
        }
        let first = start + u64::from(bit);
        return Ok(Some(Span { area, first, end: first + 1 }));
    }
    if bits == 1 && width != 1 {
        return Err("multi-bit type mapped to a single bit");
    }
    if bits == 32 && width == 16 {
        return Err("16-bit type mapped to a double-word address");
    }
    if width == 1 && bits != 1 {
        return Ok(None);
    } // Driver-specific whole-word BOOL mapping.
    Ok(Some(Span { area, first: start, end: start + width }))
}

type Emit<'a> = dyn FnMut(u32, &str, String) + 'a;
fn addresses(db: &TagDb, groups: &Groups, emit: &mut Emit) -> BTreeMap<String, Scan> {
    let mut tags = BTreeMap::new();
    let mut occupied = BTreeMap::new();
    let mut active_alarms = BTreeMap::new();
    let mut missing = BTreeSet::new();
    for v in db.variables("", true, false) {
        if v.source != "External" || v.extra.contains_key("Reference") {
            continue;
        }
        let Some(group) = v.extra.get("ScanGroup") else { continue };
        let Some(Some(scan)) = groups.get(&group.to_ascii_lowercase()) else {
            if !groups.is_empty() && missing.insert(group.clone()) {
                emit(
                    99072,
                    group,
                    format!("Scan group '{group}' cannot be mapped uniquely to a configured equipment item. Check '{}'.", v.name),
                );
            }
            continue;
        };
        tags.insert(v.name.to_ascii_lowercase(), *scan);
        if scan.unavailable && missing.insert(group.clone()) {
            emit(99072, group, format!("TCP equipment for '{group}' has address 0.0.0.0. Verify communication before using '{}'.", v.name));
        }
        if !scan.modbus {
            continue;
        }
        let Some(addr) = v.address.as_deref().map(str::trim).filter(|a| !a.is_empty()) else {
            if super::writes::scalar(&v.data_type).is_some() {
                emit(99072, &v.name, format!("External {} has no device address in '{group}'.", v.data_type))
            }
            continue;
        };
        match span(addr, &v.data_type) {
            Err(reason) => emit(99071, &v.name, format!("{group}: {} at {addr}: {reason}.", v.data_type)),
            Ok(Some(span)) => {
                // Only identical, enabled alarm spans represent duplicate alarm sources.
                if v.extra.get("Alarm").is_some_and(|s| s == "Enabled") {
                    let key = (scan.equipment, span.area, span.first, span.end);
                    if let Some(first) = active_alarms.get(&key) {
                        emit(
                            99074,
                            &v.name,
                            format!(
                                "Enabled alarms '{}' and '{first}' use the same signal at {group} / {addr}. Verify their triggers.",
                                v.name
                            ),
                        );
                        continue;
                    }
                    active_alarms.insert(key, v.name.clone());
                }
                let mut other = BTreeSet::new();
                for bit in span.first..span.end {
                    let first = occupied.entry((scan.equipment, span.area, bit)).or_insert_with(|| v.name.clone());
                    if first != &v.name {
                        other.insert(first.clone());
                    }
                }
                if !other.is_empty() {
                    emit(
                        99070,
                        &v.name,
                        format!(
                            "'{group}' address {addr} overlaps {}. Verify any intentional aliases.",
                            other.into_iter().collect::<Vec<_>>().join(", ")
                        ),
                    );
                }
            }
            _ => {}
        }
    }
    tags
}

fn uses(ops: &[Action], out: &mut BTreeSet<(String, bool)>) {
    for op in ops {
        match &op.op {
            Op::Script { source, compiled } => {
                let built = compiled.trim_start().starts_with("end:");
                let src = if built { compiled } else { source };
                if src.len() > 256 * 1024 {
                    continue;
                }
                let Some(raw) = crate::lint::comparison_tokens(src) else { continue };
                let t = java::normalize(&raw, built);
                for (i, w) in t.windows(3).enumerate() {
                    if w[0] != "." || w[2] != "(" {
                        continue;
                    }
                    if let Some(write) = access_kind(w[1]) {
                        if let Some(receiver) = path(&t[..i]) {
                            out.insert((receiver, write));
                        }
                    }
                }
            }
            Op::Decision { if_true, if_false, cond } => {
                for name in cond.referenced_vars() {
                    out.insert((name, false));
                }
                uses(if_true, out);
                uses(if_false, out);
            }
            Op::WordSet { value, .. } | Op::WordAdd { value, .. } | Op::WordSubtract { value, .. } => {
                out.insert((actions::expr_text(value), false));
            }
            _ => {}
        }
    }
}
fn timing(action: &actions::StoredAction, tags: &BTreeMap<String, Scan>, owner: &str, emit: &mut Emit) {
    let Trigger::Periodic { frequency, .. } = action.trigger else { return };
    if !frequency.is_finite() || frequency <= 0.0 {
        return;
    }
    let ms = (frequency * 1000.0).round() as u32;
    let mut accesses = BTreeSet::new();
    uses(&action.operations, &mut accesses);
    for (name, write) in accesses {
        let key = name.split('[').next().unwrap_or_default().to_ascii_lowercase();
        let Some(scan) = tags.get(&key) else { continue };
        let label = format!("Action #{} ({ms} ms) / {name}", action.index);
        if write && ms < 1000 {
            emit(99073, owner, format!("{label}: rapid external script writes may be coalesced. Verify whether every update must arrive."));
        } else if !write {
            if let Some(rate) = scan.rate.filter(|&r| ms < r) {
                emit(99069, owner, format!("{label}: faster than the configured {rate} ms scan. Consecutive reads may reuse a sample."));
            }
        }
    }
}

pub(super) fn check(
    db: &TagDb,
    target: &TargetConfig,
    streams: &BTreeMap<String, Vec<u8>>,
    performance: &mut super::performance::Audit,
    emit: &mut Emit,
) -> Vec<String> {
    let tags = addresses(db, &groups(target), emit);
    for scan in tags.values() {
        if let Some(ms) = scan.rate {
            performance.scan(scan.equipment, ms);
        }
    }
    for (path, bytes) in streams.iter().filter(|(p, _)| p.ends_with("/ActionsManagerStorage/ActionsManagerStream")) {
        if let Ok(actions) = actions::parse_stream(bytes) {
            for a in actions {
                performance.action(path, &a);
                if !tags.is_empty() {
                    timing(&a, &tags, path, emit)
                }
            }
        }
    }
    super::history::configuration(db, &target.name, streams, &tags, emit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actions::StoredAction,
        swx,
        tagdb::Settings,
        validator::{self, writes},
        vdz_validate,
    };
    use std::path::Path;

    fn quality(src: &str) -> Vec<u32> {
        quality_for(src, false)
    }

    fn quality_for(src: &str, compiled: bool) -> Vec<u32> {
        let mut out = vec![];
        writes::script(
            src,
            compiled,
            &|s| {
                let mut target = writes::scalar("INT")?;
                target.external = matches!(s, "Level" | "Drive.Speed" | "Other" | "Array");
                Some(target)
            },
            &mut |_, _, _, c, _| {
                if c >= 99066 {
                    out.push(c)
                }
            },
        );
        out
    }

    #[test]
    fn compiled_quality_is_specific_to_the_checked_tag_and_comparison() {
        let java = "end:{if(TagDB.Level.getTagDataQuality() == CgpTag.TAG_QUALITY_GOOD){int n=TagDB.Level.getIntValue(0);}}";
        assert!(quality_for(java, true).is_empty());
        for changed in [
            java.replace("==", "!="),
            java.replace("GOOD", "BAD"),
            java.replace("Level.getTag", "Other.getTag"),
            java.replace("CgpTag", "Other"),
        ] {
            assert!(quality_for(&changed, true).contains(&99066), "{changed}");
        }
    }

    #[test]
    fn grouped_guards_and_fallback_paths() {
        for s in [
            "if((Level.isDataQualityGood() && Other.isDataQualityGood())) Other.write(Level.getIntValue());",
            "if(!(Level.isDataQualityGood() && Other.isDataQualityGood()))return; Other.write(Level.getIntValue());",
            "if((!Level.isDataQualityGood() || !Other.isDataQualityGood()))return; Other.write(Level.getIntValue());",
            "if((Level.isDataQualityGood() && Other.isDataQualityGood()) && Level.getIntValue()>0) Other.write(1);",
        ] {
            assert!(quality(s).is_empty(), "{s}")
        }
        assert_eq!(
            quality("if((Level.isDataQualityGood()||Other.isDataQualityGood())) Other.write(Level.getIntValue());"),
            [99187, 99067, 99066]
        );
        assert_eq!(quality("if(!(Level.isDataQualityGood())) Local.write(Level.getIntValue());"), [99188, 99068]);
    }
    #[test]
    fn quality_paths() {
        assert_eq!(quality("int x=Level.getIntValue(); Level.write(x);"), [99066, 99067]);
        assert_eq!(quality("if(Level.isDataQualityGood()){Level.write(1);}else{Level.write(0);}"), [99068]);
        assert_eq!(quality("if(Level.isDataQualityGood()) Other.write(1);"), [99067]);
        assert_eq!(quality("if(!Level.isDataQualityGood()) return; Level.add(1);"), Vec::<u32>::new());
        assert!(
            quality("boolean ok=Drive.Speed.isDataQualityGood(); if(ok && Drive.Speed.getIntValue()>0){Drive.Speed.write(2);}").is_empty()
        );
        assert_eq!(quality("if(Level.isDataQualityGood()) { Local.write(Level.getIntValue()); } Level.write(1);"), [99067]);
        assert_eq!(quality("if(Array[0].isDataQualityGood()) Array[1].write(1);"), [99067]);
        assert!(quality(
            r#"String s="Level.write(1);"; // Level.getIntValue()
            Local.write(1);"#
        )
        .is_empty());
    }

    #[test]
    fn modbus_address_ranges() {
        assert_eq!(span("%MW610:X3", "BOOL").unwrap().unwrap(), Span { area: "MW", first: 9763, end: 9764 });
        assert!(span("%MW610:X16", "BOOL").is_err());
        assert!(span("%M610", "REAL").is_err());
        assert!(span("00001", "DINT").is_err());
        assert!(span("Motor.Current", "REAL").unwrap().is_none());
        let a = span("40001", "REAL").unwrap().unwrap();
        let b = span("40002.7", "BOOL").unwrap().unwrap();
        assert!(a.area == b.area && b.first < a.end);
        assert_ne!(a.area, span("30001", "INT").unwrap().unwrap().area);
    }

    fn seed() -> (swx::Cfb, TagDb) {
        let mut c = swx::open_vdz(&Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/seed_project.vdz")).unwrap();
        let mut db =
            TagDb::parse(swx::stream(&mut c, "/Services/TagDatabase").unwrap(), swx::stream(&mut c, "/Services/NameServer").unwrap())
                .unwrap();
        db.select(0).unwrap();
        for (n, g) in ["FastA", "SlowA", "FastB"].iter().enumerate() {
            db.add_scan_group(9800 + n as u32, g).unwrap();
        }
        for (name, ty, group, addr) in [
            ("Level", "DINT", "FastA", "%MW10"),
            ("Flag", "BOOL", "SlowA", "%MW11:X4"),
            ("Separate", "INT", "FastB", "%MW10"),
            ("Bad", "INT", "FastB", "%M50"),
        ] {
            db.add_variable(
                name,
                ty,
                &Settings {
                    source: Some("External".into()),
                    scan_group: Some(group.into()),
                    address: Some(addr.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        swx::write_stream(&mut c, "/Services/TagDatabase", &db.b).unwrap();
        swx::write_stream(&mut c, "/Services/NameServer", &db.ns).unwrap();
        (c, db)
    }
    #[test]
    fn shared_signal_requires_two_enabled_alarms() {
        let (mut c, mut db) = seed();
        let mut lang = crate::langdb::load(&mut c, 0).unwrap().1.unwrap();
        let groups = Groups::from([("slowa".into(), Some(Scan { equipment: 1, rate: Some(1000), modbus: true, unavailable: false }))]);
        db.add_variable(
            "OtherFlag",
            "BOOL",
            &Settings {
                source: Some("External".into()),
                scan_group: Some("SlowA".into()),
                address: Some("%MW11:X4".into()),
                ..Default::default()
            },
        )
        .unwrap();
        for (name, expected) in [("Flag", 99070), ("OtherFlag", 99074)] {
            db.set_alarm(name, &crate::tagdb::AlarmSettings { message: Some(name.to_string()), ..Default::default() }, &mut lang).unwrap();
            let mut out = vec![];
            addresses(&db, &groups, &mut |c, _, _| {
                if matches!(c, 99070 | 99074) {
                    out.push(c)
                }
            });
            assert_eq!(out, [expected]);
        }
    }

    fn periodic() -> StoredAction {
        StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Periodic { frequency: 0.25, scheduling: "Normal".into() },
            interlock: None,
            description: None,
            operations: vec![Action::new(
                Op::Script {
                    source: "Level.write(Flag.getIntValue());".into(),
                    compiled: "end:{TagDB.Level.write(TagDB.Flag.getIntValue(0));}".into(),
                },
                1,
            )],
            interlock_expr: None,
            trigger_expr: None,
            description_null: true,
            description_raw: None,
            group_name_null: false,
        }
    }

    #[test]
    fn equipment_scoping_and_cadence() {
        let (_, db) = seed();
        let group = |equipment, ms| Some(Scan { equipment, rate: Some(ms), modbus: true, unavailable: false });
        let groups = Groups::from([("fasta".into(), group(1, 50)), ("slowa".into(), group(1, 1000)), ("fastb".into(), group(2, 50))]);
        let mut out = vec![];
        let tags = addresses(&db, &groups, &mut |c, _, _| out.push(c));
        out.sort();
        assert_eq!(out, [99070, 99071]);
        out.clear();
        let mut a = periodic();
        timing(&a, &tags, "Actions", &mut |c, _, _| out.push(c));
        out.sort();
        assert_eq!(out, [99069, 99073]);
        a.trigger = Trigger::Periodic { frequency: 1.0, scheduling: "Normal".into() };
        timing(&a, &tags, "Actions", &mut |_, _, m| panic!("{m}"));
    }

    #[test]
    fn serialized_script_checked_once_per_access_in_both_validators() {
        let (mut c, db) = seed();
        let ctx = crate::lint::Context::from_tagdb(&db);
        let issues = crate::lint::lint("Level.write(Flag.getIntValue());", &ctx);
        assert!(issues.iter().any(|i| i.message.contains("99066")));
        assert!(issues.iter().any(|i| i.message.contains("99067")));
        let component = swx::all_streams(&mut c)
            .into_iter()
            .find_map(|(p, _)| p.replace('\\', "/").split_once("/WindowList/BasePanelsList/").map(|(s, _)| s.to_owned()))
            .unwrap();
        let dir = format!("{component}/ActionsManagerStorage");
        c.create_storage_all(&dir).unwrap();
        swx::write_stream(&mut c, &format!("{dir}/ActionsManagerStream"), &actions::write_stream(&[periodic()], 2).unwrap()).unwrap();
        let a = validator::collect_cfb(&mut c, None, None).unwrap();
        let b = vdz_validate::validate_cfb(&mut c, None, &Default::default()).unwrap();
        assert_eq!(a.diagnostics.iter().filter(|d| d.code == 99187).count(), 1);
        assert_eq!(b.diagnostics.iter().filter(|d| d.rule == "quality_propagation" && d.code == Some(99187)).count(), 1);
        assert!(issues.iter().any(|i| i.message.contains("99187")));
        for code in [99066, 99067] {
            assert_eq!(a.diagnostics.iter().filter(|d| d.code == code).count(), 1);
            assert_eq!(b.diagnostics.iter().filter(|d| d.code == Some(code) && d.rule == "communication_integrity").count(), 1);
        }
    }
}
