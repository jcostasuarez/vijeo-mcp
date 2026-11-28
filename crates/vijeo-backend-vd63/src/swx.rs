//! Lectura de la configuración de un proyecto directamente de su `.vdz`, sin Vijeo, y escritura de las IP
//! de descarga y de la dirección de los equipos ([`edit_target`]).
//!
//! El `.vdz` es un ZIP con `<Proyecto>.SwxCF`, un fichero OLE compuesto. Lo que se lee:
//! - `Targets\Target N\PrimaryTarget\Document`: propiedades del target, serializadas con `CArchive`
//!   de MFC (cadenas `FF FE FF <len>` + UTF-16). Las de posición conocida se etiquetan.
//! - `Targets\Target N\Component M` (el que tiene `DriverList`, casi siempre el 2): el I/O Manager. `DriverList` y `DriverK\ProtocolList` son
//!   registros de cadenas `u32 bytes + UTF-16 terminada en 0`; `DriverK\DriverConfig` y
//!   `EquipmentJ\ProtocolConfig` son `u32 versión + u32 bytes + UTF-16`.
//! - `Services\NameServer`: empieza por el nombre del primer target.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use vijeo_core::{
    ConfigChange, DownloadChanges, EquipmentChanges, IoDriverConfig, IoEquipmentConfig, TargetConfig, TargetConfigChanges, TargetDownload, VijeoError, VijeoResult,
};

type Cfb = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// Lee el `.SwxCF` del `.vdz` en memoria.
pub fn open_vdz(vdz: &Path) -> VijeoResult<Cfb> {
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("no es un .vdz válido: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::io(vdz, "el .vdz no contiene ningún .SwxCF"))?;
    let mut buf = Vec::new();
    zip.by_name(&name).and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into)).map_err(|e| VijeoError::io(vdz, e))?;
    cfb::CompoundFile::open(Cursor::new(buf)).map_err(|e| VijeoError::io(vdz, format!("{name} no es un fichero OLE válido: {e}")))
}

