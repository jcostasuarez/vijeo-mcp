//! Keep the commissioned startup allowlist in step with static ETH1 edits.
//! Never infer permission from the runtime IP or populate a blank commissioning lock.
use super::{parse_stream_with_header, strip_tag_links, write_stream_with_header, StoredAction, Trigger};
use crate::widgets::action::Op;
use vijeo_core::{ConfigChange, TargetConfig, VijeoError, VijeoResult};

const NAME: &str = "BloqueoComandosPorIP";
const SOURCE: &str = r#"Demo_IP_OK.write(0);Demo_PLC_ComOK.write(0);Demo_Vida_Ant.write(0);Demo_Vida_Cnt.write(0);
String permitida="@";if(permitida.length()>0&&permitida.equals(Sys.getInfoString(IP_ADDRESS_1))){Demo_IP_OK.write(1);}"#;
const JAVA: &str = r#"end:{TagDB.Demo_IP_OK.write(0);TagDB.Demo_PLC_ComOK.write(0);TagDB.Demo_Vida_Ant.write(0);TagDB.Demo_Vida_Cnt.write(0);
String permitida="@";if(permitida.length()>0&&permitida.equals(CgpSystem.getInfoString(CgpSystemConst.IP_ADDRESS_1))){TagDB.Demo_IP_OK.write(1);}}"#;

fn literal<'a>(text: &'a str, template: &str) -> Result<&'a str, String> {
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let (left, rest) = text.split_once('"').ok_or("missing IP literal")?;
    let (ip, right) = rest.split_once('"').ok_or("unterminated IP literal")?;
    let (prefix, suffix) = template.split_once("\"@\"").unwrap();
    if compact(left) != compact(prefix) || compact(right) != compact(suffix) {
        return Err("custom or unrecognized IP policy".into());
    }
    if !ip.is_empty() && ip.parse::<std::net::Ipv4Addr>().is_err() {
        return Err("invalid static IP literal".into());
    }
    Ok(ip)
}

pub(crate) fn check(actions: &[StoredAction], current: Option<&str>) -> Result<Option<usize>, String> {
    let mut guards = actions.iter().enumerate().filter(|(_, a)| a.description.as_deref() == Some(NAME));
    let Some((i, a)) = guards.next() else { return Ok(None) };
    if guards.next().is_some()
        || a.interlock.is_some()
        || !matches!(&a.trigger,Trigger::Event{event} if event=="OnStartup")
        || a.operations.len() != 1
    {
        return Err("expected one unconditional OnStartup action with one script".into());
    }
    let Op::Script { source, compiled } = &a.operations[0].op else { return Err("expected a script".into()) };
    let clean = strip_tag_links(source);
    // Require the same simple tag prefix throughout both representations.
    let prefix = clean
        .trim_start()
        .split_once("_IP_OK")
        .map(|(p, _)| p)
        .filter(|p| p.starts_with(|c: char| c.is_ascii_alphabetic()) && p.bytes().all(|c| c.is_ascii_alphanumeric()))
        .ok_or("invalid IP guard prefix")?;
    let source_template = SOURCE.replace("Demo_", &format!("{prefix}_"));
    let java_template = JAVA.replace("Demo_", &format!("{prefix}_"));
    let ip = literal(&clean, &source_template)?;
    // Designer also emits an explicit zero timeout on each TagDB write.
    let java_ip = literal(compiled, &java_template).or_else(|_| {
        let explicit = java_template.replace(".write(0)", ".write(0,0)").replace(".write(1)", ".write(1,0)");
        literal(compiled, &explicit)
    })?;
    if java_ip != ip {
        return Err("source and compiled IP differ".into());
    }
    if ip.is_empty() {
        return Ok(None);
    }
    if Some(ip) != current {
        return Err(format!("authorized IP {ip} differs from ETH1 {}", current.unwrap_or("(unset)")));
    }
    Ok(Some(i))
}

