//! Lectura/edición de propiedades de target (PrimaryTarget\\Document), redes ETH1/ETH2 y configuración de drivers/equipos.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vijeo_core::{
    format_suggestions, ConfigChange, DownloadChanges, EquipmentChanges, TargetConfig, TargetConfigChanges, TargetDownload, VijeoError, VijeoResult,
};

use super::{io_path, lp_at, parse_name_server, settings, stream, target_names, u16_at, u32_at, utf16, write_stream, Cfb};

/// `u32 versión + u32 bytes + UTF-16`.
pub(super) fn versioned_text(b: &[u8]) -> Option<String> {
    let len = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let s = utf16(b.get(8..8 + len)?)?;
    Some(s.trim_end_matches('\0').to_owned())
}

/// Cadenas `CString` de MFC (`FF FE FF` + longitud en caracteres + UTF-16) con la posición donde terminan.
pub(super) fn mfc_strings(b: &[u8]) -> Vec<(String, usize)> {
    mfc_spans(b).into_iter().map(|(s, _, end)| (s, end)).collect()
}

/// Como [`mfc_strings`], con la posición donde empieza cada una (el `FF FE FF`).
pub(super) fn mfc_spans(b: &[u8]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        if b[i..i + 3] != [0xFF, 0xFE, 0xFF] {
            i += 1;
            continue;
        }
        let (len, start) = match b[i + 3] {
            0xFF => match b.get(i + 4..i + 6).map(|x| u16::from_le_bytes([x[0], x[1]])) {
                Some(0xFFFF) => match b.get(i + 6..i + 10) {
                    Some(x) => (u32::from_le_bytes(x.try_into().unwrap()) as usize, i + 10),
                    None => break,
                },
                Some(n) => (n as usize, i + 6),
                None => break,
            },
            n => (n as usize, i + 4),
        };
        match b.get(start..start + 2 * len).and_then(utf16) {
            Some(s) => {
                out.push((s, i, start + 2 * len));
                i = start + 2 * len;
            }
            None => i += 3,
        }
    }
    out
}

/// `CString` de MFC: `FF FE FF`, la longitud en caracteres (`u8`, o `FF` + `u16`, o `FF FF FF` + `u32`) y UTF-16.
pub(super) fn mfc_encode(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out = vec![0xFF, 0xFE, 0xFF];
    match units.len() {
        n if n < 0xFF => out.push(n as u8),
        n if n < 0xFFFF => {
            out.push(0xFF);
            out.extend((n as u16).to_le_bytes());
        }
        n => {
            out.extend([0xFF, 0xFF, 0xFF]);
            out.extend((n as u32).to_le_bytes());
        }
    }
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    out
}

pub(super) fn is_ipv4(s: &str) -> bool {
    s.parse::<std::net::Ipv4Addr>().is_ok()
}

fn is_image(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    [".jpg", ".jpeg", ".bmp", ".png", ".gif"].iter().any(|e| l.ends_with(e))
}

/// Propiedades del target. Orden verificado en GTO/STO/GTU: familia, descripción, modelo, IP, máscara,
/// puerta de enlace, ruta de descarga, puerto serie (seguido del baud rate en un `u32`). La resolución
/// son dos `u16` (ancho, alto) 6 bytes después de la puerta de enlace (verificado en 20 proyectos:
/// 320x240, 800x600, 1024x768, 1280x800).
pub(super) struct TargetProps {
    pub(super) family: Option<String>,
    pub(super) description: Option<String>,
    pub(super) model: Option<String>,
    pub(super) resolution: Option<String>,
    pub(super) download: TargetDownload,
    pub(super) splash_file: Option<String>,
    pub(super) other_values: Vec<String>,
}

/// Las 8 primeras cadenas del `Document` son las propiedades de posición conocida ([`TargetProps`]). Los
/// iPC guardan la familia con su nombre comercial (`iPC Series`) en vez de `Target_*`: ahí se reconocen por
/// el código del modelo (`Model_IPC_RACK_RSO`, o `TARGET_HMI_P6` en el Harmony P6; verificado con --probe-models).
pub(super) fn is_labelled<'a>(texts: impl IntoIterator<Item = &'a String>) -> bool {
    let t: Vec<&String> = texts.into_iter().take(8).collect();
    let model_code = |s: &str| ["model_", "target_"].iter().any(|p| s.to_ascii_lowercase().starts_with(p));
    t.len() == 8
        && (t[0].starts_with("Target_") || (!t[0].is_empty() && model_code(t[2])))
        && t[3..6].iter().all(|s| s.is_empty() || is_ipv4(s))
}

pub(super) fn target_props(doc: &[u8]) -> TargetProps {
    let strings = mfc_strings(doc);
    let s = |i: usize| strings.get(i).map(|(v, _)| v.clone()).filter(|v| !v.is_empty());
    let labelled = is_labelled(strings.iter().map(|(s, _)| s));
    let mut props =
        TargetProps { family: None, description: None, model: None, resolution: None, download: TargetDownload::default(), splash_file: None, other_values: Vec::new() };
    let mut rest = 0;
    if labelled {
        let baud = doc.get(strings[7].1..strings[7].1 + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).filter(|b| (300..=1_000_000).contains(b));
        let at = strings[5].1 + 6;
        props.resolution = doc
            .get(at..at + 4)
            .map(|x| (u16::from_le_bytes([x[0], x[1]]), u16::from_le_bytes([x[2], x[3]])))
            .filter(|(w, h)| (1..=8192).contains(w) && (1..=8192).contains(h))
            .map(|(w, h)| format!("{w}x{h}"));
        props.family = s(0);
        props.description = s(1);
        props.model = s(2);
        props.download = TargetDownload { ip_address: s(3), subnet_mask: s(4), default_gateway: s(5), path: s(6), serial_port: s(7), baud_rate: baud };
        rest = 8;
    }
    for (v, _) in &strings[rest.min(strings.len())..] {
        if v.is_empty() {
            continue;
        }
        if props.splash_file.is_none() && is_image(v) {
            props.splash_file = Some(v.clone());
        } else {
            props.other_values.push(v.clone());
        }
    }
    props
}