/// Nombre del proyecto: el de la entrada `<nombre>.SwxCF` del `.vdz`.
pub fn project_name(vdz: &Path) -> VijeoResult<String> {
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("no es un .vdz válido: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .ok_or_else(|| VijeoError::io(vdz, "el .vdz no contiene ningún .SwxCF"))?;
    Ok(name[..name.len() - ".swxcf".len()].to_owned())
}

/// Lee un `.SwxCF` suelto (el de la carpeta de un proyecto abierto en `Vijeo-Manager`) en memoria.
pub fn open_swx(path: &Path) -> VijeoResult<Cfb> {
    let buf = std::fs::read(path).map_err(|e| VijeoError::io(path, e))?;
    cfb::CompoundFile::open(Cursor::new(buf)).map_err(|e| VijeoError::io(path, format!("no es un fichero OLE válido: {e}")))
}

pub fn stream(c: &mut Cfb, path: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    c.open_stream(path).ok()?.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Reemplaza el contenido de un stream (con la longitud exacta de `bytes`).
pub fn write_stream(c: &mut Cfb, path: &str, bytes: &[u8]) -> VijeoResult<()> {
    use std::io::Write;
    let mut s = c.create_stream(path).map_err(|e| VijeoError::Internal(format!("no se pudo escribir {path}: {e}")))?;
    s.write_all(bytes).map_err(|e| VijeoError::Internal(format!("no se pudo escribir {path}: {e}")))
}

/// Todos los streams del fichero: (ruta, contenido).
pub fn all_streams(c: &mut Cfb) -> Vec<(String, Vec<u8>)> {
    let paths: Vec<String> = c.walk().filter(|e| e.is_stream()).map(|e| e.path().to_string_lossy().into_owned()).collect();
    paths.into_iter().filter_map(|p| stream(c, &p).map(|b| (p, b))).collect()
}

/// Subcarpetas de `path` cuyo nombre es `<prefijo><número>`, ordenadas por número.
fn numbered(c: &Cfb, path: &str, prefix: &str) -> Vec<String> {
    let Ok(entries) = c.read_storage(path) else { return Vec::new() };
    let mut v: Vec<(u32, String)> = entries
        .filter(|e| e.is_storage())
        .filter_map(|e| Some((e.name().strip_prefix(prefix)?.trim().parse().ok()?, e.name().to_owned())))
        .collect();
    v.sort();
    v.into_iter().map(|(_, n)| n).collect()
}

/// Almacenes de los targets (`Target1`, `Target2`…) en orden de creación.
pub fn target_storages(c: &Cfb) -> Vec<String> {
    numbered(c, "/Targets", "Target")
}

fn substorages(c: &Cfb, path: &str) -> Vec<String> {
    c.read_storage(path).map(|es| es.filter(|e| e.is_storage()).map(|e| e.name().to_owned()).collect()).unwrap_or_default()
}

fn utf16(b: &[u8]) -> Option<String> {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

/// Cadenas `u32 bytes + UTF-16 terminada en 0` (no vacías) que aparecen en `b`, en orden.
fn len_prefixed_strings(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        let len = u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        if len >= 4 && len % 2 == 0 && len <= 4096 && i + 4 + len <= b.len() {
            let body = &b[i + 4..i + 4 + len];
            if body[len - 2..] == [0, 0] {
                if let Some(s) = utf16(&body[..len - 2]) {
                    if !s.is_empty() && s.chars().all(|c| !c.is_control()) {
                        out.push(s);
                        i += 4 + len;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

/// `u32 versión + u32 bytes + UTF-16`.
fn versioned_text(b: &[u8]) -> Option<String> {
    let len = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    let s = utf16(b.get(8..8 + len)?)?;
    Some(s.trim_end_matches('\0').to_owned())
}

/// Cadenas `CString` de MFC (`FF FE FF` + longitud en caracteres + UTF-16) con la posición donde terminan.
fn mfc_strings(b: &[u8]) -> Vec<(String, usize)> {
    mfc_spans(b).into_iter().map(|(s, _, end)| (s, end)).collect()
}

/// Como [`mfc_strings`], con la posición donde empieza cada una (el `FF FE FF`).
fn mfc_spans(b: &[u8]) -> Vec<(String, usize, usize)> {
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
fn mfc_encode(s: &str) -> Vec<u8> {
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

fn is_ipv4(s: &str) -> bool {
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
struct TargetProps {
    family: Option<String>,
    description: Option<String>,
    model: Option<String>,
    resolution: Option<String>,
    download: TargetDownload,
    splash_file: Option<String>,
    other_values: Vec<String>,
}

/// Las 8 primeras cadenas del `Document` son las propiedades de posición conocida ([`TargetProps`]). Los
/// iPC guardan la familia con su nombre comercial (`iPC Series`) en vez de `Target_*`: ahí se reconocen por
/// el código del modelo (`Model_IPC_RACK_RSO`, o `TARGET_HMI_P6` en el Harmony P6; verificado con --probe-models).
fn is_labelled<'a>(texts: impl IntoIterator<Item = &'a String>) -> bool {
    let t: Vec<&String> = texts.into_iter().take(8).collect();
    let model_code = |s: &str| ["model_", "target_"].iter().any(|p| s.to_ascii_lowercase().starts_with(p));
    t.len() == 8
        && (t[0].starts_with("Target_") || (!t[0].is_empty() && model_code(t[2])))
        && t[3..6].iter().all(|s| s.is_empty() || is_ipv4(s))
}

fn target_props(doc: &[u8]) -> TargetProps {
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
fn equipment_address(address: &str, protocol: Option<&str>) -> (Option<String>, Option<u16>, Option<u8>) {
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
fn edit_equipment_address(address: &str, modbus_tcp: bool, ip: Option<&str>, port: Option<u16>, unit: Option<u8>) -> Result<String, String> {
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
fn with_protocol_text(b: &[u8], text: &str) -> Option<Vec<u8>> {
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
fn parse_ipv4(field: &str, value: &str, mask: bool) -> VijeoResult<String> {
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
fn second_network_at(spans: &[(String, usize, usize)]) -> Option<usize> {
    (8..spans.len().saturating_sub(2)).find(|&k| spans[k].0 != "0.0.0.0" && (k..k + 3).all(|j| is_ipv4(&spans[j].0)))
}

fn same_subnet(a: &str, b: &str, mask: &str) -> bool {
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
        return Err(VijeoError::TargetNotFound(old_name.to_owned()));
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
            Err(format!("no hay ningún equipo «{name}» en el target «{}» (equipos: {})", t.name, if all.is_empty() { "ninguno".into() } else { all.join(", ") }))
        }
        many => {
            let drivers: Vec<&str> = many.iter().map(|(di, _)| t.drivers[*di].name.as_str()).collect();
            Err(format!("hay {} equipos «{name}» (drivers {}): indica driver", many.len(), drivers.join(", ")))
        }
    }
}

/// Bytes del `.SwxCF` en memoria, con lo escrito.
pub fn into_bytes(mut c: Cfb) -> VijeoResult<Vec<u8>> {
    c.flush().map_err(|e| VijeoError::Internal(format!("no se pudo cerrar el .SwxCF: {e}")))?;
    Ok(c.into_inner().into_inner())
}

fn settings(text: &str) -> BTreeMap<String, String> {
    text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).filter(|(k, _)| !k.is_empty()).collect()
}

/// Registros de `DriverList` / `ProtocolList`: cada uno termina con el nombre de su carpeta
/// (`Driver2`, `Equipment1`) precedido de sus otros campos.
fn records(b: &[u8], storage_prefix: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for s in len_prefixed_strings(b) {
        let is_storage = s.strip_prefix(storage_prefix).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        cur.push(s);
        if is_storage {
            out.push(std::mem::take(&mut cur));
        }
    }
    out
}

/// I/O Manager del target: el `Component N` que tiene `DriverList`. Suele ser el 2, pero no siempre
/// (`Compact_Hardwired_M221.vdz` lo tiene en el 4, con el editor en el 3).
fn io_path(c: &Cfb, base: &str) -> String {
    numbered(c, base, "Component ")
        .into_iter()
        .map(|comp| format!("{base}/{comp}"))
        .find(|p| c.is_stream(format!("{p}/DriverList")))
        .unwrap_or_else(|| format!("{base}/Component 2"))
}

fn drivers(c: &mut Cfb, base: &str) -> Vec<IoDriverConfig> {
    let io = io_path(c, base);
    let list = stream(c, &format!("{io}/DriverList")).map(|b| records(&b, "Driver")).unwrap_or_default();
    let mut out = Vec::new();
    for storage in numbered(c, &io, "Driver") {
        let dpath = format!("{io}/{storage}");
        // [nombre, fabricante, id del driver, carpeta]
        let rec = list.iter().find(|r| r.last() == Some(&storage));
        let field = |i: usize| rec.filter(|r| r.len() >= 4).map(|r| r[r.len() - 4 + i].clone());
        let protocols = stream(c, &format!("{dpath}/ProtocolList")).map(|b| records(&b, "Equipment")).unwrap_or_default();
        let mut equipment = Vec::new();
        for eq in numbered(c, &dpath, "Equipment") {
            let epath = format!("{dpath}/{eq}");
            // [nombre, protocolo, carpeta]
            let rec = protocols.iter().find(|r| r.last() == Some(&eq)).filter(|r| r.len() >= 3);
            let protocol_id = rec.map(|r| r[r.len() - 2].clone());
            let address = stream(c, &format!("{epath}/ProtocolConfig")).and_then(|b| versioned_text(&b)).filter(|s| !s.is_empty());
            let (ip_address, port, unit_id) = address.as_deref().map(|a| equipment_address(a, protocol_id.as_deref())).unwrap_or_default();
            equipment.push(IoEquipmentConfig {
                name: rec.map(|r| r[r.len() - 3].clone()).unwrap_or_else(|| eq.clone()),
                protocol_id,
                storage: eq,
                address,
                ip_address,
                port,
                unit_id,
                scan_groups: substorages(c, &epath),
                scan_group_details: Vec::new(),
            });
        }
        out.push(IoDriverConfig {
            name: field(0).unwrap_or_else(|| storage.clone()),
            manufacturer: field(1),
            driver_id: field(2),
            settings: stream(c, &format!("{dpath}/DriverConfig")).and_then(|b| versioned_text(&b)).map(|t| settings(&t)).unwrap_or_default(),
            storage,
            equipment,
        });
    }
    out
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Cadena `u32 bytes + UTF-16 terminada en 0` en `i`: (texto, fin).
fn lp_at(b: &[u8], i: usize) -> Option<(String, usize)> {
    let len = u32_at(b, i)? as usize;
    let end = i + 4 + len;
    let body = b.get(i + 4..end)?;
    if len < 2 || !len.is_multiple_of(2) || body[len - 2..] != [0, 0] {
        return None;
    }
    Some((utf16(&body[..len - 2])?, end))
}

/// `NameServer`: `u16 1, u16 nº de raíces`, los árboles de nodos y un `u32` con el siguiente id libre.
/// Nodo: `u16 1, u32 grupo, u16 tipo, u16 n, n entradas (`u32 id, u32 bytes, UTF-16 terminada en 0`),
/// `u16 nº de hijos`, hijos. Detrás puede quedar basura de un guardado anterior más largo (Vijeo no trunca
/// el stream). Devuelve los nombres de cada nodo en orden, o `None` si no encaja con ese formato.
fn parse_name_server(b: &[u8]) -> Option<Vec<Vec<String>>> {
    fn node(b: &[u8], mut i: usize, depth: usize, out: &mut Vec<Vec<String>>) -> Option<usize> {
        if depth > 64 || u16_at(b, i)? != 1 {
            return None;
        }
        let n = u16_at(b, i + 8)?;
        i += 10;
        let mut names = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let (name, end) = lp_at(b, i + 4)?;
            names.push(name);
            i = end;
        }
        out.push(names);
        let children = u16_at(b, i)?;
        i += 2;
        for _ in 0..children {
            i = node(b, i, depth + 1, out)?;
        }
        Some(i)
    }
    if u16_at(b, 0)? != 1 {
        return None;
    }
    let mut nodes = Vec::new();
    let mut end = 4;
    for _ in 0..u16_at(b, 2)? {
        end = node(b, end, 0, &mut nodes)?;
    }
    u32_at(b, end)?;
    Some(nodes)
}
/// Nombres de los targets: las entradas del primer nodo de `NameServer`, en orden de creación (el del
/// Navigator y el de las carpetas `Target N`; verificado con dos targets cuyo orden alfabético es el
/// contrario).
pub fn target_names(c: &mut Cfb) -> Option<Vec<String>> {
    parse_name_server(&stream(c, "/Services/NameServer")?)?.into_iter().next()
}

/// Configuración de cada target del fichero. `names` son los nombres de los targets en orden de
/// creación, si se conocen; si no, se leen de `NameServer` ([`target_names`]).
pub fn read_targets(c: &mut Cfb, names: Option<&[String]>) -> Vec<TargetConfig> {
    let storages = numbered(c, "/Targets", "Target");
    let stored = target_names(c);
    let names = names.or(stored.as_deref()).filter(|n| n.len() == storages.len());
    let first_name = stream(c, "/Services/NameServer").and_then(|b| len_prefixed_strings(b.get(..1024.min(b.len()))?).into_iter().next());
    let mut out = Vec::new();
    for (i, storage) in storages.iter().enumerate() {
        let base = format!("/Targets/{storage}");
        let name = match names {
            Some(n) => n[i].clone(),
            _ if storages.len() == 1 => first_name.clone().unwrap_or_else(|| storage.clone()),
            _ => storage.clone(),
        };
        let props = target_props(&stream(c, &format!("{base}/PrimaryTarget/Document")).unwrap_or_default());
        out.push(TargetConfig {
            name,
            storage: storage.clone(),
            family: props.family,
            description: props.description,
            model: props.model,
            hmi_type: None,
            resolution: props.resolution,
            download: props.download,
            splash_file: props.splash_file,
            other_values: props.other_values,
            drivers: drivers(c, &base),
        });
    }
    out
}

// ---------- Offline I/O Manager CRUD (Drivers / Equipment / Scan Groups) ----------

/// Familia de driver verificada byte a byte en el corpus real para alta offline de equipos.
const VERIFIED_MODBUS_TCP_DRIVER_ID: &str = "Schneider_Modbus_PDL_TCP";
const VERIFIED_MODBUS_TCP_PROTOCOL_ID: &str = "Schneider_Modbus_PCL_TCP";

fn lp_encode(s: &str) -> Vec<u8> {
    let body: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend(body);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DriverListEntry {
    name: String,
    manufacturer: String,
    driver_id: String,
    storage: String,
    flags: u32,
}

/// Stream `<io>/DriverList`: cabecera de 26 bytes (`u32 ver=6, u32 unk=0, u32 n, u32 ns_drv, u32 ns_eq, u32 ns_sg, u16 next_drv`)
/// seguida de `n` registros de 4 cadenas `lp_str` + `u32 flags`. Verificado byte a byte en todo el corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DriverListStream {
    version: u32,
    reserved: u32,
    ns_driver_group: u32,
    ns_equipment_group: u32,
    ns_scan_group_group: u32,
    next_driver_num: u16,
    entries: Vec<DriverListEntry>,
}

impl DriverListStream {
    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 26 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 6 {
            return None;
        }
        let reserved = u32_at(b, 4)?;
        let count = u32_at(b, 8)? as usize;
        let ns_driver_group = u32_at(b, 12)?;
        let ns_equipment_group = u32_at(b, 16)?;
        let ns_scan_group_group = u32_at(b, 20)?;
        let next_driver_num = u16_at(b, 24)?;
        let mut pos = 26;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (manufacturer, p2) = lp_at(b, p1)?;
            let (driver_id, p3) = lp_at(b, p2)?;
            let (storage, p4) = lp_at(b, p3)?;
            let flags = u32_at(b, p4)?;
            pos = p4 + 4;
            entries.push(DriverListEntry { name, manufacturer, driver_id, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, reserved, ns_driver_group, ns_equipment_group, ns_scan_group_group, next_driver_num, entries })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtocolListEntry {
    name: String,
    protocol_id: String,
    storage: String,
    flags: u32,
}

/// Stream `<io>/<DriverK>/ProtocolList`: cabecera de 10 bytes (`u32 ver=10, u32 n, u16 next_eq`)
/// seguida de `n` registros de 3 cadenas `lp_str` + `u32 flags`. Verificado byte a byte en todo el corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProtocolListStream {
    version: u32,
    next_equipment_num: u16,
    entries: Vec<ProtocolListEntry>,
}

impl ProtocolListStream {
    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 10 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 10 {
            return None;
        }
        let count = u32_at(b, 4)? as usize;
        let next_equipment_num = u16_at(b, 8)?;
        let mut pos = 10;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (protocol_id, p2) = lp_at(b, p1)?;
            let (storage, p3) = lp_at(b, p2)?;
            let flags = u32_at(b, p3)?;
            pos = p3 + 4;
            entries.push(ProtocolListEntry { name, protocol_id, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, next_equipment_num, entries })
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.next_equipment_num.to_le_bytes());
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.protocol_id));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceListEntry {
    name: String,
    storage: String,
    flags: u32,
}

/// Stream `<io>/<DriverK>/<EquipmentJ>/DeviceList`: cabecera de 11 bytes (`u32 ver∈{7,8}, u32 n, u16 next_sg, u8 flag`)
/// seguida de `n` registros de 2 cadenas `lp_str` (`name`, `storage`) + `u32 flags`. Verificado byte a byte en todo el corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceListStream {
    version: u32,
    next_scan_group_num: u16,
    flag: u8,
    entries: Vec<DeviceListEntry>,
}

impl DeviceListStream {
    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < 11 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if !matches!(version, 7 | 8) {
            return None;
        }
        let count = u32_at(b, 4)? as usize;
        let next_scan_group_num = u16_at(b, 8)?;
        let flag = b[10];
        let mut pos = 11;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let (name, p1) = lp_at(b, pos)?;
            let (storage, p2) = lp_at(b, p1)?;
            let flags = u32_at(b, p2)?;
            pos = p2 + 4;
            entries.push(DeviceListEntry { name, storage, flags });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self { version, next_scan_group_num, flag, entries })
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        out.extend(self.next_scan_group_num.to_le_bytes());
        out.push(self.flag);
        for e in &self.entries {
            out.extend(lp_encode(&e.name));
            out.extend(lp_encode(&e.storage));
            out.extend(e.flags.to_le_bytes());
        }
        out
    }
}

/// Stream `<io>/<DriverK>/<EquipmentJ>/<ScanGroupStorage>/DeviceProperties` (12 bytes):
/// `u32 ver=4`, `u32 scan_rate_ms` (p. ej. 250 = Medium), `u32 data_sharing` (0 = None).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DevicePropertiesStream {
    version: u32,
    scan_rate_ms: u32,
    data_sharing: u32,
}

impl DevicePropertiesStream {
    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != 12 {
            return None;
        }
        let version = u32_at(b, 0)?;
        if version != 4 {
            return None;
        }
        Some(Self { version, scan_rate_ms: u32_at(b, 4)?, data_sharing: u32_at(b, 8)? })
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend(self.version.to_le_bytes());
        out.extend(self.scan_rate_ms.to_le_bytes());
        out.extend(self.data_sharing.to_le_bytes());
        out
    }
}

/// Árbol completo de `/Services/NameServer` para lectura y mutación estructurada (añadir, renombrar, eliminar entradas).
#[derive(Debug, Clone, PartialEq, Eq)]
struct NsTreeNode {
    group: u32,
    kind: u16,
    entries: Vec<(u32, String)>,
    children: Vec<NsTreeNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NameServerTree {
    roots: Vec<NsTreeNode>,
    next_free_id: u32,
}

impl NameServerTree {
    fn parse(b: &[u8]) -> Option<Self> {
        fn parse_node(b: &[u8], i: usize, depth: usize) -> Option<(NsTreeNode, usize)> {
            if depth > 64 || u16_at(b, i)? != 1 {
                return None;
            }
            let group = u32_at(b, i + 2)?;
            let kind = u16_at(b, i + 6)?;
            let n = u16_at(b, i + 8)? as usize;
            let mut pos = i + 10;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let id = u32_at(b, pos)?;
                let (name, end) = lp_at(b, pos + 4)?;
                entries.push((id, name));
                pos = end;
            }
            let child_count = u16_at(b, pos)? as usize;
            pos += 2;
            let mut children = Vec::with_capacity(child_count);
            for _ in 0..child_count {
                let (child, end) = parse_node(b, pos, depth + 1)?;
                children.push(child);
                pos = end;
            }
            Some((NsTreeNode { group, kind, entries, children }, pos))
        }
        if u16_at(b, 0)? != 1 {
            return None;
        }
        let root_count = u16_at(b, 2)? as usize;
        let mut pos = 4;
        let mut roots = Vec::with_capacity(root_count);
        for _ in 0..root_count {
            let (node, end) = parse_node(b, pos, 0)?;
            roots.push(node);
            pos = end;
        }
        let next_free_id = u32_at(b, pos)?;
        Some(Self { roots, next_free_id })
    }

    fn encode(&self) -> Vec<u8> {
        fn write_node(n: &NsTreeNode, out: &mut Vec<u8>) {
            out.extend(1u16.to_le_bytes());
            out.extend(n.group.to_le_bytes());
            out.extend(n.kind.to_le_bytes());
            out.extend((n.entries.len() as u16).to_le_bytes());
            for (id, name) in &n.entries {
                out.extend(id.to_le_bytes());
                out.extend(lp_encode(name));
            }
            out.extend((n.children.len() as u16).to_le_bytes());
            for ch in &n.children {
                write_node(ch, out);
            }
        }
        let mut out = Vec::new();
        out.extend(1u16.to_le_bytes());
        out.extend((self.roots.len() as u16).to_le_bytes());
        for r in &self.roots {
            write_node(r, &mut out);
        }
        out.extend(self.next_free_id.to_le_bytes());
        out
    }

    fn find_group_mut(&mut self, group: u32) -> Option<&mut NsTreeNode> {
        fn rec(nodes: &mut [NsTreeNode], group: u32) -> Option<&mut NsTreeNode> {
            for n in nodes {
                if n.group == group {
                    return Some(n);
                }
                if let Some(found) = rec(&mut n.children, group) {
                    return Some(found);
                }
            }
            None
        }
        rec(&mut self.roots, group)
    }

    fn add_entry(&mut self, group: u32, name: &str) -> Result<u32, String> {
        let id = self.next_free_id;
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        if node.entries.iter().any(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            return Err(format!("ya existe «{name}» en el grupo {group} de NameServer"));
        }
        node.entries.push((id, name.to_owned()));
        self.next_free_id = id.checked_add(1).ok_or_else(|| "desbordamiento de next_free_id en NameServer".to_owned())?;
        Ok(id)
    }

    fn remove_entry_by_name(&mut self, group: u32, name: &str) -> Result<Option<(u32, String)>, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        if let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(name)) {
            Ok(Some(node.entries.remove(pos)))
        } else {
            Ok(None)
        }
    }

    fn rename_entry(&mut self, group: u32, old_name: &str, new_name: &str) -> Result<String, String> {
        let node = self.find_group_mut(group).ok_or_else(|| format!("grupo {group} no encontrado en NameServer"))?;
        let Some(pos) = node.entries.iter().position(|(_, existing)| existing.eq_ignore_ascii_case(old_name)) else {
            return Err(format!("«{old_name}» no encontrado en el grupo {group} de NameServer"));
        };
        if node.entries.iter().enumerate().any(|(idx, (_, existing))| idx != pos && existing.eq_ignore_ascii_case(new_name)) {
            return Err(format!("ya existe «{new_name}» en el grupo {group} de NameServer"));
        }
        let before = node.entries[pos].1.clone();
        node.entries[pos].1 = new_name.to_owned();
        Ok(before)
    }
}

/// Configuración de un grupo de escaneo (`DeviceList` + `<ScanGroup>/DeviceProperties`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupConfig {
    /// Nombre del grupo de escaneo (p. ej. `ModbusEquipment01SG01`).
    pub name: String,
    /// Carpeta OLE del grupo de escaneo (p. ej. `ScanGroup1` o `Grupo de escaneo1`).
    pub storage: String,
    /// Frecuencia de escaneo en milisegundos (`DeviceProperties` u32 @ +4; 250 = Medium).
    pub scan_rate_ms: Option<u32>,
    /// Campo `DataSharing` (`DeviceProperties` u32 @ +8; 0 = Disabled).
    pub data_sharing: Option<u32>,
}

/// Cambios offline sobre un grupo de escaneo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanGroupChanges {
    /// Nuevo nombre del grupo de escaneo (actualiza `DeviceList` y `/Services/NameServer`).
    #[serde(default)]
    pub new_name: Option<String>,
    /// Nueva frecuencia de escaneo en milisegundos (`1..=86_400_000`; actualiza `DeviceProperties`).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Petición para añadir/clonar un equipo offline bajo un driver verificado (`Schneider_Modbus_PDL_TCP`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentAdd {
    /// Nombre del driver existente en el target (sin distinguir mayúsculas/minúsculas).
    pub driver: String,
    /// Nombre del nuevo equipo (válido y único en `ProtocolList` y `NameServer`).
    pub name: String,
    /// Equipo existente del mismo driver del que clonar `ProtocolConfig` y `DeviceProperties` (por defecto, el primero).
    #[serde(default)]
    pub clone_from: Option<String>,
    /// IPv4 del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub ip_address: Option<String>,
    /// Puerto TCP del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub port: Option<u16>,
    /// Unit ID del nuevo equipo (Modbus TCP).
    #[serde(default)]
    pub unit_id: Option<u8>,
    /// Nombre del grupo de escaneo inicial (por defecto `<name>SG01`).
    #[serde(default)]
    pub scan_group_name: Option<String>,
    /// Frecuencia de escaneo inicial en ms (por defecto la de la plantilla o 250 ms).
    #[serde(default)]
    pub scan_rate_ms: Option<u32>,
}

/// Resultado de [`add_equipment_offline`].
#[derive(Debug, Clone, Serialize)]
pub struct OfflineEquipmentAddResult {
    pub driver: String,
    pub driver_storage: String,
    pub equipment: IoEquipmentConfig,
    pub scan_group: ScanGroupConfig,
    pub ns_equipment_id: u32,
    pub ns_scan_group_id: u32,
}

/// Resultado de [`remove_equipment_offline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineEquipmentRemoveResult {
    pub driver: String,
    pub equipment: String,
    pub storage: String,
    pub removed_scan_groups: Vec<String>,
}