pub(crate) fn plan(
    c: &mut crate::swx::Cfb,
    before: &TargetConfig,
    after: &TargetConfig,
    writes: &mut Vec<(String, Vec<u8>)>,
    changes: &mut Vec<ConfigChange>,
) -> VijeoResult<()> {
    let dir = super::find_graphics_component_in_cfb(c, &before.storage);
    let path = format!("{dir}/ActionsManagerStorage/ActionsManagerStream");
    if !c.is_stream(&path) {
        return Ok(());
    }
    let err = |msg: String| VijeoError::Refused(format!("{NAME}: {msg}. No IP change applied."));
    let raw = crate::swx::stream(c, &path).ok_or_else(|| err("unreadable action stream".into()))?;
    let (header, mut actions) = parse_stream_with_header(&raw).map_err(&err)?;
    let old = before.download.ip_address.as_deref();
    let Some(i) = check(&actions, old).map_err(&err)? else { return Ok(()) };
    let new = after.download.ip_address.as_deref().ok_or_else(|| err("missing ETH1 address".into()))?;
    if after.drivers.iter().flat_map(|d| &d.equipment).any(|e| e.ip_address.as_deref() == Some(new)) {
        return Err(err(format!("ETH1 {new} conflicts with a PLC/equipment IP")));
    }
    if old == Some(new) {
        return Ok(());
    }
    if write_stream_with_header(&actions, &header).map_err(&err)? != raw {
        return Err(err("cannot preserve native actions".into()));
    }
    let Op::Script { source, compiled } = &mut actions[i].operations[0].op else { unreachable!() };
    let from = format!("\"{}\"", old.unwrap());
    let to = format!("\"{new}\"");
    *source = source.replacen(&from, &to, 1);
    *compiled = compiled.replacen(&from, &to, 1);
    let bytes = write_stream_with_header(&actions, &header).map_err(&err)?;
    let (_, verified) = parse_stream_with_header(&bytes).map_err(&err)?;
    if check(&verified, Some(new)).map_err(&err)? != Some(i) {
        return Err(err("failed IP verification".into()));
    }
    writes.push((path, bytes));
    changes.push(ConfigChange {
        item: NAME.into(),
        field: "permitida".into(),
        before: before.download.ip_address.clone(),
        after: new.into(),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn guard(ip: &str, compiled: &str) -> StoredAction {
        StoredAction {
            index: 1,
            trigger_id: 1,
            publish_to: 1,
            trigger: Trigger::Event { event: "OnStartup".into() },
            description: Some(NAME.into()),
            interlock: None,
            interlock_expr: None,
            trigger_expr: None,
            description_null: false,
            description_raw: None,
            group_name_null: false,
            operations: vec![crate::widgets::action::Action {
                version: 7,
                reserved: 0,
                internal_id: 1,
                op: Op::Script {
                    source: SOURCE.replace('@', ip).replace("Demo_IP_OK", "{T,2:1.5044,Demo_IP_OK}"),
                    compiled: compiled.into(),
                },
            }],
        }
    }
    #[test]
    fn static_policy_and_native_timeout_variant() {
        let ip = "192.0.2.112";
        let java = JAVA.replace('@', ip);
        for body in [java.clone(), java.replace(".write(0)", ".write(0,0)").replace(".write(1)", ".write(1,0)")] {
            assert_eq!(check(&[guard(ip, &body)], Some(ip)), Ok(Some(0)));
        }
        assert_eq!(check(&[guard("", &JAVA.replace('@', ""))], Some(ip)), Ok(None));
        assert_eq!(check(&[], Some(ip)), Ok(None));
        assert!(check(&[guard(ip, &java.replace("Demo_", "Other_"))], Some(ip)).is_err());
        let mut alternate = guard(ip, &java.replace("Demo_", "Unit7_"));
        if let Op::Script { source, .. } = &mut alternate.operations[0].op {
            *source = source.replace("Demo_", "Unit7_");
        }
        assert_eq!(check(&[alternate], Some(ip)), Ok(Some(0)));
    }
    #[test]
    fn reject_drift_or_custom_policy() {
        let ip = "192.0.2.112";
        let java = JAVA.replace('@', ip);
        assert!(check(&[guard(ip, &java)], Some("192.0.2.111")).is_err());
        assert!(check(&[guard(ip, &JAVA.replace('@', ""))], Some(ip)).is_err());
        assert!(check(&[guard(ip, &java.replace("IP_ADDRESS_1", "IP_ADDRESS_2"))], Some(ip)).is_err());
        assert!(check(&[guard(ip, &java), guard(ip, &java)], Some(ip)).is_err());
        assert!(check(&[guard(ip, &java.replace("write(0)", "write(1)"))], Some(ip)).is_err());
    }
}