/// `[4]T:0:172.20.10.167:502:255:0:...` → (IP, puerto, unit id si es Modbus TCP).
pub(super) fn equipment_address(address: &str, protocol: Option<&str>) -> (Option<String>, Option<u16>, Option<u8>) {
    let body = address.split_once(']').map(|(_, r)| r).unwrap_or(address);
    let fields: Vec<&str> = body.split(':').map(str::trim).collect();
    let Some(ip_at) = fields.iter().position(|f| is_ipv4(f)) else { return (None, None, None) };
    let port = fields.get(ip_at + 1).and_then(|p| p.parse().ok());
    let unit = port.and(is_modbus_tcp(protocol).then(|| fields.get(ip_at + 2).and_then(|u| u.parse().ok())).flatten());
    (Some(fields[ip_at].to_owned()), port, unit)
}

fn is_modbus_tcp(protocol: Option<&str>) -> bool {
    protocol.is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p.contains("modbus") && p.contains("tcp")
    })
}

/// `address` con otra IP y, sólo en Modbus TCP, otro puerto o unit ID (los dos campos que siguen a la IP).
/// Los demás campos se dejan como están.
pub(super) fn edit_equipment_address(address: &str, modbus_tcp: bool, ip: Option<&str>, port: Option<u16>, unit: Option<u8>) -> Result<String, String> {
    let (prefix, body) = match address.split_once(']') {
        Some((p, rest)) => (&address[..p.len() + 1], rest),
        None => ("", address),
    };
    let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
    let ip_at = fields.iter().position(|f| is_ipv4(f.trim())).ok_or("la configuración del equipo no tiene ninguna IPv4")?;
    if (port.is_some() || unit.is_some()) && !modbus_tcp {
        return Err("port y unit_id sólo se pueden cambiar en equipos Modbus TCP".into());
    }
    let mut set = |at: usize, what: &str, value: String, ok: fn(&str) -> bool| match fields.get_mut(at) {
        Some(f) if ok(f.trim()) => {
            *f = value;
            Ok(())
        }
        _ => Err(format!("la configuración del equipo no tiene {what} detrás de la IP: {address}")),
    };
    if let Some(ip) = ip {
        set(ip_at, "IP", ip.to_owned(), |_| true)?;
    }
    if let Some(p) = port {
        set(ip_at + 1, "puerto", p.to_string(), |f| f.parse::<u16>().is_ok())?;
    }
    if let Some(u) = unit {
        set(ip_at + 2, "unit ID", u.to_string(), |f| f.parse::<u8>().is_ok())?;
    }
    Ok(format!("{prefix}{}", fields.join(":")))
}

/// `ProtocolConfig` con otra cadena: se conservan la versión y lo que sigue a la cadena (modo IEC, segunda
/// cadena y contador, inventario §12.8), y la cadena sigue terminada en 0 si lo estaba.
pub(super) fn with_protocol_text(b: &[u8], text: &str) -> Option<Vec<u8>> {
    let len = u32_at(b, 4)? as usize;
    let old = b.get(8..8 + len)?;
    let nul = old.ends_with(&[0, 0]);
    let body: Vec<u8> = text.encode_utf16().chain(nul.then_some(0)).flat_map(u16::to_le_bytes).collect();
    let mut out = b[..4].to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out.extend_from_slice(&b[8 + len..]);
    Some(out)
}

/// IPv4 en su forma canónica; con `mask`, además una máscara de bits contiguos.
pub(super) fn parse_ipv4(field: &str, value: &str, mask: bool) -> VijeoResult<String> {
    let ip: std::net::Ipv4Addr = value.trim().parse().map_err(|_| VijeoError::invalid(field, format!("«{value}» no es una dirección IPv4")))?;
    let bits = u32::from(ip);
    if mask && bits.leading_ones() + bits.trailing_zeros() != 32 {
        return Err(VijeoError::invalid(field, format!("«{value}» no es una máscara de subred")));
    }
    Ok(ip.to_string())
}

/// Posición de la red del target en el `Document`: las primeras tres IPv4 seguidas (IP, puerta de enlace,
/// máscara) detrás de las propiedades conocidas, sin etiquetar y fuera del XML (cadenas 21-23 en el ejemplo
/// Modbus y en SET03). Vijeo valida contra ella la puerta de enlace de descarga: fuera de su red da
/// `1126 [Subnet Mask] is invalid` y `[Default Gateway] is invalid` (verificado: en SET03, un GTU con
/// 192.168.1.125/255.255.0.0, la puerta 10.0.0.1 falla y 192.168.1.1 no). En el STO del ejemplo, de una sola
/// Ethernet, repite la IP de descarga.
pub(super) fn second_network_at(spans: &[(String, usize, usize)]) -> Option<usize> {
    (8..spans.len().saturating_sub(2)).find(|&k| spans[k].0 != "0.0.0.0" && (k..k + 3).all(|j| is_ipv4(&spans[j].0)))
}

pub(super) fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
    let n = |s: &str| s.parse::<std::net::Ipv4Addr>().map(u32::from).ok();
    matches!((n(a), n(b), n(mask)), (Some(a), Some(b), Some(m)) if a & m == b & m)
}

/// Configuración actual de ETH2 (segunda red del `Document`, en modelos con `dual_ethernet`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eth2Config {
    pub ip_address: String,
    pub default_gateway: String,
    pub subnet_mask: String,
}

/// Cambios en la segunda Ethernet (ETH2) de modelos dual-Ethernet (HMIG2U, HMIG3U, HMIG3X).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eth2Changes {
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub subnet_mask: Option<String>,
    #[serde(default)]
    pub default_gateway: Option<String>,
}

/// Cambios en propiedades del target (`PrimaryTarget\Document` y renombrado en `NameServer`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPropsChanges {
    /// Descripción del target (cadena índice 1 de `PrimaryTarget\Document`).
    #[serde(default)]
    pub description: Option<String>,
    /// Ruta de descarga (cadena índice 6, p. ej. `E:\` o `G:\`).
    #[serde(default)]
    pub download_path: Option<String>,
    /// Puerto serie de descarga (cadena índice 7, p. ej. `COM1`).
    #[serde(default)]
    pub serial_port: Option<String>,
    /// Velocidad de descarga serie (`u32` tras la cadena 7; 300..=1_000_000).
    #[serde(default)]
    pub baud_rate: Option<u32>,
    /// Nuevo nombre del target (reescribe su entrada en el nodo 0 de `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
}

/// Cambios en `DriverConfig` (`Clave=Valor\r\n` UTF-16) de un driver: `Some(v)` fija/añade, `None` quita la clave.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverConfigChanges {
    pub driver: String,
    pub settings: BTreeMap<String, Option<String>>,
}