/// Lee los grupos de escaneo de un equipo (`DeviceList` + `<sg>/DeviceProperties`).
pub fn read_scan_groups(c: &mut Cfb, target_storage: &str, driver_storage: &str, equipment_storage: &str) -> VijeoResult<Vec<ScanGroupConfig>> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let raw = stream(c, &format!("{epath}/DeviceList"))
        .ok_or_else(|| VijeoError::Refused(format!("el equipo «{epath}» no tiene DeviceList")))?;
    let dl = DeviceListStream::parse(&raw)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {epath}/DeviceList")))?;
    let mut out = Vec::with_capacity(dl.entries.len());
    for entry in dl.entries {
        let props = stream(c, &format!("{epath}/{}/DeviceProperties", entry.storage))
            .and_then(|b| DevicePropertiesStream::parse(&b));
        out.push(ScanGroupConfig {
            name: entry.name,
            storage: entry.storage,
            scan_rate_ms: props.map(|p| p.scan_rate_ms),
            data_sharing: props.map(|p| p.data_sharing),
        });
    }
    Ok(out)
}

/// Edita las propiedades verificadas de un grupo de escaneo (`scan_rate_ms` en `DeviceProperties` y/o
/// renombrado en `DeviceList` + `/Services/NameServer`). Valida todo antes de escribir.
pub fn edit_scan_group(
    c: &mut Cfb,
    target_storage: &str,
    driver_storage: &str,
    equipment_storage: &str,
    scan_group_name: &str,
    changes: &ScanGroupChanges,
) -> VijeoResult<Vec<ConfigChange>> {
    let new_name = changes.new_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if new_name.is_none() && changes.scan_rate_ms.is_none() {
        return Err(VijeoError::invalid("changes", "no indica ningún cambio (new_name o scan_rate_ms)"));
    }
    if let Some(n) = new_name {
        crate::validate::name("new_name", n)?;
    }
    if let Some(rate) = changes.scan_rate_ms {
        if !(1..=86_400_000).contains(&rate) {
            return Err(VijeoError::invalid("scan_rate_ms", "scan_rate_ms fuera de rango (1..=86400000)"));
        }
    }

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let epath = format!("{io}/{driver_storage}/{equipment_storage}");
    let dl_path = format!("{epath}/DeviceList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el equipo «{epath}» no tiene DeviceList")))?;
    let mut dl = DeviceListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let target_sg = scan_group_name.trim();
    let idx = dl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(target_sg))
        .ok_or_else(|| VijeoError::invalid("scan_group_name", format!("no existe el grupo de escaneo «{target_sg}» en {epath}")))?;

    let sg_storage = dl.entries[idx].storage.clone();
    let old_name = dl.entries[idx].name.clone();
    let mut writes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut out = Vec::new();

    if let Some(rate) = changes.scan_rate_ms {
        let props_path = format!("{epath}/{sg_storage}/DeviceProperties");
        let raw_props = stream(c, &props_path)
            .ok_or_else(|| VijeoError::Refused(format!("el grupo de escaneo «{old_name}» no tiene DeviceProperties")))?;
        let mut props = DevicePropertiesStream::parse(&raw_props)
            .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {props_path}")))?;
        if props.scan_rate_ms != rate {
            let before = props.scan_rate_ms;
            props.scan_rate_ms = rate;
            writes.push((props_path, props.encode()));
            out.push(ConfigChange {
                item: old_name.clone(),
                field: "scan_rate_ms".into(),
                before: Some(before.to_string()),
                after: rate.to_string(),
            });
        }
    }

    if let Some(nn) = new_name {
        if dl.entries.iter().enumerate().any(|(i, e)| i != idx && e.name.eq_ignore_ascii_case(nn)) {
            return Err(VijeoError::invalid("new_name", format!("ya existe un grupo de escaneo «{nn}» en {epath}")));
        }
        if old_name != nn {
            let raw_drv_list = stream(c, &format!("{io}/DriverList"))
                .ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
            let drv_list = DriverListStream::parse(&raw_drv_list)
                .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {io}/DriverList")))?;
            let raw_ns = stream(c, "/Services/NameServer")
                .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
            let mut ns = NameServerTree::parse(&raw_ns)
                .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;
            ns.rename_entry(drv_list.ns_scan_group_group, &old_name, nn)
                .map_err(|e| VijeoError::invalid("new_name", e))?;
            let ns_bytes = ns.encode();
            if parse_name_server(&ns_bytes).is_none() {
                return Err(VijeoError::Internal("NameServer quedó ilegible tras renombrar el grupo de escaneo".into()));
            }
            dl.entries[idx].name = nn.to_owned();
            writes.push((dl_path, dl.encode()));
            writes.push(("/Services/NameServer".into(), ns_bytes));
            out.push(ConfigChange {
                item: old_name.clone(),
                field: "name".into(),
                before: Some(old_name),
                after: nn.to_owned(),
            });
        }
    }

    for (path, bytes) in writes {
        write_stream(c, &path, &bytes)?;
    }
    Ok(out)
}