/// Cambios extendidos en `ProtocolConfig` de un equipo (Modbus TCP extendido, modo IEC y equipos serie).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtendedEquipmentChanges {
    pub name: String,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Transporte Modbus TCP: `"T"` / `"TCP"` o `"U"` / `"UDP"` (campo 0 de `[4]T:0:...`).
    #[serde(default)]
    pub transport: Option<String>,
    /// IP secundaria Modbus TCP (campos 5 y 6 de `[4]T:0:<ip>:<port>:<unit>:<en>:<sec_ip>:...`); `"0.0.0.0"` la desactiva.
    #[serde(default)]
    pub secondary_ip: Option<String>,
    /// Longitud máxima de trama Modbus TCP (campo 7, p. ej. 120).
    #[serde(default)]
    pub frame_length: Option<u16>,
    /// Sintaxis IEC en la cadena de Modbus TCP (campo 8: `1`/`0`).
    #[serde(default)]
    pub uses_iec_syntax: Option<bool>,
    /// Orden de palabras Modbus TCP (campo 9: p. ej. 4 ó 6).
    #[serde(default)]
    pub word_order: Option<u8>,
    /// Orden de bytes Modbus TCP (campo 10: p. ej. 3).
    #[serde(default)]
    pub byte_order: Option<u8>,
    /// Modo de direccionamiento IEC en la cola binaria de `ProtocolConfig` (`u32` = `modo + 3`, inventario §12.8).
    #[serde(default)]
    pub iec_address_mode: Option<i32>,
    /// Dirección de esclavo para equipos serie (`[N]S:<slave>:...`, p. ej. Modbus RTU).
    #[serde(default)]
    pub slave_address: Option<u8>,
}

/// Petición extendida de edición de configuración de un target (para Wave 2).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExtendedTargetChanges {
    #[serde(default)]
    pub download: Option<DownloadChanges>,
    #[serde(default)]
    pub eth2: Option<Eth2Changes>,
    #[serde(default)]
    pub props: Option<TargetPropsChanges>,
    #[serde(default)]
    pub drivers: Vec<DriverConfigChanges>,
    #[serde(default)]
    pub equipment: Vec<ExtendedEquipmentChanges>,
}

fn is_valid_nonzero_mask(s: &str) -> bool {
    let Ok(ip) = s.parse::<std::net::Ipv4Addr>() else { return false };
    let bits = u32::from(ip);
    bits != 0 && bits.leading_ones() + bits.trailing_zeros() == 32
}

/// Posición de la terna de red secundaria (ETH2) en `PrimaryTarget\Document`, también cuando su IP aún es `0.0.0.0`
/// (en targets recién creados: `0.0.0.0 / 0.0.0.0 / 255.255.0.0`, inventario §12.12).
fn eth2_network_at(spans: &[(String, usize, usize)]) -> Option<usize> {
    second_network_at(spans).or_else(|| {
        (8..spans.len().saturating_sub(2))
            .find(|&k| is_ipv4(&spans[k].0) && is_ipv4(&spans[k + 1].0) && is_valid_nonzero_mask(&spans[k + 2].0))
    })
}

/// Lee la configuración ETH2 (IP, puerta de enlace, máscara) del `Document` de un target.
pub fn read_eth2(c: &mut Cfb, storage: &str) -> Option<Eth2Config> {
    let doc = stream(c, &format!("/Targets/{storage}/PrimaryTarget/Document"))?;
    let spans = mfc_spans(&doc);
    if !is_labelled(spans.iter().map(|(s, ..)| s)) {
        return None;
    }
    let k = eth2_network_at(&spans)?;
    Some(Eth2Config { ip_address: spans[k].0.clone(), default_gateway: spans[k + 1].0.clone(), subnet_mask: spans[k + 2].0.clone() })
}

/// Edita las claves `Clave=Valor\r\n` de un stream `DriverConfig` conservando la versión, el orden de las claves
/// existentes y la cola binaria (`with_protocol_text`). `Some(v)` fija o añade; `None` elimina la clave.
pub fn edit_driver_config(raw: &[u8], updates: &BTreeMap<String, Option<String>>) -> Result<(Vec<u8>, Vec<ConfigChange>), String> {
    if updates.is_empty() {
        return Err("no se indicó ninguna clave para DriverConfig".into());
    }
    let text = versioned_text(raw).ok_or_else(|| "no se reconoce el formato de DriverConfig".to_owned())?;
    for (k, v) in updates {
        let kt = k.trim();
        if kt.is_empty() || kt.contains(['=', '\r', '\n']) {
            return Err(format!("clave de DriverConfig no válida: «{k}»"));
        }
        if let Some(val) = v {
            if val.contains(['\r', '\n']) {
                return Err(format!("valor de DriverConfig «{kt}» no puede contener saltos de línea"));
            }
        }
    }
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let kt = k.trim();
            if !kt.is_empty() {
                lines.push((kt.to_owned(), v.trim().to_owned()));
            }
        }
    }
    let mut changes = Vec::new();
    for (k, val) in updates {
        let kt = k.trim();
        let pos = lines.iter().position(|(ek, _)| ek.eq_ignore_ascii_case(kt));
        match (pos, val) {
            (Some(i), Some(new_v)) => {
                let new_v = new_v.trim().to_owned();
                if lines[i].1 != new_v {
                    let key = lines[i].0.clone();
                    let before = lines[i].1.clone();
                    lines[i].1 = new_v.clone();
                    changes.push(ConfigChange { item: "driver".into(), field: key, before: Some(before), after: new_v });
                }
            }
            (None, Some(new_v)) => {
                let new_v = new_v.trim().to_owned();
                lines.push((kt.to_owned(), new_v.clone()));
                changes.push(ConfigChange { item: "driver".into(), field: kt.to_owned(), before: None, after: new_v });
            }
            (Some(i), None) => {
                let (key, before) = lines.remove(i);
                changes.push(ConfigChange { item: "driver".into(), field: key, before: Some(before), after: String::new() });
            }
            (None, None) => {}
        }
    }
    if changes.is_empty() {
        return Ok((raw.to_vec(), changes));
    }
    let mut rebuilt = String::new();
    for (k, v) in &lines {
        rebuilt.push_str(k);
        rebuilt.push('=');
        rebuilt.push_str(v);
        rebuilt.push_str("\r\n");
    }
    let bytes = with_protocol_text(raw, &rebuilt).ok_or_else(|| "no se pudo reescribir DriverConfig".to_owned())?;
    Ok((bytes, changes))
}

fn is_serial_protocol(address: &str, protocol: Option<&str>) -> bool {
    let body = address.split_once(']').map(|(_, r)| r).unwrap_or(address);
    if body.starts_with("S:") {
        return true;
    }
    protocol.is_some_and(|p| {
        let l = p.to_ascii_lowercase();
        l.contains("sio") || l.contains("rtu") || l.contains("serial")
    })
}

/// Edita campos extendidos en la cadena de `ProtocolConfig` (Modbus TCP completo y dirección de esclavo en serie).
fn edit_equipment_address_extended(address: &str, protocol: Option<&str>, e: &ExtendedEquipmentChanges) -> Result<String, String> {
    let (prefix, body) = match address.split_once(']') {
        Some((p, rest)) => (&address[..p.len() + 1], rest),
        None => ("", address),
    };
    let mut fields: Vec<String> = body.split(':').map(str::to_owned).collect();
    let modbus_tcp = is_modbus_tcp(protocol);
    let serial = is_serial_protocol(address, protocol);

    if let Some(slave) = e.slave_address {
        if !serial {
            return Err("slave_address sólo aplica a equipos serie (S:<slave>:...)".into());
        }
        let at = if fields.first().is_some_and(|f| f.trim().eq_ignore_ascii_case("S")) { 1 } else { 0 };
        match fields.get_mut(at) {
            Some(f) if f.trim().parse::<u16>().is_ok() => *f = slave.to_string(),
            _ => return Err(format!("la configuración serie no tiene dirección numérica de esclavo: {address}")),
        }
    }

    let has_tcp_ext = e.port.is_some()
        || e.unit_id.is_some()
        || e.transport.is_some()
        || e.secondary_ip.is_some()
        || e.frame_length.is_some()
        || e.uses_iec_syntax.is_some()
        || e.word_order.is_some()
        || e.byte_order.is_some();

    if has_tcp_ext && !modbus_tcp {
        return Err("port, unit_id, transport, secondary_ip, frame_length, uses_iec_syntax, word_order y byte_order sólo aplican a equipos Modbus TCP".into());
    }

    if e.ip_address.is_some() || has_tcp_ext {
        let ip_at = fields.iter().position(|f| is_ipv4(f.trim())).ok_or("la configuración del equipo no tiene ninguna IPv4")?;
        let mut set = |at: usize, what: &str, value: String, ok: fn(&str) -> bool| match fields.get_mut(at) {
            Some(f) if ok(f.trim()) => {
                *f = value;
                Ok(())
            }
            _ => Err(format!("la configuración del equipo no tiene {what} en la posición esperada: {address}")),
        };
        if let Some(ip) = &e.ip_address {
            let ip = parse_ipv4("ip_address", ip, false).map_err(|err| err.to_string())?;
            set(ip_at, "IP", ip, |_| true)?;
        }
        if let Some(p) = e.port {
            if p == 0 {
                return Err("el puerto no puede ser 0".into());
            }
            set(ip_at + 1, "puerto", p.to_string(), |f| f.parse::<u16>().is_ok())?;
        }
        if let Some(u) = e.unit_id {
            set(ip_at + 2, "unit ID", u.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
        if let Some(tr) = &e.transport {
            let code = match tr.trim().to_ascii_uppercase().as_str() {
                "T" | "TCP" => "T",
                "U" | "UDP" => "U",
                other => return Err(format!("transport «{other}»: usa TCP (T) o UDP (U)")),
            };
            if ip_at < 2 {
                return Err(format!("la configuración Modbus TCP no tiene prefijo de transporte: {address}"));
            }
            set(ip_at - 2, "transporte", code.to_owned(), |f| matches!(f, "T" | "U"))?;
        }
        if let Some(sec_ip) = &e.secondary_ip {
            let sec_ip = parse_ipv4("secondary_ip", sec_ip, false).map_err(|err| err.to_string())?;
            let enabled = if sec_ip == "0.0.0.0" { "0" } else { "1" };
            set(ip_at + 3, "EnableSecondaryIPAddress", enabled.to_owned(), |f| matches!(f, "0" | "1"))?;
            set(ip_at + 4, "SecondaryIPAddress", sec_ip, is_ipv4)?;
        }
        if let Some(fl) = e.frame_length {
            if fl == 0 {
                return Err("frame_length no puede ser 0".into());
            }
            set(ip_at + 5, "FrameLength", fl.to_string(), |f| f.parse::<u16>().is_ok())?;
        }
        if let Some(iec) = e.uses_iec_syntax {
            set(ip_at + 6, "UsesIECSyntax", if iec { "1" } else { "0" }.to_owned(), |f| matches!(f, "0" | "1"))?;
        }
        if let Some(wo) = e.word_order {
            set(ip_at + 7, "WordOrder", wo.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
        if let Some(bo) = e.byte_order {
            set(ip_at + 8, "ByteOrder", bo.to_string(), |f| f.parse::<u8>().is_ok())?;
        }
    }

    Ok(format!("{prefix}{}", fields.join(":")))
}

/// Lee el modo IEC de la cola de `ProtocolConfig` (`u32` justo detrás de la cadena = `modo + 3`, inventario §12.8).
pub fn read_protocol_iec_mode(raw: &[u8]) -> Option<i32> {
    let len = u32_at(raw, 4)? as usize;
    let stored = u32_at(raw, 8 + len)? as i32;
    Some(stored - 3)
}

/// Reescribe el modo IEC en la cola de `ProtocolConfig` (`u32` = `modo + 3`).
fn with_protocol_iec_mode(raw: &[u8], mode: i32) -> Option<Vec<u8>> {
    let len = u32_at(raw, 4)? as usize;
    let at = 8 + len;
    if at + 4 > raw.len() {
        return None;
    }
    let stored = (mode + 3) as u32;
    let mut out = raw.to_vec();
    out[at..at + 4].copy_from_slice(&stored.to_le_bytes());
    Some(out)
}

/// Renombra un target en el nodo 0 de `/Services/NameServer` (conservando su id y el resto del árbol).
pub fn rename_target_in_nameserver(c: &mut Cfb, old_name: &str, new_name: &str) -> VijeoResult<ConfigChange> {
    let new_name = new_name.trim();
    crate::validate::name("new_name", new_name)?;
    let mut ns = stream(c, "/Services/NameServer").ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
    if u16_at(&ns, 0) != Some(1) || u16_at(&ns, 2).is_none_or(|r| r == 0) || u16_at(&ns, 4) != Some(1) {
        return Err(VijeoError::Refused("no se reconoce la cabecera de /Services/NameServer".into()));
    }
    let count = u16_at(&ns, 12).ok_or_else(|| VijeoError::Refused("NameServer truncado".into()))? as usize;
    let mut i = 14;
    let mut entries: Vec<(u32, String, usize, usize)> = Vec::with_capacity(count);
    for _ in 0..count {
        let id = u32_at(&ns, i).ok_or_else(|| VijeoError::Refused("NameServer truncado".into()))?;
        let (name, end) = lp_at(&ns, i + 4).ok_or_else(|| VijeoError::Refused("entrada de NameServer no reconocida".into()))?;
        entries.push((id, name, i, end - i));
        i = end;
    }
    let Some(&(id, ref found, pos, size)) = entries.iter().find(|(_, n, _, _)| n.eq_ignore_ascii_case(old_name.trim())) else {
        let hint = format_suggestions(old_name, entries.iter().map(|(_, n, _, _)| n.as_str()));
        return Err(VijeoError::TargetNotFound(format!("{old_name}{hint}")));
    };
    if found == new_name {
        return Ok(ConfigChange { item: "target".into(), field: "name".into(), before: Some(found.clone()), after: new_name.to_owned() });
    }
    if entries.iter().any(|(oid, n, _, _)| *oid != id && n.eq_ignore_ascii_case(new_name)) {
        return Err(VijeoError::invalid("new_name", format!("ya existe un target «{new_name}»")));
    }
    let mut text: Vec<u8> = new_name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut enc = id.to_le_bytes().to_vec();
    enc.extend((text.len() as u32).to_le_bytes());
    enc.append(&mut text);
    let before = found.clone();
    ns.splice(pos..pos + size, enc);
    // Validar que el NameServer sigue íntegro antes de escribir.
    if parse_name_server(&ns).is_none() {
        return Err(VijeoError::Internal("NameServer quedó ilegible tras renombrar el target".into()));
    }
    write_stream(c, "/Services/NameServer", &ns)?;
    Ok(ConfigChange { item: "target".into(), field: "name".into(), before: Some(before), after: new_name.to_owned() })
}

/// Versión extendida de [`edit_target`]: además de descarga y equipos Modbus TCP, soporta ETH2 en modelos
/// dual-Ethernet, `DriverConfig` (`Clave=Valor`), campos extendidos/serie de `ProtocolConfig` y propiedades/renombrado
/// del target (`PrimaryTarget\Document` y `/Services/NameServer`). Todo se valida antes de escribir.
pub fn edit_target_extended(c: &mut Cfb, t: &TargetConfig, changes: &ExtendedTargetChanges, dual_ethernet: bool) -> VijeoResult<TargetEdit> {
    let base = format!("/Targets/{}", t.storage);
    let mut out = Vec::new();
    let mut expected = t.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();

    let need_doc = changes.download.is_some()
        || changes.eth2.is_some()
        || changes.props.as_ref().is_some_and(|p| p.description.is_some() || p.download_path.is_some() || p.serial_port.is_some() || p.baud_rate.is_some());

    if need_doc {
        let path = format!("{base}/PrimaryTarget/Document");
        let doc = stream(c, &path).ok_or_else(|| VijeoError::Internal(format!("el target «{}» no tiene {path}", t.name)))?;
        let spans = mfc_spans(&doc);
        if !is_labelled(spans.iter().map(|(s, ..)| s)) {
            return Err(VijeoError::Refused(format!("no se reconoce el formato de las propiedades del target «{}»", t.name)));
        }
        // (índice de cadena, item, campo, nuevo valor)
        let mut repl: Vec<(usize, &str, &str, String)> = Vec::new();
        let mut fin_dl = [spans[3].0.clone(), spans[4].0.clone(), spans[5].0.clone()];

        if let Some(d) = &changes.download {
            for (i, field, v, mask) in [(3, "ip_address", &d.ip_address, false), (4, "subnet_mask", &d.subnet_mask, true), (5, "default_gateway", &d.default_gateway, false)] {
                if let Some(v) = v {
                    let canon = parse_ipv4(&format!("download.{field}"), v, mask)?;
                    if field == "ip_address" && canon == "0.0.0.0" {
                        return Err(VijeoError::invalid(
                            "download.ip_address",
                            "0.0.0.0 no es una IP de descarga Ethernet válida (provoca Warning/Error 1125 en Vijeo-Designer)",
                        ));
                    }
                    fin_dl[i - 3] = canon.clone();
                    repl.push((i, "download", field, canon));
                }
            }
        }

        // ETH2 (modelos con dual_ethernet) o copia de red de modelos de una sola Ethernet.
        let mut fin_eth2: Option<(usize, [String; 3])> = None;
        if let Some(e2) = &changes.eth2 {
            if !dual_ethernet {
                return Err(VijeoError::invalid("eth2", format!("el target «{}» no es un modelo dual-Ethernet (HMIG2U/HMIG3U/HMIG3X)", t.name)));
            }
            let k = eth2_network_at(&spans).ok_or_else(|| VijeoError::Refused(format!("no se encontró la terna ETH2 en el Document de «{}»", t.name)))?;
            let mut cur = [spans[k].0.clone(), spans[k + 1].0.clone(), spans[k + 2].0.clone()];
            if let Some(ip) = &e2.ip_address {
                let canon = parse_ipv4("eth2.ip_address", ip, false)?;
                cur[0] = canon.clone();
                repl.push((k, "eth2", "ip_address", canon));
            }
            if let Some(gw) = &e2.default_gateway {
                let canon = parse_ipv4("eth2.default_gateway", gw, false)?;
                cur[1] = canon.clone();
                repl.push((k + 1, "eth2", "default_gateway", canon));
            }
            if let Some(mask) = &e2.subnet_mask {
                let canon = parse_ipv4("eth2.subnet_mask", mask, true)?;
                cur[2] = canon.clone();
                repl.push((k + 2, "eth2", "subnet_mask", canon));
            }
            if cur[1] != "0.0.0.0" && cur[0] != "0.0.0.0" && !same_subnet(&cur[1], &cur[0], &cur[2]) {
                return Err(VijeoError::invalid("eth2.default_gateway", format!("{} no está en la red ETH2 {}/{}", cur[1], cur[0], cur[2])));
            }
            fin_eth2 = Some((k, cur));
        }

        if changes.download.is_some() {
            let net = second_network_at(&spans);
            let copy = net.filter(|&k| !dual_ethernet && spans[k].0 == spans[3].0 && spans[3].0 != "0.0.0.0");
            if let Some(k) = copy {
                for (j, field, v) in [(k, "ip_address", &fin_dl[0]), (k + 1, "default_gateway", &fin_dl[2]), (k + 2, "subnet_mask", &fin_dl[1])] {
                    repl.push((j, "ethernet", field, v.clone()));
                }
            }
            let (net_ip, net_mask) = match (&fin_eth2, net.filter(|_| copy.is_none())) {
                (Some((_, cur)), _) if cur[0] != "0.0.0.0" => (cur[0].as_str(), cur[2].as_str()),
                (_, Some(k)) => (spans[k].0.as_str(), spans[k + 2].0.as_str()),
                _ => (fin_dl[0].as_str(), fin_dl[1].as_str()),
            };
            if fin_dl[2] != "0.0.0.0" && !same_subnet(&fin_dl[2], net_ip, net_mask) {
                let why = if copy.is_none() && (fin_eth2.is_some() || net.is_some()) {
                    format!("Vijeo valida la puerta de enlace de descarga contra la ETH2 ({net_ip}/{net_mask}) y fuera de ella da 1126")
                } else {
                    format!("no está en la red {net_ip}/{net_mask}")
                };
                return Err(VijeoError::invalid("download.default_gateway", format!("{}: {why}", fin_dl[2])));
            }
        }

        let mut baud_change: Option<(u32, u32)> = None;
        if let Some(p) = &changes.props {
            if let Some(desc) = &p.description {
                repl.push((1, "target", "description", desc.clone()));
            }
            if let Some(dp) = &p.download_path {
                repl.push((6, "download", "path", dp.clone()));
            }
            if let Some(sp) = &p.serial_port {
                repl.push((7, "download", "serial_port", sp.clone()));
            }
            if let Some(baud) = p.baud_rate {
                if !(300..=1_000_000).contains(&baud) {
                    return Err(VijeoError::invalid("props.baud_rate", "baud_rate fuera de rango (300..=1000000)"));
                }
                let old_baud = u32_at(&doc, spans[7].2).ok_or_else(|| VijeoError::Refused("no se encontró el baud_rate tras el puerto serie".into()))?;
                if old_baud != baud {
                    baud_change = Some((old_baud, baud));
                }
            }
        }

        repl.retain(|(i, _, _, v)| spans[*i].0 != *v);
        repl.sort_by_key(|r| r.0);
        // Evitar índices duplicados (p.ej. download y eth2 nunca chocan porque download es 3..=5 y eth2 >= 8).
        let mut doc_new = doc.clone();
        // Aplicar baud_rate ANTES de modificar cadenas anteriores a 7 (si cambia longitud de 7 o anteriores, el offset
        // del u32 tras spans[7].2 se desplaza; como aplicamos de atrás adelante, aplicamos baud justo al llegar a 7 o
        // primero sobre su posición original si sólo se tocan cadenas <= 7!).
        if let Some((old_b, new_b)) = baud_change {
            let at = spans[7].2;
            // Si hay reemplazos posteriores a 7, su offset > at, así que podemos escribir at primero y luego splice de atrás adelante.
            doc_new[at..at + 4].copy_from_slice(&new_b.to_le_bytes());
            out.push(ConfigChange { item: "download".into(), field: "baud_rate".into(), before: Some(old_b.to_string()), after: new_b.to_string() });
        }
        for (i, _, _, v) in repl.iter().rev() {
            doc_new.splice(spans[*i].1..spans[*i].2, mfc_encode(v));
        }
        for (i, item, field, v) in repl {
            out.push(ConfigChange { item: item.into(), field: field.into(), before: Some(spans[i].0.clone()).filter(|s| !s.is_empty()), after: v });
        }
        if doc_new != doc {
            let props = target_props(&doc_new);
            expected.description = props.description;
            expected.download = props.download;
            expected.other_values = props.other_values;
            writes.push((path, doc_new));
        }
    }

    let io = io_path(c, &base);
    // Cambios en DriverConfig.
    let mut seen_drivers = Vec::new();
    for (k, dc) in changes.drivers.iter().enumerate() {
        let name = dc.driver.trim();
        let di = t
            .drivers
            .iter()
            .position(|d| d.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| VijeoError::invalid(format!("drivers[{k}].driver"), format!("no hay ningún driver «{name}» en «{}»", t.name)))?;
        if seen_drivers.contains(&di) {
            return Err(VijeoError::invalid(format!("drivers[{k}].driver"), format!("el driver «{name}» ya aparece antes")));
        }
        seen_drivers.push(di);
        let drv = &t.drivers[di];
        let path = format!("{io}/{}/DriverConfig", drv.storage);
        let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("el driver «{}» no tiene DriverConfig", drv.name)))?;
        let (bytes, mut dchanges) = edit_driver_config(&raw, &dc.settings).map_err(|e| VijeoError::invalid(format!("drivers[{k}]"), e))?;
        if !dchanges.is_empty() {
            for ch in &mut dchanges {
                ch.item = drv.name.clone();
            }
            out.extend(dchanges);
            writes.push((path, bytes.clone()));
            expected.drivers[di].settings = versioned_text(&bytes).map(|txt| settings(&txt)).unwrap_or_default();
        }
    }

    // Cambios extendidos en ProtocolConfig de equipos.
    let mut seen_eq = Vec::new();
    for (k, e) in changes.equipment.iter().enumerate() {
        let field = |f: &str| format!("equipment[{k}].{f}");
        let any_str = e.ip_address.is_some()
            || e.port.is_some()
            || e.unit_id.is_some()
            || e.transport.is_some()
            || e.secondary_ip.is_some()
            || e.frame_length.is_some()
            || e.uses_iec_syntax.is_some()
            || e.word_order.is_some()
            || e.byte_order.is_some()
            || e.slave_address.is_some();
        if !any_str && e.iec_address_mode.is_none() {
            return Err(VijeoError::invalid(field("name"), "no indica ningún cambio"));
        }
        let eq_key = EquipmentChanges { name: e.name.clone(), driver: e.driver.clone(), ip_address: None, port: None, unit_id: None };
        let (di, ei) = find_equipment(t, &eq_key).map_err(|r| VijeoError::invalid(field("name"), r))?;
        if seen_eq.contains(&(di, ei)) {
            return Err(VijeoError::invalid(field("name"), format!("el equipo «{}» ya aparece antes en equipment", e.name)));
        }
        seen_eq.push((di, ei));
        let (drv, eq) = (&t.drivers[di], &t.drivers[di].equipment[ei]);
        let path = format!("{io}/{}/{}/ProtocolConfig", drv.storage, eq.storage);
        let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("el equipo «{}» no tiene ProtocolConfig", eq.name)))?;
        let mut bytes = raw.clone();
        let mut changed = false;

        if any_str {
            let address = versioned_text(&bytes).filter(|s| !s.is_empty()).ok_or_else(|| VijeoError::Refused(format!("el equipo «{}» no tiene dirección guardada", eq.name)))?;
            let new = edit_equipment_address_extended(&address, eq.protocol_id.as_deref(), e).map_err(|r| VijeoError::invalid(format!("equipment[{k}]"), r))?;
            if new != address {
                bytes = with_protocol_text(&bytes, &new).ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato del ProtocolConfig de «{}»", eq.name)))?;
                let x = &mut expected.drivers[di].equipment[ei];
                (x.ip_address, x.port, x.unit_id) = equipment_address(&new, x.protocol_id.as_deref());
                x.address = Some(new.clone());
                out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "address".into(), before: Some(address), after: new });
                changed = true;
            }
        }
        if let Some(mode) = e.iec_address_mode {
            let old_mode = read_protocol_iec_mode(&bytes).ok_or_else(|| VijeoError::Refused(format!("el ProtocolConfig de «{}» no tiene modo IEC", eq.name)))?;
            if old_mode != mode {
                bytes = with_protocol_iec_mode(&bytes, mode).ok_or_else(|| VijeoError::Refused(format!("no se pudo escribir el modo IEC de «{}»", eq.name)))?;
                out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "iec_address_mode".into(), before: Some(old_mode.to_string()), after: mode.to_string() });
                changed = true;
            }
        }
        if changed {
            writes.push((path, bytes));
        }
    }

    // Renombrar target en NameServer (validar antes de escribir nada).
    let rename = changes.props.as_ref().and_then(|p| p.new_name.as_deref()).map(str::trim).filter(|n| !n.is_empty());
    if let Some(new_name) = rename {
        crate::validate::name("props.new_name", new_name)?;
        if !t.name.eq_ignore_ascii_case(new_name) {
            if let Some(names) = target_names(c) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(new_name)) {
                    return Err(VijeoError::invalid("props.new_name", format!("ya existe un target «{new_name}»")));
                }
            }
        }
    }

    for (path, bytes) in writes {
        write_stream(c, &path, &bytes)?;
    }
    if let Some(new_name) = rename {
        let ch = rename_target_in_nameserver(c, &t.name, new_name)?;
        if ch.before.as_deref() != Some(ch.after.as_str()) {
            expected.name = ch.after.clone();
            out.push(ch);
        }
    }

    Ok(TargetEdit { changes: out, expected })
}