/// Añade (o clona) un equipo offline bajo un driver existente verificado (`Schneider_Modbus_PDL_TCP`).
/// Actualiza `ProtocolList`, crea la carpeta `EquipmentJ` + `ProtocolConfig` + `DeviceList` +
/// `ScanGroup1/DeviceProperties`, y registra equipo y grupo de escaneo en `/Services/NameServer`.
/// Rechaza de forma limpia cualquier familia de driver no verificada en el corpus.
pub fn add_equipment_offline(c: &mut Cfb, target_storage: &str, req: &OfflineEquipmentAdd) -> VijeoResult<OfflineEquipmentAddResult> {
    let eq_name = req.name.trim();
    crate::validate::name("name", eq_name)?;
    let default_sg = format!("{eq_name}SG01");
    let sg_name = req.scan_group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&default_sg);
    crate::validate::name("scan_group_name", sg_name)?;
    if let Some(rate) = req.scan_rate_ms {
        if !(1..=86_400_000).contains(&rate) {
            return Err(VijeoError::invalid("scan_rate_ms", "scan_rate_ms fuera de rango (1..=86400000)"));
        }
    }
    if req.port == Some(0) {
        return Err(VijeoError::invalid("port", "el puerto no puede ser 0"));
    }
    let ip_override = req.ip_address.as_deref().map(|v| parse_ipv4("ip_address", v, false)).transpose()?;

    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(req.driver.trim()))
        .ok_or_else(|| VijeoError::invalid("driver", format!("no existe el driver «{}» en {target_storage}", req.driver.trim())))?;

    if drv.driver_id != VERIFIED_MODBUS_TCP_DRIVER_ID {
        return Err(VijeoError::Refused(format!(
            "el alta offline de equipos sólo está verificada para {VERIFIED_MODBUS_TCP_DRIVER_ID}; se rechaza la familia no verificada «{}» (driver «{}»)",
            drv.driver_id, drv.name
        )));
    }

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("el driver «{}» no tiene ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {pl_path}")))?;

    if pl.entries.iter().any(|e| e.name.eq_ignore_ascii_case(eq_name)) {
        return Err(VijeoError::invalid("name", format!("ya existe un equipo «{eq_name}» en el driver «{}»", drv.name)));
    }

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;

    // Resolver plantilla de equipo (clone_from explícito o primero existente; o valores por defecto verificados VD6.3).
    let template_entry = match req.clone_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => Some(
            pl.entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(src))
                .ok_or_else(|| VijeoError::invalid("clone_from", format!("no existe el equipo plantilla «{src}» en «{}»", drv.name)))?,
        ),
        None => pl.entries.first(),
    };

    let (mut pcfg_bytes, dev_list_ver, mut dev_props) = if let Some(tpl) = template_entry {
        if tpl.protocol_id != VERIFIED_MODBUS_TCP_PROTOCOL_ID {
            return Err(VijeoError::Refused(format!(
                "el equipo plantilla «{}» usa un protocolo no verificado «{}»",
                tpl.name, tpl.protocol_id
            )));
        }
        let tpl_path = format!("{dpath}/{}", tpl.storage);
        let pcfg = stream(c, &format!("{tpl_path}/ProtocolConfig"))
            .ok_or_else(|| VijeoError::Refused(format!("el equipo plantilla «{}» no tiene ProtocolConfig", tpl.name)))?;
        if versioned_text(&pcfg).filter(|s| !s.is_empty()).is_none() {
            return Err(VijeoError::Refused(format!("no se reconoce el ProtocolConfig de la plantilla «{}»", tpl.name)));
        }
        let tpl_dl = stream(c, &format!("{tpl_path}/DeviceList")).and_then(|b| DeviceListStream::parse(&b));
        let ver = tpl_dl.as_ref().map(|d| d.version).unwrap_or(8);
        let props = tpl_dl
            .as_ref()
            .and_then(|d| d.entries.first())
            .and_then(|sg| stream(c, &format!("{tpl_path}/{}/DeviceProperties", sg.storage)))
            .and_then(|b| DevicePropertiesStream::parse(&b))
            .unwrap_or(DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 });
        (pcfg, ver, props)
    } else {
        // Defaults verificados en VD6.3 (McpCarpetas / EZEIZA_SET3): ver=8, Modbus TCP estándar, modo IEC 0 (stored=3).
        let mut pcfg = 8u32.to_le_bytes().to_vec();
        pcfg.extend(lp_encode("[4]T:0:0.0.0.0:502:255:0:0.0.0.0:120:1:6:3:0:0:0"));
        pcfg.extend([3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        (pcfg, 8u32, DevicePropertiesStream { version: 4, scan_rate_ms: 250, data_sharing: 0 })
    };

    if let Some(rate) = req.scan_rate_ms {
        dev_props.scan_rate_ms = rate;
    }

    if ip_override.is_some() || req.port.is_some() || req.unit_id.is_some() {
        let cur_addr = versioned_text(&pcfg_bytes)
            .ok_or_else(|| VijeoError::Refused("no se pudo leer la dirección base del ProtocolConfig".into()))?;
        let new_addr = edit_equipment_address(&cur_addr, true, ip_override.as_deref(), req.port, req.unit_id)
            .map_err(|e| VijeoError::invalid("address", e))?;
        pcfg_bytes = with_protocol_text(&pcfg_bytes, &new_addr)
            .ok_or_else(|| VijeoError::Refused("no se pudo reescribir ProtocolConfig".into()))?;
    }

    // Registrar en NameServer (valida duplicados antes de tocar el CFB).
    let ns_equipment_id = ns
        .add_entry(drv_list.ns_equipment_group, eq_name)
        .map_err(|e| VijeoError::invalid("name", e))?;
    let ns_scan_group_id = ns
        .add_entry(drv_list.ns_scan_group_group, sg_name)
        .map_err(|e| VijeoError::invalid("scan_group_name", e))?;
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer quedó ilegible tras añadir el equipo".into()));
    }

    // Calcular siguiente carpeta Equipment<J> sin colisiones.
    let max_existing = pl
        .entries
        .iter()
        .filter_map(|e| e.storage.strip_prefix("Equipment")?.parse::<u16>().ok())
        .chain(numbered(c, &dpath, "Equipment").iter().filter_map(|s| s.strip_prefix("Equipment")?.parse::<u16>().ok()))
        .max()
        .unwrap_or(0);
    let next_num = pl.next_equipment_num.max(max_existing.saturating_add(1)).max(1);
    let eq_storage = format!("Equipment{next_num}");
    pl.next_equipment_num = next_num
        .checked_add(1)
        .ok_or_else(|| VijeoError::Refused("desbordamiento de contador Equipment en ProtocolList".into()))?;
    pl.entries.push(ProtocolListEntry {
        name: eq_name.to_owned(),
        protocol_id: VERIFIED_MODBUS_TCP_PROTOCOL_ID.to_owned(),
        storage: eq_storage.clone(),
        flags: 0,
    });

    let sg_storage = "ScanGroup1".to_owned();
    let new_dev_list = DeviceListStream {
        version: dev_list_ver,
        next_scan_group_num: 2,
        flag: 0,
        entries: vec![DeviceListEntry { name: sg_name.to_owned(), storage: sg_storage.clone(), flags: 0 }],
    };

    let eq_dir = format!("{dpath}/{eq_storage}");
    let sg_dir = format!("{eq_dir}/{sg_storage}");
    c.create_storage_all(&sg_dir)
        .map_err(|e| VijeoError::Internal(format!("no se pudo crear {sg_dir}: {e}")))?;
    write_stream(c, &format!("{eq_dir}/ProtocolConfig"), &pcfg_bytes)?;
    write_stream(c, &format!("{eq_dir}/DeviceList"), &new_dev_list.encode())?;
    write_stream(c, &format!("{sg_dir}/DeviceProperties"), &dev_props.encode())?;
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    let address = versioned_text(&pcfg_bytes).filter(|s| !s.is_empty());
    let (ip_address, port, unit_id) = address
        .as_deref()
        .map(|a| equipment_address(a, Some(VERIFIED_MODBUS_TCP_PROTOCOL_ID)))
        .unwrap_or_default();

    Ok(OfflineEquipmentAddResult {
        driver: drv.name.clone(),
        driver_storage: drv.storage.clone(),
        equipment: IoEquipmentConfig {
            name: eq_name.to_owned(),
            protocol_id: Some(VERIFIED_MODBUS_TCP_PROTOCOL_ID.to_owned()),
            storage: eq_storage,
            address,
            ip_address,
            port,
            unit_id,
            scan_groups: vec![sg_storage.clone()],
            scan_group_details: Vec::new(),
        },
        scan_group: ScanGroupConfig {
            name: sg_name.to_owned(),
            storage: sg_storage,
            scan_rate_ms: Some(dev_props.scan_rate_ms),
            data_sharing: Some(dev_props.data_sharing),
        },
        ns_equipment_id,
        ns_scan_group_id,
    })
}

/// Elimina un equipo offline de un driver existente: actualiza `ProtocolList`, borra la carpeta
/// `EquipmentJ` (con todos sus `ScanGroupK`) y quita el equipo y sus grupos de escaneo de `/Services/NameServer`.
/// Valida todos los streams antes de mutar el fichero.
pub fn remove_equipment_offline(
    c: &mut Cfb,
    target_storage: &str,
    driver_name: &str,
    equipment_name: &str,
) -> VijeoResult<OfflineEquipmentRemoveResult> {
    let base = format!("/Targets/{target_storage}");
    let io = io_path(c, &base);
    let dl_path = format!("{io}/DriverList");
    let raw_dl = stream(c, &dl_path).ok_or_else(|| VijeoError::Refused(format!("el target «{target_storage}» no tiene DriverList")))?;
    let drv_list = DriverListStream::parse(&raw_dl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {dl_path}")))?;

    let drv = drv_list
        .entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(driver_name.trim()))
        .ok_or_else(|| VijeoError::invalid("driver", format!("no existe el driver «{}» en {target_storage}", driver_name.trim())))?;

    let dpath = format!("{io}/{}", drv.storage);
    let pl_path = format!("{dpath}/ProtocolList");
    let raw_pl = stream(c, &pl_path).ok_or_else(|| VijeoError::Refused(format!("el driver «{}» no tiene ProtocolList", drv.name)))?;
    let mut pl = ProtocolListStream::parse(&raw_pl)
        .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {pl_path}")))?;

    let eq_idx = pl
        .entries
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(equipment_name.trim()))
        .ok_or_else(|| VijeoError::invalid("equipment", format!("no existe el equipo «{}» en el driver «{}»", equipment_name.trim(), drv.name)))?;

    let eq_entry = pl.entries[eq_idx].clone();
    let eq_dir = format!("{dpath}/{}", eq_entry.storage);

    let sg_names: Vec<String> = match stream(c, &format!("{eq_dir}/DeviceList")) {
        Some(raw) => DeviceListStream::parse(&raw)
            .ok_or_else(|| VijeoError::Refused(format!("no se reconoce el formato binario de {eq_dir}/DeviceList")))?
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect(),
        None => Vec::new(),
    };

    let raw_ns = stream(c, "/Services/NameServer")
        .ok_or_else(|| VijeoError::Internal("el .SwxCF no tiene /Services/NameServer".into()))?;
    let mut ns = NameServerTree::parse(&raw_ns)
        .ok_or_else(|| VijeoError::Refused("no se reconoce el formato de /Services/NameServer".into()))?;

    ns.remove_entry_by_name(drv_list.ns_equipment_group, &eq_entry.name)
        .map_err(VijeoError::Refused)?;
    for sg in &sg_names {
        ns.remove_entry_by_name(drv_list.ns_scan_group_group, sg)
            .map_err(VijeoError::Refused)?;
    }
    let ns_bytes = ns.encode();
    if parse_name_server(&ns_bytes).is_none() {
        return Err(VijeoError::Internal("NameServer quedó ilegible tras eliminar el equipo".into()));
    }

    pl.entries.remove(eq_idx);
    if c.is_storage(&eq_dir) {
        c.remove_storage_all(&eq_dir)
            .map_err(|e| VijeoError::Internal(format!("no se pudo borrar {eq_dir}: {e}")))?;
    }
    write_stream(c, &pl_path, &pl.encode())?;
    write_stream(c, "/Services/NameServer", &ns_bytes)?;

    Ok(OfflineEquipmentRemoveResult {
        driver: drv.name.clone(),
        equipment: eq_entry.name,
        storage: eq_entry.storage,
        removed_scan_groups: sg_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lp(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let mut out = ((v.len()) as u32).to_le_bytes().to_vec();
        out.append(&mut v);
        out
    }

    fn mfc(s: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE, 0xFF, s.encode_utf16().count() as u8];
        out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    #[test]
    fn driver_list_records() {
        // Cabecera real de DriverList (6 u32 + u16) seguida de un registro.
        let mut b = vec![6, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0x3c, 0, 0, 0, 0x3e, 0, 0, 0, 0x40, 0, 0, 0, 6, 0];
        for s in ["ModbusTCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver2"] {
            b.extend(lp(s));
        }
        b.extend([0, 0, 0, 0]);
        assert_eq!(records(&b, "Driver"), vec![vec!["ModbusTCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver2"]]);
    }

    #[test]
    fn protocol_list_records() {
        let mut b = vec![0x0a, 0, 0, 0, 2, 0, 0, 0, 0x12, 0];
        for s in ["PROYC_Modbus", "Schneider_Modbus_PCL_TCP", "Equipment2"] {
            b.extend(lp(s));
        }
        b.extend([0, 0, 0, 0]);
        for s in ["VFD_EEMBC01A", "Schneider_Modbus_PCL_TCP", "Equipment3"] {
            b.extend(lp(s));
        }
        let r = records(&b, "Equipment");
        assert_eq!(r.len(), 2);
        assert_eq!(r[1], vec!["VFD_EEMBC01A", "Schneider_Modbus_PCL_TCP", "Equipment3"]);
    }

    #[test]
    fn equipment_addresses() {
        let p = Some("Schneider_Modbus_PCL_TCP");
        assert_eq!(equipment_address("[4]T:0:172.20.10.167:502:255:0:0.0.0.0:120:1:6:3:1", p), (Some("172.20.10.167".into()), Some(502), Some(255)));
        assert_eq!(equipment_address("[4]T:0:10.20.30.82:502:254:1:10.20.30.1:120:1:6:2:1:0", p), (Some("10.20.30.82".into()), Some(502), Some(254)));
        assert_eq!(equipment_address("[4]T:0:10.0.0.1:502:7", Some("Other_TCP")), (Some("10.0.0.1".into()), Some(502), None));
        assert_eq!(equipment_address("[2]S:1:9600", p), (None, None, None));
    }

    #[test]
    fn driver_settings() {
        let s = settings("TXWait=3\r\nBaudRate=19200\r\nDLMName=Modbus.dlm\r\n");
        assert_eq!(s.get("BaudRate").map(String::as_str), Some("19200"));
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn ipc_documents_are_labelled_by_model() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        // Cadenas de un HMIRSO (Model_IPC_RACK_RSO) recién creado.
        assert!(is_labelled(&v(&["iPC Series", "", "Model_IPC_RACK_RSO", "0.0.0.0", "255.255.0.0", "0.0.0.0", "", "COM1"])));
        assert!(is_labelled(&v(&["iPC Series", "", "TARGET_HMI_P6", "0.0.0.0", "255.255.0.0", "0.0.0.0", "", "COM1"])), "Harmony P6");
        assert!(!is_labelled(&v(&["iPC Series", "Model_IPC_RACK_RSO", "0.0.0.0", "255.255.0.0", "0.0.0.0", "COM1", "", ""])), "sin descripción no encaja");
        assert!(!is_labelled(&v(&["Algo", "", "Otra cosa", "0.0.0.0", "", "", "", ""])));
    }

    #[test]
    fn target_document() {
        // Forma de PrimaryTarget\Document (Packaging_TempCtrl_HW_M221, HMIGTO4310).
        let mut d = vec![0x4d, 0, 0, 0];
        d.extend(mfc("Target_HMIGTO"));
        d.extend(mfc(""));
        d.extend([7, 0]);
        d.extend(mfc("Model_HMIGTO4310"));
        d.extend([2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0]);
        for s in ["192.168.100.10", "255.255.255.0", "0.0.0.0"] {
            d.extend(mfc(s));
        }
        // ProyectoB (HMIGTO6310): 800x600.
        d.extend([1, 0, 0, 0, 0, 0, 0x20, 3, 0x58, 2, 0x70, 0x17, 0, 0]);
        d.extend(mfc("G:\\"));
        d.extend([0; 12]);
        d.extend(mfc("COM1"));
        d.extend([0x80, 0x25, 0, 0, 8, 0, 0, 0]);
        d.extend(mfc("splash.jpg"));
        d.extend(mfc("pool.ntp.org"));
        let p = target_props(&d);
        assert_eq!(p.family.as_deref(), Some("Target_HMIGTO"));
        assert_eq!(p.description, None);
        assert_eq!(p.model.as_deref(), Some("Model_HMIGTO4310"));
        assert_eq!(p.resolution.as_deref(), Some("800x600"));
        assert_eq!(p.download.ip_address.as_deref(), Some("192.168.100.10"));
        assert_eq!(p.download.subnet_mask.as_deref(), Some("255.255.255.0"));
        assert_eq!(p.download.path.as_deref(), Some("G:\\"));
        assert_eq!(p.download.serial_port.as_deref(), Some("COM1"));
        assert_eq!(p.download.baud_rate, Some(9600));
        assert_eq!(p.splash_file.as_deref(), Some("splash.jpg"));
        assert_eq!(p.other_values, vec!["pool.ntp.org"]);
    }

    #[test]
    fn mfc_encoding_round_trips() {
        let long = "x".repeat(300);
        for s in ["", "10.0.0.1", "Subestaciónes", long.as_str()] {
            let mut b = mfc_encode(s);
            b.extend([1, 2, 3]);
            assert_eq!(mfc_spans(&b), vec![(s.to_owned(), 0, b.len() - 3)], "{}", s.len());
        }
    }

    #[test]
    fn edits_equipment_addresses() {
        let a = "[4]T:0:10.0.0.101:502:255:0:0.0.0.0:120:1:6:3:0:0:0";
        assert_eq!(edit_equipment_address(a, true, Some("10.0.0.7"), None, None).unwrap(), "[4]T:0:10.0.0.7:502:255:0:0.0.0.0:120:1:6:3:0:0:0");
        assert_eq!(edit_equipment_address(a, true, None, Some(5020), Some(1)).unwrap(), "[4]T:0:10.0.0.101:5020:1:0:0.0.0.0:120:1:6:3:0:0:0");
        assert!(edit_equipment_address(a, false, None, Some(502), None).is_err(), "puerto fuera de Modbus TCP");
        assert_eq!(edit_equipment_address("[2]X:10.0.0.1:7", false, Some("10.0.0.2"), None, None).unwrap(), "[2]X:10.0.0.2:7");
        assert!(edit_equipment_address("[2]S:1:9600", true, Some("10.0.0.2"), None, None).is_err(), "sin IP");
        assert!(edit_equipment_address("[4]T:0:10.0.0.1", true, None, Some(502), None).is_err(), "sin puerto detrás de la IP");
    }

    #[test]
    fn rewrites_protocol_config_keeping_the_tail() {
        // Forma real (SET03, Equipment2): versión 8, cadena con su 0, modo IEC 3, cadena vacía y contador.
        let mut b = vec![8, 0, 0, 0];
        b.extend(lp("[4]T:0:10.0.0.101:502:255"));
        let tail = [3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        b.extend(tail);
        let n = with_protocol_text(&b, "[4]T:0:192.168.10.20:502:1").unwrap();
        assert_eq!(versioned_text(&n).as_deref(), Some("[4]T:0:192.168.10.20:502:1"));
        assert_eq!(&n[..4], &[8, 0, 0, 0]);
        assert!(n.ends_with(&tail));
        assert_eq!(n.len(), b.len() + 2, "un carácter más (+3 de la IP, −2 del unit ID)");
    }

    #[test]
    fn ipv4_and_masks() {
        assert_eq!(parse_ipv4("f", " 10.0.0.1 ", false).unwrap(), "10.0.0.1");
        assert!(parse_ipv4("f", "10.0.0", false).is_err());
        assert!(parse_ipv4("f", "10.0.0.256", false).is_err());
        assert!(parse_ipv4("f", "255.255.252.0", true).is_ok());
        assert!(parse_ipv4("f", "255.0.255.0", true).is_err());
    }

    /// `.SwxCF` mínimo con un target (propiedades de descarga y luego `tail`) y un driver Modbus TCP con dos equipos.
    fn sample_swx(tail: &[&str]) -> Cfb {
        use std::io::Write;
        let mut c = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        let mut doc = vec![0x53, 0, 0, 0];
        for s in ["Target_HMIGTU", "Subestaciónes"] {
            doc.extend(mfc(s));
        }
        doc.extend([3, 0]);
        doc.extend(mfc("Model_HMIG3U"));
        doc.extend([0x2d, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        for s in ["10.0.0.125", "255.255.255.0", "0.0.0.0"] {
            doc.extend(mfc(s));
        }
        doc.extend([1, 0, 0, 0, 0, 0, 0, 4, 0, 3, 0x70, 0x17, 0, 0]);
        for s in ["E:\\", "COM2"] {
            doc.extend(mfc(s));
        }
        doc.extend([0x80, 0x25, 0, 0]);
        for s in tail {
            doc.extend(mfc(s));
            doc.extend([0, 0]);
        }
        let io = "/Targets/Target 1/Component 2";
        c.create_storage_all(format!("{io}/Driver4/Equipment2/ScanGroup1")).unwrap();
        c.create_storage_all(format!("{io}/Driver4/Equipment3")).unwrap();
        c.create_storage_all("/Targets/Target 1/PrimaryTarget").unwrap();
        let mut put = |p: &str, b: &[u8]| c.create_stream(p).unwrap().write_all(b).unwrap();
        put("/Targets/Target 1/PrimaryTarget/Document", &doc);
        let mut dl = vec![0; 8];
        for s in ["MODBUS_TCP", "Schneider Electric Industries SAS", "Schneider_Modbus_PDL_TCP", "Driver4"] {
            dl.extend(lp(s));
        }
        put(&format!("{io}/DriverList"), &dl);
        let mut pl = vec![0; 4];
        for s in ["PLC_MT", "Schneider_Modbus_PCL_TCP", "Equipment2", "PM3", "Schneider_Modbus_PCL_TCP", "Equipment3"] {
            pl.extend(lp(s));
        }
        put(&format!("{io}/Driver4/ProtocolList"), &pl);
        for (eq, addr) in [("Equipment2", "[4]T:0:10.0.0.101:502:255:0:0.0.0.0:120:1:6:3:0:0:0"), ("Equipment3", "[4]T:0:10.0.0.151:502:2:0:0.0.0.0:120:1:4:3:1:0:0")] {
            let mut b = vec![8, 0, 0, 0];
            b.extend(lp(addr));
            b.extend([3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            put(&format!("{io}/Driver4/{eq}/ProtocolConfig"), &b);
        }
        let bytes = into_bytes(c).unwrap();
        cfb::CompoundFile::open(Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn edits_a_target_and_reads_back_what_was_expected() {
        // Como un GTU: detrás, la segunda Ethernet, con otra IP, que no se toca.
        let mut c = sample_swx(&["0.0.0.0", "192.168.1.125", "0.0.0.0", "255.255.0.0", "0.0.0.0"]);
        let before = read_targets(&mut c, None).remove(0);
        assert_eq!(before.download.ip_address.as_deref(), Some("10.0.0.125"));
        let changes = TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some("192.168.100.200".into()), subnet_mask: Some("255.255.255.0".into()), default_gateway: Some("192.168.100.1".into()) }),
            equipment: vec![
                EquipmentChanges { name: "plc_mt".into(), ip_address: Some("192.168.100.10".into()), unit_id: Some(1), ..Default::default() },
                EquipmentChanges { name: "PM3".into(), port: Some(502), ..Default::default() },
            ],
        };
        let edit = edit_target(&mut c, &before, &changes, true).unwrap();
        // La máscara ya era esa y PM3 ya usaba el 502: no cuentan.
        let fields: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(fields, [("download", "ip_address"), ("download", "default_gateway"), ("MODBUS_TCP/PLC_MT", "address")]);
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());
        assert_eq!(after.download.ip_address.as_deref(), Some("192.168.100.200"));
        assert_eq!(after.download.default_gateway.as_deref(), Some("192.168.100.1"));
        assert_eq!(after.download.path.as_deref(), Some("E:\\"), "lo que sigue no se mueve");
        assert_eq!(after.download.baud_rate, Some(9600));
        assert_eq!(after.resolution, before.resolution);
        assert_eq!(after.other_values, before.other_values);
        let eq = &after.drivers[0].equipment[0];
        assert_eq!((eq.ip_address.as_deref(), eq.port, eq.unit_id), (Some("192.168.100.10"), Some(502), Some(1)));
        assert_eq!(after.drivers[0].equipment[1].address, before.drivers[0].equipment[1].address);

        // Errores: no se escribe nada.
        for bad in [
            EquipmentChanges { name: "NoExiste".into(), ip_address: Some("10.0.0.1".into()), ..Default::default() },
            EquipmentChanges { name: "PM3".into(), ..Default::default() },
            EquipmentChanges { name: "PM3".into(), ip_address: Some("10.0.0.300".into()), ..Default::default() },
        ] {
            let ch = TargetConfigChanges { download: None, equipment: vec![bad] };
            assert!(edit_target(&mut c, &after, &ch, true).is_err());
        }
        let twice = TargetConfigChanges { download: None, equipment: vec![EquipmentChanges { name: "PM3".into(), unit_id: Some(9), ..Default::default() }; 2] };
        assert!(edit_target(&mut c, &after, &twice, true).is_err());
        assert_eq!(serde_json::to_value(read_targets(&mut c, None)).unwrap(), serde_json::to_value([&after]).unwrap());

        // La puerta se valida contra la otra red (192.168.1.125/16), no contra la de descarga.
        let gw = |g: &str| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { default_gateway: Some(g.into()), ..Default::default() }),
            equipment: vec![],
        };
        let err = edit_target(&mut c, &after, &gw("10.0.0.1"), true).err().unwrap().to_string();
        assert!(err.contains("1126") && err.contains("192.168.1.125/255.255.0.0"), "{err}");
        let e = edit_target(&mut c, &after, &gw("192.168.100.254"), true).unwrap();
        assert!(e.changes.iter().all(|x| x.item == "download"), "la otra red no se toca");
    }

    #[test]
    fn keeps_eth2_of_dual_ethernet_targets_with_the_download_ip() {
        // Como PROYC (HMIG3U): la ETH2 tiene la misma IP que la descarga, con otra puerta y otra máscara.
        let tail = ["0.0.0.0", "10.0.0.125", "111.111.111.111", "255.255.0.0", "0.0.0.0", "pool.ntp.org"];
        let mut c = sample_swx(&tail);
        let before = read_targets(&mut c, None).remove(0);
        let dl = TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some("10.0.0.126".into()), ..Default::default() }),
            equipment: vec![],
        };
        let edit = edit_target(&mut c, &before, &dl, true).unwrap();
        let got: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(got, [("download", "ip_address")]);
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(after.other_values, tail, "la ETH2 queda igual");
        assert_eq!(after.download.ip_address.as_deref(), Some("10.0.0.126"));

        // La puerta se sigue validando contra la ETH2 (10.0.0.125/16).
        let gw = |g: &str| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { default_gateway: Some(g.into()), ..Default::default() }),
            equipment: vec![],
        };
        assert!(edit_target(&mut c, &after, &gw("172.16.0.1"), true).is_err());
        assert!(edit_target(&mut c, &after, &gw("10.0.200.1"), true).is_ok());

        // El mismo fichero en un modelo de una sola Ethernet sí se trata como copia.
        let e = edit_target(&mut sample_swx(&tail), &before, &dl, false).unwrap();
        assert!(e.changes.iter().any(|x| x.item == "ethernet" && x.field == "ip_address"));
    }

    #[test]
    fn updates_the_network_copy_of_single_ethernet_targets() {
        // Como el STO del ejemplo Modbus: la copia (IP, puerta, máscara) repite la de descarga.
        let mut c = sample_swx(&["0.0.0.0", "10.0.0.125", "0.0.0.0", "255.255.255.0", "0.0.0.0", "pool.ntp.org"]);
        let before = read_targets(&mut c, None).remove(0);
        let dl = |ip: &str, mask: Option<&str>| TargetConfigChanges {
            download: Some(vijeo_core::DownloadChanges { ip_address: Some(ip.into()), subnet_mask: mask.map(Into::into), default_gateway: Some("172.16.0.1".into()) }),
            equipment: vec![],
        };
        let edit = edit_target(&mut c, &before, &dl("172.16.0.20", Some("255.255.0.0")), false).unwrap();
        let got: Vec<(&str, &str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str(), x.after.as_str())).collect();
        assert_eq!(
            got,
            [
                ("download", "ip_address", "172.16.0.20"),
                ("download", "subnet_mask", "255.255.0.0"),
                ("download", "default_gateway", "172.16.0.1"),
                ("ethernet", "ip_address", "172.16.0.20"),
                ("ethernet", "default_gateway", "172.16.0.1"),
                ("ethernet", "subnet_mask", "255.255.0.0"),
            ]
        );
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(after.other_values, ["0.0.0.0", "172.16.0.20", "172.16.0.1", "255.255.0.0", "0.0.0.0", "pool.ntp.org"]);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());

        // Con la máscara sin cambiar, la copia toma la de descarga actual.
        let edit = edit_target(&mut c, &after, &dl("172.16.0.21", None), false).unwrap();
        let got: Vec<(&str, &str)> = edit.changes.iter().map(|x| (x.item.as_str(), x.field.as_str())).collect();
        assert_eq!(got, [("download", "ip_address"), ("ethernet", "ip_address")]);
    }

    fn ns_node(group: u32, entries: &[(u32, &str)], children: &[Vec<u8>]) -> Vec<u8> {
        let mut b = 1u16.to_le_bytes().to_vec();
        b.extend(group.to_le_bytes());
        b.extend(3u16.to_le_bytes());
        b.extend((entries.len() as u16).to_le_bytes());
        for (id, name) in entries {
            b.extend(id.to_le_bytes());
            b.extend(lp(name));
        }
        b.extend((children.len() as u16).to_le_bytes());
        children.iter().for_each(|ch| b.extend(ch));
        b
    }

    #[test]
    fn parses_name_server() {
        // Dos raíces (la primera con los targets y dos hijos), el siguiente id libre y basura de un guardado anterior.
        let mut ns = vec![1, 0, 2, 0];
        ns.extend(ns_node(1, &[(1, "HMIs"), (2, "Otro")], &[ns_node(0x10, &[(5, "MODBUS")], &[]), ns_node(0x11, &[(6, "PLC")], &[])]));
        ns.extend(ns_node(2, &[], &[]));
        ns.extend(21u32.to_le_bytes());
        ns.extend([0xAB; 6]);
        let nodes = parse_name_server(&ns).unwrap();
        assert_eq!(nodes, [vec!["HMIs".to_owned(), "Otro".to_owned()], vec!["MODBUS".to_owned()], vec!["PLC".to_owned()], vec![]]);
        let mut bad = ns.clone();
        bad[0] = 2;
        assert!(parse_name_server(&bad).is_none());
        assert!(parse_name_server(&ns[..ns.len() - 10]).is_none(), "sin el siguiente id");
    }

    #[test]
    fn edits_eth2_driver_config_extended_protocol_props_and_rename() {
        use std::io::Write;
        // Partimos de sample_swx con ETH2, DriverConfig, NameServer y un equipo serie adicional.
        let mut c = sample_swx(&["0.0.0.0", "192.168.1.125", "0.0.0.0", "255.255.0.0", "0.0.0.0"]);
        let io = "/Targets/Target 1/Component 2";
        // DriverConfig para Driver4
        let mut dcfg = 10u32.to_le_bytes().to_vec();
        dcfg.extend(lp("BaudRate=19200\r\nPLCPort=COM1:\r\nParity=2\r\n"));
        dcfg.extend([0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        c.create_stream(format!("{io}/Driver4/DriverConfig")).unwrap().write_all(&dcfg).unwrap();
        // Driver5 serie (Modbus RTU)
        c.create_storage_all(format!("{io}/Driver5/Equipment1")).unwrap();
        let mut dl = vec![0; 8];
        for s in [
            "MODBUS_TCP",
            "Schneider Electric Industries SAS",
            "Schneider_Modbus_PDL_TCP",
            "Driver4",
            "MODBUS_RTU",
            "Schneider Electric Industries SAS",
            "Schneider_ModBus_PDL_ModBus_SIO",
            "Driver5",
        ] {
            dl.extend(lp(s));
        }
        c.create_stream(format!("{io}/DriverList")).unwrap().write_all(&dl).unwrap();
        let mut pl5 = vec![0; 4];
        for s in ["VFD_RTU", "Schneider_ModBus_PCL_ModBus_SIO", "Equipment1"] {
            pl5.extend(lp(s));
        }
        c.create_stream(format!("{io}/Driver5/ProtocolList")).unwrap().write_all(&pl5).unwrap();
        let mut pcfg5 = 7u32.to_le_bytes().to_vec();
        pcfg5.extend(lp("[2]S:5:19200:8:1:0"));
        pcfg5.extend([3, 0, 0, 0]);
        c.create_stream(format!("{io}/Driver5/Equipment1/ProtocolConfig")).unwrap().write_all(&pcfg5).unwrap();
        // NameServer con target "TargetOriginal"
        c.create_storage_all("/Services").unwrap();
        let mut ns = vec![1, 0, 1, 0];
        ns.extend(ns_node(1, &[(1, "TargetOriginal")], &[]));
        ns.extend(10u32.to_le_bytes());
        c.create_stream("/Services/NameServer").unwrap().write_all(&ns).unwrap();

        let before = read_targets(&mut c, None).remove(0);
        assert_eq!(before.name, "TargetOriginal");
        let eth2 = read_eth2(&mut c, &before.storage).unwrap();
        assert_eq!((eth2.ip_address.as_str(), eth2.subnet_mask.as_str()), ("192.168.1.125", "255.255.0.0"));

        let mut dset = BTreeMap::new();
        dset.insert("BaudRate".into(), Some("38400".into()));
        dset.insert("PLCPort".into(), Some("COM2:".into()));
        dset.insert("Parity".into(), None);
        dset.insert("TimeoutPeriod".into(), Some("5000".into()));

        let changes = ExtendedTargetChanges {
            download: Some(DownloadChanges { ip_address: Some("10.1.0.50".into()), ..Default::default() }),
            eth2: Some(Eth2Changes {
                ip_address: Some("192.168.50.10".into()),
                subnet_mask: Some("255.255.255.0".into()),
                default_gateway: Some("192.168.50.1".into()),
            }),
            props: Some(TargetPropsChanges {
                description: Some("HMI Planta".into()),
                download_path: Some("D:\\".into()),
                serial_port: Some("COM3".into()),
                baud_rate: Some(115200),
                new_name: Some("HMI_Planta".into()),
            }),
            drivers: vec![DriverConfigChanges { driver: "MODBUS_TCP".into(), settings: dset }],
            equipment: vec![
                ExtendedEquipmentChanges {
                    name: "PLC_MT".into(),
                    ip_address: Some("10.1.0.10".into()),
                    transport: Some("UDP".into()),
                    secondary_ip: Some("10.1.0.11".into()),
                    frame_length: Some(64),
                    uses_iec_syntax: Some(false),
                    word_order: Some(4),
                    byte_order: Some(1),
                    iec_address_mode: Some(1),
                    ..Default::default()
                },
                ExtendedEquipmentChanges { name: "VFD_RTU".into(), slave_address: Some(12), ..Default::default() },
            ],
        };

        let edit = edit_target_extended(&mut c, &before, &changes, true).unwrap();
        let mut c = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let after = read_targets(&mut c, None).remove(0);
        assert_eq!(serde_json::to_value(&after).unwrap(), serde_json::to_value(&edit.expected).unwrap());
        assert_eq!(after.name, "HMI_Planta");
        assert_eq!(after.description.as_deref(), Some("HMI Planta"));
        assert_eq!(after.download.ip_address.as_deref(), Some("10.1.0.50"));
        assert_eq!(after.download.path.as_deref(), Some("D:\\"));
        assert_eq!(after.download.serial_port.as_deref(), Some("COM3"));
        assert_eq!(after.download.baud_rate, Some(115200));
        let eth2_after = read_eth2(&mut c, &after.storage).unwrap();
        assert_eq!(eth2_after, Eth2Config { ip_address: "192.168.50.10".into(), default_gateway: "192.168.50.1".into(), subnet_mask: "255.255.255.0".into() });
        let drv4 = after.drivers.iter().find(|d| d.name == "MODBUS_TCP").unwrap();
        assert_eq!(drv4.settings.get("BaudRate").map(String::as_str), Some("38400"));
        assert_eq!(drv4.settings.get("PLCPort").map(String::as_str), Some("COM2:"));
        assert_eq!(drv4.settings.get("TimeoutPeriod").map(String::as_str), Some("5000"));
        assert!(!drv4.settings.contains_key("Parity"));
        let plc = drv4.equipment.iter().find(|e| e.name == "PLC_MT").unwrap();
        assert_eq!(plc.address.as_deref(), Some("[4]U:0:10.1.0.10:502:255:1:10.1.0.11:64:0:4:1:0:0:0"));
        let raw_plc = stream(&mut c, &format!("{io}/Driver4/Equipment2/ProtocolConfig")).unwrap();
        assert_eq!(read_protocol_iec_mode(&raw_plc), Some(1));
        let rtu = after.drivers.iter().find(|d| d.name == "MODBUS_RTU").unwrap().equipment[0].address.as_deref();
        assert_eq!(rtu, Some("[2]S:12:19200:8:1:0"));

        // ETH2 en modelo de una sola Ethernet se rechaza sin tocar nada.
        let bad_eth2 = ExtendedTargetChanges { eth2: Some(Eth2Changes { ip_address: Some("1.2.3.4".into()), ..Default::default() }), ..Default::default() };
        assert!(edit_target_extended(&mut c, &after, &bad_eth2, false).is_err());
    }

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    #[test]
    fn corpus_io_streams_roundtrip_byte_for_byte() {
        let candidates = [
            corpus_vdz("McpAlarmas.vdz"),
            corpus_vdz("McpCarpetas.vdz"),
            corpus_vdz("McpDosTargets.vdz"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz"),
            std::path::PathBuf::from(r"C:\Users\Operador\Documents\SET03\EZEIZA_SET3.vdz"),
        ];
        let mut checked = 0;
        for path in &candidates {
            if !path.exists() {
                continue;
            }
            let mut c = open_vdz(path).unwrap();
            let raw_ns = stream(&mut c, "/Services/NameServer").unwrap();
            let ns = NameServerTree::parse(&raw_ns).unwrap_or_else(|| panic!("NameServer parse failed for {}", path.display()));
            let ns_re = ns.encode();
            assert_eq!(NameServerTree::parse(&ns_re).as_ref(), Some(&ns), "NameServer roundtrip for {}", path.display());
            assert!(parse_name_server(&ns_re).is_some());

            for target in target_storages(&c) {
                let io = io_path(&c, &format!("/Targets/{target}"));
                let raw_dl = stream(&mut c, &format!("{io}/DriverList")).unwrap();
                let dl = DriverListStream::parse(&raw_dl).unwrap_or_else(|| panic!("DriverList parse failed for {}:{target}", path.display()));
                assert_eq!(dl.version, 6);
                for drv in &dl.entries {
                    let dpath = format!("{io}/{}", drv.storage);
                    let raw_pl = stream(&mut c, &format!("{dpath}/ProtocolList")).unwrap();
                    let pl = ProtocolListStream::parse(&raw_pl).unwrap_or_else(|| panic!("ProtocolList parse failed for {}:{dpath}", path.display()));
                    assert_eq!(pl.encode(), raw_pl, "ProtocolList byte-exact roundtrip for {}:{dpath}", path.display());
                    for eq in &pl.entries {
                        let epath = format!("{dpath}/{}", eq.storage);
                        let raw_dev = stream(&mut c, &format!("{epath}/DeviceList")).unwrap();
                        let dev = DeviceListStream::parse(&raw_dev).unwrap_or_else(|| panic!("DeviceList parse failed for {}:{epath}", path.display()));
                        assert_eq!(dev.encode(), raw_dev, "DeviceList byte-exact roundtrip for {}:{epath}", path.display());
                        for sg in &dev.entries {
                            let ppath = format!("{epath}/{}/DeviceProperties", sg.storage);
                            let raw_props = stream(&mut c, &ppath).unwrap();
                            let props = DevicePropertiesStream::parse(&raw_props)
                                .unwrap_or_else(|| panic!("DeviceProperties parse failed for {}:{ppath}", path.display()));
                            assert_eq!(props.encode(), raw_props, "DeviceProperties byte-exact roundtrip for {}:{ppath}", path.display());
                        }
                    }
                }
            }
            checked += 1;
        }
        assert!(checked >= 3, "expected at least the 3 repo corpus .vdz files");
    }

    #[test]
    fn reads_and_edits_scan_groups_on_real_corpus_vdz() {
        let path = corpus_vdz("McpCarpetas.vdz");
        let mut c = open_vdz(&path).unwrap();
        let targets = read_targets(&mut c, None);
        let t = &targets[0];
        let drv = &t.drivers[0];
        let eq = &drv.equipment[0];

        let sgs = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs.len(), 1);
        assert_eq!(sgs[0].name, "ModbusEquipment01SG01");
        assert_eq!(sgs[0].storage, "ScanGroup1");
        assert_eq!(sgs[0].scan_rate_ms, Some(250));
        assert_eq!(sgs[0].data_sharing, Some(0));

        // Edit scan rate and rename scan group.
        let changes = edit_scan_group(
            &mut c,
            &t.storage,
            &drv.storage,
            &eq.storage,
            "ModbusEquipment01SG01",
            &ScanGroupChanges { new_name: Some("FastPollSG01".into()), scan_rate_ms: Some(100) },
        )
        .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].field, "scan_rate_ms");
        assert_eq!(changes[0].after, "100");
        assert_eq!(changes[1].field, "name");
        assert_eq!(changes[1].before.as_deref(), Some("ModbusEquipment01SG01"));
        assert_eq!(changes[1].after, "FastPollSG01");

        // Roundtrip through CFB bytes.
        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let sgs_after = read_scan_groups(&mut c2, &t.storage, &drv.storage, &eq.storage).unwrap();
        assert_eq!(sgs_after.len(), 1);
        assert_eq!(sgs_after[0].name, "FastPollSG01");
        assert_eq!(sgs_after[0].scan_rate_ms, Some(100));

        // Verify NameServer reflects the renamed scan group.
        let ns = NameServerTree::parse(&stream(&mut c2, "/Services/NameServer").unwrap()).unwrap();
        let io = io_path(&c2, &format!("/Targets/{}", t.storage));
        let drv_list = DriverListStream::parse(&stream(&mut c2, &format!("{io}/DriverList")).unwrap()).unwrap();
        let mut ns_mut = ns.clone();
        let sg_node = ns_mut.find_group_mut(drv_list.ns_scan_group_group).unwrap();
        assert!(sg_node.entries.iter().any(|(_, n)| n == "FastPollSG01"));
        assert!(!sg_node.entries.iter().any(|(_, n)| n == "ModbusEquipment01SG01"));

        // Invalid scan_rate_ms (0) or empty changes rejected cleanly.
        assert!(edit_scan_group(&mut c2, &t.storage, &drv.storage, &eq.storage, "FastPollSG01", &ScanGroupChanges::default()).is_err());
        assert!(edit_scan_group(&mut c2, &t.storage, &drv.storage, &eq.storage, "FastPollSG01", &ScanGroupChanges { scan_rate_ms: Some(0), ..Default::default() }).is_err());
    }

    #[test]
    fn adds_and_removes_modbus_tcp_equipment_offline_on_real_vdz() {
        let path = corpus_vdz("McpCarpetas.vdz");
        let mut c = open_vdz(&path).unwrap();
        let t_before = read_targets(&mut c, None).remove(0);
        assert_eq!(t_before.drivers[0].equipment.len(), 1);

        // Add cloned equipment under existing ModbusTCP driver.
        let added = add_equipment_offline(
            &mut c,
            &t_before.storage,
            &OfflineEquipmentAdd {
                driver: "ModbusTCP".into(),
                name: "PLC_Bomba2".into(),
                clone_from: Some("M221_Controller".into()),
                ip_address: Some("10.0.0.55".into()),
                port: Some(5020),
                unit_id: Some(7),
                scan_group_name: Some("PLC_Bomba2_SG".into()),
                scan_rate_ms: Some(500),
            },
        )
        .unwrap();
        assert_eq!(added.equipment.name, "PLC_Bomba2");
        assert_eq!(added.equipment.storage, "Equipment2");
        assert_eq!(added.equipment.ip_address.as_deref(), Some("10.0.0.55"));
        assert_eq!(added.equipment.port, Some(5020));
        assert_eq!(added.equipment.unit_id, Some(7));
        assert_eq!(added.scan_group.name, "PLC_Bomba2_SG");
        assert_eq!(added.scan_group.scan_rate_ms, Some(500));

        // Duplicate equipment name rejected without mutating.
        assert!(add_equipment_offline(
            &mut c,
            &t_before.storage,
            &OfflineEquipmentAdd { driver: "ModbusTCP".into(), name: "PLC_Bomba2".into(), ..Default::default() },
        )
        .is_err());

        // Roundtrip through CFB bytes and verify everything reads back cleanly.
        let mut c2 = cfb::CompoundFile::open(Cursor::new(into_bytes(c).unwrap())).unwrap();
        let t_after = read_targets(&mut c2, None).remove(0);
        assert_eq!(t_after.drivers[0].equipment.len(), 2);
        let eq2 = t_after.drivers[0].equipment.iter().find(|e| e.name == "PLC_Bomba2").unwrap();
        assert_eq!((eq2.ip_address.as_deref(), eq2.port, eq2.unit_id), (Some("10.0.0.55"), Some(5020), Some(7)));
        let sgs2 = read_scan_groups(&mut c2, &t_after.storage, &t_after.drivers[0].storage, &eq2.storage).unwrap();
        assert_eq!(sgs2.len(), 1);
        assert_eq!(sgs2[0].name, "PLC_Bomba2_SG");
        assert_eq!(sgs2[0].scan_rate_ms, Some(500));

        // Remove the newly added equipment and verify clean removal + monotonic next_equipment_num.
        let removed = remove_equipment_offline(&mut c2, &t_after.storage, "ModbusTCP", "PLC_Bomba2").unwrap();
        assert_eq!(removed.equipment, "PLC_Bomba2");
        assert_eq!(removed.storage, "Equipment2");
        assert_eq!(removed.removed_scan_groups, vec!["PLC_Bomba2_SG"]);

        let mut c3 = cfb::CompoundFile::open(Cursor::new(into_bytes(c2).unwrap())).unwrap();
        let t_final = read_targets(&mut c3, None).remove(0);
        assert_eq!(t_final.drivers[0].equipment.len(), 1);
        assert_eq!(t_final.drivers[0].equipment[0].name, "M221_Controller");

        // Verify next_equipment_num stayed monotonic (3) and NameServer no longer has PLC_Bomba2 / PLC_Bomba2_SG.
        let io = io_path(&c3, &format!("/Targets/{}", t_final.storage));
        let pl = ProtocolListStream::parse(&stream(&mut c3, &format!("{io}/{}/ProtocolList", t_final.drivers[0].storage)).unwrap()).unwrap();
        assert_eq!(pl.next_equipment_num, 3);
        let dl = DriverListStream::parse(&stream(&mut c3, &format!("{io}/DriverList")).unwrap()).unwrap();
        let mut ns = NameServerTree::parse(&stream(&mut c3, "/Services/NameServer").unwrap()).unwrap();
        assert!(!ns.find_group_mut(dl.ns_equipment_group).unwrap().entries.iter().any(|(_, n)| n == "PLC_Bomba2"));
        assert!(!ns.find_group_mut(dl.ns_scan_group_group).unwrap().entries.iter().any(|(_, n)| n == "PLC_Bomba2_SG"));
    }

    #[test]
    fn rejects_unverified_driver_family_and_handles_localized_scan_groups() {
        // Compact_Hardwired_M221.vdz has both ModbusTCP (verified) and SoMachineNetwork01 (unverified OMS driver).
        let hardwired = std::path::Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz");
        if hardwired.exists() {
            let mut c = open_vdz(hardwired).unwrap();
            let t = read_targets(&mut c, None).remove(0);
            let err = add_equipment_offline(
                &mut c,
                &t.storage,
                &OfflineEquipmentAdd { driver: "SoMachineNetwork01".into(), name: "TestOmsEq".into(), ..Default::default() },
            )
            .unwrap_err();
            assert!(err.to_string().contains("Schneider_Modbus_PDL_TCP"), "{err}");
        }

        // EZEIZA_SET3.vdz has a Spanish localized scan group storage "Grupo de escaneo1" on Equipment2.
        let set3 = std::path::Path::new(r"C:\Users\Operador\Documents\SET03\EZEIZA_SET3.vdz");
        if set3.exists() {
            let mut c = open_vdz(set3).unwrap();
            let t = read_targets(&mut c, None).remove(0);
            let drv = &t.drivers[0];
            let eq = drv.equipment.iter().find(|e| e.storage == "Equipment2").unwrap();
            let sgs = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
            assert_eq!(sgs.len(), 1);
            assert_eq!(sgs[0].storage, "Grupo de escaneo1");
            assert_eq!(sgs[0].scan_rate_ms, Some(250));
            let ch = edit_scan_group(
                &mut c,
                &t.storage,
                &drv.storage,
                &eq.storage,
                &sgs[0].name,
                &ScanGroupChanges { scan_rate_ms: Some(1000), ..Default::default() },
            )
            .unwrap();
            assert_eq!(ch.len(), 1);
            let sgs2 = read_scan_groups(&mut c, &t.storage, &drv.storage, &eq.storage).unwrap();
            assert_eq!(sgs2[0].scan_rate_ms, Some(1000));
        }
    }
}