/// Resultado de [`edit_target`].
pub struct TargetEdit {
    pub changes: Vec<ConfigChange>,
    /// El target como debería leerse del fichero una vez escrito.
    pub expected: TargetConfig,
}

/// Aplica `changes` al target `t` de `c` (en memoria): las IP de descarga en las cadenas 4.ª a 6.ª del
/// `PrimaryTarget\Document` (y en la red del target si la copia: [`second_network_at`]) y la dirección de cada equipo en
/// su `ProtocolConfig`. Valida todo antes de
/// escribir: si algo falla, `c` queda igual. Los valores que ya coinciden no cuentan como cambio.
///
/// `dual_ethernet`: el modelo tiene ETH2 (catálogo, `DualEthernetSupported`). Entonces la red del target es la ETH2
/// y nunca se toma por una copia de la descarga, aunque tenga la misma IP (el proyecto PROYC, un HMIG3U).
pub fn edit_target(c: &mut Cfb, t: &TargetConfig, changes: &TargetConfigChanges, dual_ethernet: bool) -> VijeoResult<TargetEdit> {
    let base = format!("/Targets/{}", t.storage);
    let mut out = Vec::new();
    let mut expected = t.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();

    if let Some(d) = &changes.download {
        let wanted = [(3, "ip_address", &d.ip_address, false), (4, "subnet_mask", &d.subnet_mask, true), (5, "default_gateway", &d.default_gateway, false)];
        let mut values = Vec::new();
        for (i, field, v, mask) in wanted {
            if let Some(v) = v {
                values.push((i, field, parse_ipv4(&format!("download.{field}"), v, mask)?));
            }
        }
        if !values.is_empty() {
            let path = format!("{base}/PrimaryTarget/Document");
            let doc = stream(c, &path).ok_or_else(|| VijeoError::Internal(format!("el target «{}» no tiene {path}", t.name)))?;
            let spans = mfc_spans(&doc);
            if !is_labelled(spans.iter().map(|(s, ..)| s)) {
                return Err(VijeoError::Refused(format!("no se reconoce el formato de las propiedades del target «{}»: no se cambia la IP de descarga", t.name)));
            }
            // (cadena, item, campo, valor)
            let mut repl: Vec<(usize, &str, &str, String)> = Vec::new();
            let mut fin = [spans[3].0.clone(), spans[4].0.clone(), spans[5].0.clone()];
            for (i, field, v) in values {
                fin[i - 3] = v.clone();
                repl.push((i, "download", field, v));
            }
            // La red del target (IP, puerta, máscara): si copia la de descarga se cambia con ella; si no (la ETH2
            // de un modelo con dos Ethernet), se deja, y la puerta tiene que ser de esa red.
            let net = second_network_at(&spans);
            let copy = net.filter(|&k| !dual_ethernet && spans[k].0 == spans[3].0 && spans[3].0 != "0.0.0.0");
            if let Some(k) = copy {
                for (j, field, v) in [(k, "ip_address", &fin[0]), (k + 1, "default_gateway", &fin[2]), (k + 2, "subnet_mask", &fin[1])] {
                    repl.push((j, "ethernet", field, v.clone()));
                }
            }
            let (net_ip, net_mask) = match net.filter(|_| copy.is_none()) {
                Some(k) => (spans[k].0.as_str(), spans[k + 2].0.as_str()),
                None => (fin[0].as_str(), fin[1].as_str()),
            };
            if fin[2] != "0.0.0.0" && !same_subnet(&fin[2], net_ip, net_mask) {
                let why = if copy.is_none() && net.is_some() {
                    format!(
                        "Vijeo valida la puerta de enlace de descarga contra la otra red del target ({net_ip}/{net_mask}, la ETH2 en los modelos con dos Ethernet, que esta herramienta no cambia) y fuera de ella la compilación da 1126 «Subnet Mask/Default Gateway is invalid»"
                    )
                } else {
                    format!("no está en la red {net_ip}/{net_mask}")
                };
                return Err(VijeoError::invalid("download.default_gateway", format!("{}: {why}; usa 0.0.0.0 (sin puerta) o una de esa red", fin[2])));
            }
            repl.retain(|(i, _, _, v)| spans[*i].0 != *v);
            repl.sort_by_key(|r| r.0);
            let mut doc_new = doc.clone();
            // De atrás adelante, para que las posiciones de las cadenas anteriores sigan valiendo.
            for (i, _, _, v) in repl.iter().rev() {
                doc_new.splice(spans[*i].1..spans[*i].2, mfc_encode(v));
            }
            for (i, item, field, v) in repl {
                out.push(ConfigChange { item: item.into(), field: field.into(), before: Some(spans[i].0.clone()).filter(|s| !s.is_empty()), after: v });
            }
            if doc_new != doc {
                let props = target_props(&doc_new);
                (expected.download, expected.other_values) = (props.download, props.other_values);
                writes.push((path, doc_new));
            }
        }
    }

    let io = io_path(c, &base);
    let mut seen = Vec::new();
    for (k, e) in changes.equipment.iter().enumerate() {
        let field = |f: &str| format!("equipment[{k}].{f}");
        if e.ip_address.is_none() && e.port.is_none() && e.unit_id.is_none() {
            return Err(VijeoError::invalid(field("name"), "no indica ningún cambio (ip_address, port o unit_id)"));
        }
        if e.port == Some(0) {
            return Err(VijeoError::invalid(field("port"), "el puerto no puede ser 0"));
        }
        let (di, ei) = find_equipment(t, e).map_err(|r| VijeoError::invalid(field("name"), r))?;
        if seen.contains(&(di, ei)) {
            return Err(VijeoError::invalid(field("name"), format!("el equipo «{}» ya aparece antes en equipment", e.name)));
        }
        seen.push((di, ei));
        let ip = e.ip_address.as_deref().map(|v| parse_ipv4(&field("ip_address"), v, false)).transpose()?;
        let (drv, eq) = (&t.drivers[di], &t.drivers[di].equipment[ei]);
        let path = format!("{io}/{}/{}/ProtocolConfig", drv.storage, eq.storage);
        let raw = stream(c, &path).ok_or_else(|| VijeoError::Refused(format!("el equipo «{}» no tiene ProtocolConfig", eq.name)))?;
        let address = versioned_text(&raw).filter(|s| !s.is_empty()).ok_or_else(|| VijeoError::Refused(format!("el equipo «{}» no tiene dirección guardada", eq.name)))?;
        let new = edit_equipment_address(&address, is_modbus_tcp(eq.protocol_id.as_deref()), ip.as_deref(), e.port, e.unit_id)
            .map_err(|r| VijeoError::invalid(format!("equipment[{k}]"), r))?;
        if new == address {
            continue;
        }
        let bytes = with_protocol_text(&raw, &new).ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato del ProtocolConfig de «{}»", eq.name)))?;
        writes.push((path, bytes));
        let x = &mut expected.drivers[di].equipment[ei];
        (x.ip_address, x.port, x.unit_id) = equipment_address(&new, x.protocol_id.as_deref());
        x.address = Some(new.clone());
        out.push(ConfigChange { item: format!("{}/{}", drv.name, eq.name), field: "address".into(), before: Some(address), after: new });
    }

    for (path, bytes) in writes {
        use std::io::Write;
        let mut s = c.create_stream(&path).map_err(|e| VijeoError::Internal(format!("no se pudo escribir {path}: {e}")))?;
        s.write_all(&bytes).map_err(|e| VijeoError::Internal(format!("no se pudo escribir {path}: {e}")))?;
    }
    Ok(TargetEdit { changes: out, expected })
}

/// (driver, equipo) del target que corresponde a `e`, por nombre (y driver, si se indica).
fn find_equipment(t: &TargetConfig, e: &EquipmentChanges) -> Result<(usize, usize), String> {
    let name = e.name.trim();
    let found: Vec<(usize, usize)> = t
        .drivers
        .iter()
        .enumerate()
        .filter(|(_, d)| e.driver.as_deref().is_none_or(|n| d.name.eq_ignore_ascii_case(n.trim())))
        .flat_map(|(di, d)| d.equipment.iter().enumerate().filter(|(_, q)| q.name.eq_ignore_ascii_case(name)).map(move |(ei, _)| (di, ei)))
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => {
            let all: Vec<String> = t.drivers.iter().flat_map(|d| d.equipment.iter().map(move |q| format!("{}/{}", d.name, q.name))).collect();
            let hint = format_suggestions(name, t.drivers.iter().flat_map(|d| d.equipment.iter().map(|q| q.name.as_str())));
            Err(format!("no hay ningún equipo «{name}» en el target «{}» (equipos: {}){hint}", t.name, if all.is_empty() { "ninguno".into() } else { all.join(", ") }))
        }
        many => {
            let drivers: Vec<&str> = many.iter().map(|(di, _)| t.drivers[*di].name.as_str()).collect();
            Err(format!("hay {} equipos «{name}» (drivers {}): indica driver", many.len(), drivers.join(", ")))
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::path::Path;

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn edit_target_extended_rejects_zero_ethernet_download_ip() {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();
        let targets = crate::swx::read_targets(&mut cfb, None);
        let t = &targets[0];
        let changes = ExtendedTargetChanges {
            download: Some(DownloadChanges {
                ip_address: Some("0.0.0.0".into()),
                subnet_mask: None,
                default_gateway: None,
            }),
            ..Default::default()
        };
        let Err(err) = edit_target_extended(&mut cfb, t, &changes, false) else {
            panic!("expected 0.0.0.0 download IP to be rejected");
        };
        assert!(err.to_string().contains("1125"), "expected 1125 hint, got: {err}");
    }
}

