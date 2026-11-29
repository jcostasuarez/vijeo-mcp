//! Variables y carpetas de un proyecto leídas (y escritas) directamente en su `.vdz`, sin Vijeo.
//!
//! Formato de `Services/TagDatabase` y `Services/NameServer` tomado del MCP de 8OND007
//! (github.com/8OND007/vijeo-mcp, MIT, Vijeo 6.2) y comprobado aquí contra 6.3:
//!
//! ```text
//! TagDatabase  u32 8 | u32 longitud-9 | … tipos de datos (4003) … plantilla de variable (4004)
//!              u32 n | n variables por id ascendente | MARK | u32 siguiente id | MARK MARK | 4009 …
//!              4010 tablas de grupos (alarma, registro, escaneo) | 4011 carpetas: u32 último id, u32 n, n × 4012 …
//! variable     u32 id | u32 4005 | EF×4 | u32 n | n × (u32 prop, u32 tipo, valor) |
//!              u32 nº dinámicas | [dinámicas] | u32 nº hijos | hijos | MARK
//!              (instancia de estructura: un hijo por miembro, con el índice del miembro como id)
//! valor        tipo 2 = byte, 5 = double, 4/0x17 = u32 caracteres + UTF-16, 0x13 = 12 bytes, 0 = nada, resto u32
//! carpeta      u32 id | 4012 | EF×4 | u32 id | u32 padre (0 = raíz) | u32 nodo contenedor | u32 id de nombre | 0 | 1 | MARK
//! NameServer   árbol de nodos (`u16 1 | u32 grupo | u16 tipo | u16 n | n × (u32 id, u32 bytes, UTF-16+0) | u16 hijos`)
//!              y un u32 con el último id usado. Los nombres de variables y carpetas están en el nodo contenedor
//!              de su carpeta (el de la raíz, el que lista las carpetas de primer nivel).
//! ```

mod alarm_groups;
mod csv_import;
mod edit;
mod nameserver;
mod props;
mod types_indirect;

pub use alarm_groups::{add_alarm_group, add_alarm_group_on_db, AlarmGroupAdded};
pub use csv_import::{CsvImportOptions, CsvImportReport};
pub use edit::{AlarmSettings, DataScalingSpec, ExtraSettings, InputRangeSpec, NumericAlarmSettings, Settings, CREATABLE_TYPES};
pub use nameserver::{NameServer, NsNode};
pub use props::Prop;
pub use types_indirect::MemberSpec;

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use vijeo_core::{VariableInfo, VijeoError, VijeoResult};

use nameserver::shift_off;
use props::{get, parse_props};

const EF4: [u8; 4] = [0xEF; 4];
/// Fin de registro.
const MARK: [u8; 4] = [0xDA, 0x50, 0xED, 0x1C];
const CLS_TYPE_TABLE: u32 = 4002;
const CLS_TYPE: u32 = 4003;
const CLS_TEMPLATE: u32 = 4004;
const CLS_VAR: u32 = 4005;
const CLS_AFTER_VARS: u32 = 4009;
const CLS_GROUPS: u32 = 4010;
const CLS_FOLDERS: u32 = 4011;
const CLS_FOLDER: u32 = 4012;

/// Ids de propiedad (contrastados con el CSV de Vijeo por 8OND007 y con el XML de 6.3 aquí).
pub mod prop {
    pub const TYPE: u32 = 1;
    pub const NAME: u32 = 4;
    pub const DESCRIPTION: u32 = 5;
    pub const SHARING: u32 = 6;
    pub const INITIAL: u32 = 8;
    /// Retentiva (tipo 2, byte 1; verificado contra EZEIZA_SET3.vdz / EZEIZA_SET3_2.vxml).
    pub const RETENTIVE: u32 = 0x09;
    pub const ALARM: u32 = 0x0A;
    pub const ALARM_MESSAGE: u32 = 0x0B;
    /// Condición de una alarma de BOOL (tipo 12): 2 = When Low; sin ella, When High.
    pub const ALARM_TRIGGER: u32 = 0x0C;
    /// Severidad de la alarma (tipo 3); sin ella, 1.
    pub const ALARM_SEVERITY: u32 = 0x10;
    pub const INPUT_RANGE: u32 = 0x14;
    pub const MIN: u32 = 0x15;
    pub const MAX: u32 = 0x16;
    /// Tipo de alarma numérica (`ty = 0x0A`, u32): 0 = Limit Alarms (por defecto), 1 = Deviation (Percent), 2 = Deviation (Fixed).
    pub const ALARM_TYPE: u32 = 0x17;
    /// Banda muerta de alarma numérica (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_DEADBAND: u32 = 0x18;
    /// Límite LoLo activo (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_LOLO_ENABLED: u32 = 0x19;
    pub const ALARM_LOLO: u32 = 0x1A;
    /// Límite Lo activo (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_LO_ENABLED: u32 = 0x1B;
    pub const ALARM_LO: u32 = 0x1C;
    /// Límite Hi activo (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_HI_ENABLED: u32 = 0x1D;
    pub const ALARM_HI: u32 = 0x1E;
    /// Límite HiHi activo (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_HIHI_ENABLED: u32 = 0x1F;
    pub const ALARM_HIHI: u32 = 0x20;
    /// Valor objetivo (Target) para alarmas por desviación (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_TARGET: u32 = 0x21;
    /// Desviación menor activa (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_MINOR_ENABLED: u32 = 0x22;
    pub const ALARM_MINOR: u32 = 0x23;
    /// Desviación mayor activa (`ty = 2`, byte 1) y valor (`ty = 5` f64 en REAL, `ty = 3` en enteros).
    pub const ALARM_MAJOR_ENABLED: u32 = 0x24;
    pub const ALARM_MAJOR: u32 = 0x25;
    /// Byte a 1 en toda variable con alarma de un proyecto 6.3 (Import Variables y SET03); no sale en el XML.
    pub const ALARM_FLAG: u32 = 0x26;
    pub const BYTES: u32 = 0x29;
    pub const ADDRESS: u32 = 0x2B;
    /// Escalado de datos activo (tipo 2, byte 1; verificado contra Packaging_TempCtrl_HW_M221.vdz/.vxml).
    pub const DATA_SCALING: u32 = 0x36;
    /// RawMin / RawMax / ScaledMin / ScaledMax (tipo 5, f64; verificado contra Packaging_TempCtrl_HW_M221.vdz/.vxml).
    pub const RAW_MIN: u32 = 0x37;
    pub const RAW_MAX: u32 = 0x38;
    pub const SCALED_MIN: u32 = 0x39;
    pub const SCALED_MAX: u32 = 0x3A;
    pub const ALARM_GROUP: u32 = 0x4D;
    pub const LOGGING_GROUP: u32 = 0x4E;
    pub const SCAN_GROUP: u32 = 0x4F;
    pub const PARENT: u32 = 0x51;
    pub const EXTERNAL: u32 = 0x56;
    pub const INDIRECT: u32 = 0x5F;
    pub const INDIRECT_ADDRESS: u32 = 0x60;
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn put_u32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u16(b: &mut [u8], i: usize, v: u16) {
    b[i..i + 2].copy_from_slice(&v.to_le_bytes());
}

fn utf16(b: &[u8]) -> Option<String> {
    if !b.len().is_multiple_of(2) {
        return None;
    }
    String::from_utf16(&b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).ok()
}

fn utf16_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Cabecera de objeto: `u32 clase | EF×4`.
fn class_header(cls: u32) -> [u8; 8] {
    let mut h = [0u8; 8];
    h[..4].copy_from_slice(&cls.to_le_bytes());
    h[4..].copy_from_slice(&EF4);
    h
}

fn find_all(b: &[u8], pat: &[u8]) -> Vec<usize> {
    b.windows(pat.len()).enumerate().filter(|(_, w)| *w == pat).map(|(i, _)| i).collect()
}

fn find_from(b: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    b.get(from..)?.windows(pat.len()).position(|w| w == pat).map(|i| i + from)
}

// ---------- TagDatabase ----------

/// Carpeta de variables.
#[derive(Debug, Clone)]
pub struct Folder {
    pub id: u32,
    pub at: usize,
    pub parent: u32,
    /// Grupo del nodo de `NameServer` que lista lo que contiene.
    pub container: u32,
    /// Id de su nombre en `NameServer` (en el contenedor de la carpeta padre).
    pub name_id: u32,
    pub name: String,
    /// `Carpeta.Sub`.
    pub path: String,
}

/// Tipo de alarma numérica (`prop::ALARM_TYPE` 0x17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumericAlarmType {
    /// `0` — Limit Alarms (`LoLo` / `Lo` / `Hi` / `HiHi`).
    Limit,
    /// `1` — Deviation (Percent) (`Target` + `Minor` / `Major` %).
    DeviationPercent,
    /// `2` — Deviation (Fixed) (`Target` + `Minor` / `Major`).
    DeviationFixed,
}

impl NumericAlarmType {
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Limit),
            1 => Some(Self::DeviationPercent),
            2 => Some(Self::DeviationFixed),
            _ => None,
        }
    }

    pub fn code(self) -> u32 {
        match self {
            Self::Limit => 0,
            Self::DeviationPercent => 1,
            Self::DeviationFixed => 2,
        }
    }

    pub fn as_vijeo_str(self) -> &'static str {
        match self {
            Self::Limit => "Limit Alarms",
            Self::DeviationPercent => "Deviation (Percent)",
            Self::DeviationFixed => "Deviation (Fixed)",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
            "limit" | "limits" | "limit alarms" | "range" => Some(Self::Limit),
            "deviation (percent)" | "deviation percent" | "percent" | "deviation %" => Some(Self::DeviationPercent),
            "deviation (fixed)" | "deviation fixed" | "fixed" | "deviation" => Some(Self::DeviationFixed),
            _ => None,
        }
    }
}

/// Detalles de una alarma numérica (límites o desviación) decodificados de `TagDatabase`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumericAlarmInfo {
    pub alarm_type: NumericAlarmType,
    pub deadband: f64,
    pub lolo: Option<f64>,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
    pub hihi: Option<f64>,
    pub target: Option<f64>,
    pub minor: Option<f64>,
    pub major: Option<f64>,
}

/// Alarma completa (BOOL o numérica) decodificada de una variable de `TagDb`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlarmInfo {
    pub enabled: bool,
    pub message_id: Option<u32>,
    pub message: Option<String>,
    pub group_id: Option<u32>,
    pub group: String,
    pub severity: u32,
    /// Sólo en variables BOOL (`"When High"` / `"When Low"`).
    pub trigger: Option<String>,
    /// Sólo en variables numéricas (`INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`).
    pub numeric: Option<NumericAlarmInfo>,
}

pub(super) fn is_numeric_type(ty: &str) -> bool {
    matches!(ty, "INT" | "UINT" | "DINT" | "UDINT" | "Integer" | "REAL")
}

pub(super) fn is_signed_int_type(ty: &str) -> bool {
    matches!(ty, "INT" | "DINT" | "Integer")
}

pub(super) fn has_alarm_props(props: &[Prop]) -> bool {
    let int = |id| get(props, id).and_then(Prop::int);
    let has_msg = int(prop::ALARM_MESSAGE).is_some_and(|id| id != u32::MAX);
    let enabled = int(prop::ALARM).is_some_and(|a| a != 0);
    let has_limit_flag = [
        prop::ALARM_LOLO_ENABLED,
        prop::ALARM_LO_ENABLED,
        prop::ALARM_HI_ENABLED,
        prop::ALARM_HIHI_ENABLED,
        prop::ALARM_MINOR_ENABLED,
        prop::ALARM_MAJOR_ENABLED,
    ]
    .into_iter()
    .any(|id| int(id).is_some_and(|v| v != 0));
    has_msg || enabled || has_limit_flag
}

fn prop_numeric_f64(props: &[Prop], id: u32, signed: bool) -> Option<f64> {
    let p = get(props, id)?;
    if let Some(d) = p.double() {
        return Some(d);
    }
    let n = p.int()?;
    Some(if signed { (n as i32) as f64 } else { n as f64 })
}

fn format_alarm_num(v: f64) -> String {
    if v == 0.0 {
        "0".into()
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

/// Variable de primer nivel (también una instancia de estructura).
#[derive(Debug, Clone)]
pub struct Var {
    pub id: u32,
    pub at: usize,
    pub end: usize,
    pub props: Vec<Prop>,
    pub props_end: usize,
    /// `Carpeta.Variable`.
    pub name: String,
    /// Variable del sistema (`_CurPanelID`…): no sale en el XML ni se edita.
    pub system: bool,
}

/// Elemento (miembro) de una instancia de estructura.
#[derive(Debug, Clone)]
pub struct Element {
    pub index: u32,
    pub at: usize,
    pub end: usize,
    pub props: Vec<Prop>,
    pub props_end: usize,
}

/// Tipo de datos estructurado.
#[derive(Debug, Clone)]
pub struct DataType {
    pub key: u32,
    pub name: String,
    /// (índice, nombre, código de tipo) en el orden en que están.
    pub members: Vec<(u32, String, u32)>,
    /// Propiedades de cada miembro en la definición `4003` (p. ej. `prop::BYTES` en miembros `STRING`), indexadas por índice del miembro.
    pub member_props: BTreeMap<u32, Vec<Prop>>,
    /// Bytes tras el nombre: los tipos del sistema (`Authorization`) llevan ahí la clave que usan sus instancias.
    pub window: Vec<u8>,
}

pub struct TagDb {
    pub b: Vec<u8>,
    pub ns: Vec<u8>,
    pub names: NameServer,
    pub folders: Vec<Folder>,
    pub folder_header: usize,
    pub folders_end: usize,
    pub vars: Vec<Var>,
    pub count_at: usize,
    pub list_end: usize,
    pub next_id_at: usize,
    pub types: Vec<DataType>,
    /// Posición del contador de registros `4003` (`4002 | EF×4 | u32 count`), fin del último `4003` y siguiente clave libre.
    types_count_at: usize,
    types_end: usize,
    next_type_key_at: usize,
    /// Grupos de alarma, registro y escaneo: id → nombre.
    pub groups: BTreeMap<&'static str, BTreeMap<u32, String>>,
    /// Bloques de target que tiene la base (uno por target, en el orden de creación de los targets).
    pub targets: usize,
    /// Target cuyo bloque se lee y se edita (`select`): sus variables, carpetas y grupos están en los campos de arriba.
    pub active: usize,
    /// Textos del target activo (`LangManagerData`: id → texto) para los mensajes de alarma; vacío si no se cargaron.
    pub messages: BTreeMap<u32, String>,
    /// Índices O(1) por nombre en minúsculas.
    var_by_name: HashMap<String, usize>,
    folder_by_path: HashMap<String, usize>,
    /// Control de lotes (`batch` / `begin_batch` / `commit_batch`): difiere el reindexado completo al cierre del lote.
    batch_depth: usize,
    batch_dirty: bool,
    batch_snapshot: Option<(Vec<u8>, Vec<u8>)>,
}

fn bad(what: &str) -> VijeoError {
    VijeoError::Internal(format!("TagDatabase: {what} no reconocido; no se lee ni se edita sin Vijeo"))
}

impl TagDb {
    pub fn parse(tagdb: Vec<u8>, nameserver: Vec<u8>) -> VijeoResult<Self> {
        let names = NameServer::parse(&nameserver).ok_or_else(|| bad("NameServer"))?;
        let mut db = TagDb {
            b: tagdb,
            ns: nameserver,
            names,
            folders: Vec::new(),
            folder_header: 0,
            folders_end: 0,
            vars: Vec::new(),
            count_at: 0,
            list_end: 0,
            next_id_at: 0,
            types: Vec::new(),
            types_count_at: 0,
            types_end: 0,
            next_type_key_at: 0,
            groups: BTreeMap::new(),
            targets: 0,
            active: 0,
            messages: BTreeMap::new(),
            var_by_name: HashMap::new(),
            folder_by_path: HashMap::new(),
            batch_depth: 0,
            batch_dirty: false,
            batch_snapshot: None,
        };
        db.index()?;
        Ok(db)
    }

    /// Inicia una edición por lotes: las mutaciones actualizan offsets e índices en memoria sin reescanear todo
    /// `TagDatabase` ni `NameServer` en cada paso; [`commit_batch`] valida y reindexa una sola vez al cerrar.
    pub fn begin_batch(&mut self) {
        if self.batch_depth == 0 {
            self.batch_dirty = false;
            self.batch_snapshot = Some((self.b.clone(), self.ns.clone()));
        }
        self.batch_depth += 1;
    }

    /// Cancela el lote activo restaurando `TagDatabase` y `NameServer` al estado previo.
    pub fn abort_batch(&mut self) {
        self.batch_depth = 0;
        self.batch_dirty = false;
        if let Some((b, ns)) = self.batch_snapshot.take() {
            self.b = b;
            self.ns = ns;
            let _ = self.index();
        }
    }

    /// Cierra un nivel de lote y, al cerrar el más externo, valida/reindexa una sola vez si hubo cambios.
    pub fn commit_batch(&mut self) -> Result<(), String> {
        if self.batch_depth == 0 {
            return Ok(());
        }
        self.batch_depth -= 1;
        if self.batch_depth > 0 {
            return Ok(());
        }
        self.batch_snapshot = None;
        if self.batch_dirty {
            self.batch_dirty = false;
            self.index().map_err(|e| format!("tras el lote, {e}"))?;
        }
        Ok(())
    }

    /// Ejecuta `f` dentro de un lote transaccional O(N): si `f` devuelve `Err`, revierte todo; si tiene éxito,
    /// reindexa y valida una sola vez al terminar.
    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        self.begin_batch();
        match f(self) {
            Ok(v) => {
                self.commit_batch()?;
                Ok(v)
            }
            Err(e) => {
                self.abort_batch();
                Err(e)
            }
        }
    }

    fn rebuild_lookup_maps(&mut self) {
        self.var_by_name.clear();
        for (i, v) in self.vars.iter().enumerate() {
            if !v.system {
                self.var_by_name.insert(v.name.to_ascii_lowercase(), i);
            }
        }
        self.folder_by_path.clear();
        for (i, f) in self.folders.iter().enumerate() {
            self.folder_by_path.insert(f.path.to_ascii_lowercase(), i);
        }
    }

    /// Desplaza todos los offsets cacheados sobre `self.b` >= `at` tras un `splice` de cambio neto `delta`.
    fn shift_b(&mut self, at: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        let sh = |x: &mut usize| {
            if *x >= at {
                *x = shift_off(*x, delta);
            }
        };
        sh(&mut self.folder_header);
        sh(&mut self.folders_end);
        sh(&mut self.count_at);
        sh(&mut self.list_end);
        sh(&mut self.next_id_at);
        sh(&mut self.types_count_at);
        sh(&mut self.types_end);
        sh(&mut self.next_type_key_at);
        for f in &mut self.folders {
            sh(&mut f.at);
        }
        for v in &mut self.vars {
            if v.at >= at {
                v.at = shift_off(v.at, delta);
                v.props_end = shift_off(v.props_end, delta);
                v.end = shift_off(v.end, delta);
            } else if v.end > at {
                if v.props_end >= at {
                    v.props_end = shift_off(v.props_end, delta);
                }
                v.end = shift_off(v.end, delta);
            }
        }
    }

    /// Pasa a leer y editar el bloque del target `index` (0 = el primero creado).
    pub fn select(&mut self, index: usize) -> VijeoResult<()> {
        if index >= self.targets {
            return Err(bad(&format!("el target {index} (la base tiene {})", self.targets)));
        }
        self.active = index;
        self.messages.clear();
        self.index()
    }

    /// Con varios targets (verificado con dos): un contenedor `4001 | u32 nº de bloques` y, por target,
    /// `u32 k | 4004 (plantilla) … | u32 n | variables | MARK | u32 siguiente id | MARK`; detrás `MARK | 4009`. Los ids de
    /// variables y de carpetas empiezan en cada bloque; después de 4009 van, en el mismo orden, un par 4010 (grupos) /
    /// 4011 (carpetas) por target. Los tipos de datos (4003) son de todo el proyecto; NameServer también es uno, pero
    /// cada target tiene ahí su nodo de nombres de primer nivel y los de sus carpetas (los que usan las ediciones, que
    /// los buscan a partir de las variables y carpetas del bloque).
    fn index(&mut self) -> VijeoResult<()> {
        let b = &self.b;
        if u32_at(b, 0) != Some(8) || u32_at(b, 4).map(|n| n as usize + 9) != Some(b.len()) {
            return Err(bad("el campo de longitud"));
        }
        self.names = NameServer::parse(&self.ns).ok_or_else(|| bad("NameServer"))?;
        let blocks: Vec<usize> = find_all(b, &class_header(CLS_TEMPLATE));
        self.targets = blocks.len();
        let k = self.active;
        if blocks.is_empty() || k >= blocks.len() {
            return Err(bad("el bloque de variables del target"));
        }
        // Carpetas: 4011 | u32 último id | u32 n | n × (u32 id | 4012 | EF×4 | 6 × u32 | MARK).
        let fh = *find_all(b, &class_header(CLS_FOLDERS)).get(k).ok_or_else(|| bad("la lista de carpetas"))?;
        self.folder_header = fh + 8;
        let n = u32_at(b, fh + 12).ok_or_else(|| bad("la lista de carpetas"))?;
        let mut p = fh + 16;
        let mut folders = Vec::new();
        for _ in 0..n {
            let id = u32_at(b, p).ok_or_else(|| bad("una carpeta"))?;
            if b.get(p + 4..p + 12) != Some(&class_header(CLS_FOLDER)[..]) || b.get(p + 36..p + 40) != Some(&MARK[..]) {
                return Err(bad("una carpeta"));
            }
            let f = |k: usize| u32_at(b, p + 12 + 4 * k).unwrap_or_default();
            let name_id = f(3);
            folders.push(Folder {
                id,
                at: p,
                parent: f(1),
                container: f(2),
                name_id,
                name: self.names.name(name_id).unwrap_or("?").to_owned(),
                path: String::new(),
            });
            p += 40;
        }
        self.folders_end = p;
        let paths: Vec<String> = folders.iter().map(|f| folder_path(&folders, f.id)).collect();
        for (f, path) in folders.iter_mut().zip(paths) {
            f.path = path;
        }
        // Variables del bloque: u32 n | registros por id ascendente | MARK | u32 siguiente id | MARK, y luego el bloque
        // siguiente (`u32 k+1 | 4004`) o, en el último, `MARK | 4009`.
        let after = find_from(b, &class_header(CLS_AFTER_VARS), blocks[k]).ok_or_else(|| bad("el fin de la lista de variables"))?;
        let block_end = match blocks.get(k + 1) {
            Some(&next) if next >= 4 => next - 4,
            Some(_) => return Err(bad("el bloque de variables del target")),
            None => {
                if after < 4 || b[after - 4..after] != MARK {
                    return Err(bad("el fin de la lista de variables"));
                }
                after - 4
            }
        };
        let mut tops: Vec<usize> = find_all(&b[..block_end], &class_header(CLS_VAR))
            .into_iter()
            .filter(|&m| m >= 4 + 8 && m > blocks[k])
            .map(|m| m - 4)
            .filter(|&i| parse_props(b, i + 12).is_some_and(|(pr, _)| get(&pr, prop::NAME).is_some()))
            .collect();
        tops.sort_unstable();
        let first = *tops.first().ok_or_else(|| bad("la lista de variables"))?;
        self.count_at = first - 4;
        if u32_at(b, self.count_at) != Some(tops.len() as u32) {
            return Err(bad("el número de variables"));
        }
        if block_end < 12 || b[block_end - 4..block_end] != MARK {
            return Err(bad("el fin de la lista de variables"));
        }
        self.next_id_at = block_end - 8;
        self.list_end = self.next_id_at - 4;
        if b[self.list_end..self.next_id_at] != MARK {
            return Err(bad("el fin de la lista de variables"));
        }
        let mut vars = Vec::with_capacity(tops.len());
        let ends: Vec<usize> = tops.iter().skip(1).copied().chain([self.list_end]).collect();
        for (&at, &end) in tops.iter().zip(&ends) {
            let id = u32_at(b, at).unwrap_or_default();
            let (props, props_end) = parse_props(b, at + 12).ok_or_else(|| bad("una variable"))?;
            let name_id = get(&props, prop::NAME).and_then(Prop::int);
            let short = name_id.and_then(|n| self.names.name(n)).map(str::to_owned).unwrap_or_else(|| format!("#{id}"));
            let parent = get(&props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
            let name = match folders.iter().find(|f| f.id == parent) {
                Some(f) => format!("{}.{short}", f.path),
                None => short,
            };
            // Las del sistema (`_CurPanelID`…) están en la raíz y empiezan por `_`, que Vijeo no admite en las del usuario.
            // (Comparten el nodo de NameServer con las variables de primer nivel del usuario.)
            let system = parent == 0 && name.starts_with('_');
            vars.push(Var { id, at, end, props, props_end, name, system });
        }
        let max_id = vars.iter().map(|v| v.id).max().unwrap_or(0);
        if u32_at(b, self.next_id_at).is_none_or(|n| n <= max_id) {
            return Err(bad("el contador de ids de variable"));
        }
        self.folders = folders;
        self.vars = vars;
        let (types, tc_at, t_end, next_k_at) = data_types(b, blocks[0]);
        self.types = types;
        self.types_count_at = tc_at;
        self.types_end = t_end;
        self.next_type_key_at = next_k_at;
        self.groups = groups(b, k);
        self.rebuild_lookup_maps();
        Ok(())
    }

    /// Elementos de una instancia de estructura (vacío en las variables simples).
    pub fn elements(&self, v: &Var) -> Vec<Element> {
        let b = &self.b;
        let mut out = Vec::new();
        let q = v.props_end;
        let (Some(ndyn), Some(n)) = (u32_at(b, q), u32_at(b, q + 4)) else { return out };
        if ndyn != 0 {
            return out;
        }
        let mut q = q + 8;
        for _ in 0..n {
            let Some(index) = u32_at(b, q) else { break };
            let Some((props, props_end)) = parse_props(b, q + 12) else { break };
            let Some(end) = self.record_end(q) else { break };
            out.push(Element { index, at: q, end, props, props_end });
            q = end;
        }
        out
    }

    /// Fin de un registro de variable o elemento que empieza en `i`.
    fn record_end(&self, i: usize) -> Option<usize> {
        let b = &self.b;
        let (_, mut q) = parse_props(b, i + 12)?;
        let ndyn = u32_at(b, q)?;
        if ndyn == 0 {
            let n = u32_at(b, q + 4)?;
            q += 8;
            for _ in 0..n {
                q = self.record_end(q)?;
            }
            (b.get(q..q + 4)? == MARK).then_some(q + 4)
        } else {
            find_from(b, &MARK, q).map(|m| m + 4)
        }
    }

    /// Tipo por su código: simple, estructurado (por su clave) o del sistema (por la clave que lleva tras el nombre).
    pub fn data_type(&self, code: u32) -> Option<&DataType> {
        self.types.iter().find(|t| t.key == code).or_else(|| {
            let key = code.to_le_bytes();
            self.types.iter().find(|t| t.members.is_empty() && t.window.windows(4).any(|w| w == key))
        })
    }

    pub fn data_type_name(&self, code: Option<u32>) -> String {
        match code {
            None => "BOOL".into(),
            Some(c) => simple_type(c).map(str::to_owned).or_else(|| self.data_type(c).map(|t| t.name.clone())).unwrap_or_else(|| format!("#{c}")),
        }
    }

    fn group(&self, kind: &str, id: Option<u32>) -> Option<String> {
        let id = id?;
        Some(self.groups.get(kind).and_then(|g| g.get(&id)).cloned().unwrap_or_else(|| format!("#{id}")))
    }

    /// Decodifica la configuración de alarma (BOOL o numérica) de un conjunto de propiedades.
    pub fn alarm_info_of(&self, props: &[Prop], data_type: &str) -> Option<AlarmInfo> {
        if !has_alarm_props(props) {
            return None;
        }
        let int = |id| get(props, id).and_then(Prop::int);
        let enabled = int(prop::ALARM).is_some_and(|a| a != 0);
        let message_id = int(prop::ALARM_MESSAGE).filter(|&id| id != u32::MAX);
        let message = message_id.and_then(|id| self.messages.get(&id).cloned());
        let group_id = int(prop::ALARM_GROUP);
        let group = self.group("alarm", group_id).unwrap_or_else(|| "None".into());
        let severity = int(prop::ALARM_SEVERITY).unwrap_or(1);
        let trigger = if data_type == "BOOL" {
            Some(if int(prop::ALARM_TRIGGER) == Some(2) { "When Low" } else { "When High" }.into())
        } else {
            None
        };
        let numeric = if is_numeric_type(data_type) {
            let signed = is_signed_int_type(data_type);
            let alarm_type = NumericAlarmType::from_code(int(prop::ALARM_TYPE).unwrap_or(0)).unwrap_or(NumericAlarmType::Limit);
            let deadband = prop_numeric_f64(props, prop::ALARM_DEADBAND, signed).unwrap_or(0.0);
            let flag = |id| int(id).is_some_and(|v| v != 0);
            let lolo = flag(prop::ALARM_LOLO_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_LOLO, signed).unwrap_or(0.0));
            let lo = flag(prop::ALARM_LO_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_LO, signed).unwrap_or(0.0));
            let hi = flag(prop::ALARM_HI_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_HI, signed).unwrap_or(0.0));
            let hihi = flag(prop::ALARM_HIHI_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_HIHI, signed).unwrap_or(0.0));
            let minor = flag(prop::ALARM_MINOR_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_MINOR, signed).unwrap_or(0.0));
            let major = flag(prop::ALARM_MAJOR_ENABLED).then(|| prop_numeric_f64(props, prop::ALARM_MAJOR, signed).unwrap_or(0.0));
            let target = (alarm_type != NumericAlarmType::Limit || minor.is_some() || major.is_some())
                .then(|| prop_numeric_f64(props, prop::ALARM_TARGET, signed).unwrap_or(0.0));
            Some(NumericAlarmInfo { alarm_type, deadband, lolo, lo, hi, hihi, target, minor, major })
        } else {
            None
        };
        Some(AlarmInfo { enabled, message_id, message, group_id, group, severity, trigger, numeric })
    }

    /// Información completa de la alarma de una variable `Var` (BOOL o numérica).
    pub fn alarm_info(&self, v: &Var) -> Option<AlarmInfo> {
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        self.alarm_info_of(&v.props, &ty)
    }

    /// Información completa de la alarma de una variable por nombre.
    pub fn alarm_info_by_name(&self, name: &str) -> Option<AlarmInfo> {
        let v = self.find_var(name.trim())?;
        self.alarm_info(v)
    }

    /// Descripción de una variable o elemento como en `vdz_variable_list` (lo que exporta Vijeo en el XML: las referencias
    /// indirectas son `Internal` con `Reference`, y el valor inicial sólo sale en las internas; en un BOOL sin valor,
    /// `Disabled`).
    fn describe(&self, target: &str, name: String, props: &[Prop], type_hint: Option<String>) -> VariableInfo {
        let int = |id| get(props, id).and_then(Prop::int);
        let data_type = type_hint.unwrap_or_else(|| self.data_type_name(int(prop::TYPE)));
        let indirect = int(prop::INDIRECT).is_some_and(|v| v != 0);
        let source = if get(props, prop::SCAN_GROUP).is_some() { "External" } else { "Internal" };
        let mut extra = BTreeMap::new();
        let mut put = |k: &str, v: Option<String>| {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                extra.insert(k.to_owned(), v);
            }
        };
        if source == "Internal" && !indirect {
            let signed = is_signed_int_type(&data_type);
            let initial = get(props, prop::INITIAL).map(|p| match (signed, p.int(), p.raw.len()) {
                (true, Some(n), 4) => (n as i32).to_string(),
                _ => p.display(),
            });
            put("InitialValue", if data_type == "BOOL" { Some(if initial.as_deref().is_some_and(|v| v != "0") { "Enabled".into() } else { "Disabled".into() }) } else { initial });
        }
        put("ScanGroup", self.group("scan", int(prop::SCAN_GROUP)));
        // Como en el XML: alarmas definidas (BOOL o numéricas), también las deshabilitadas (sin 0x0A).
        if let Some(info) = self.alarm_info_of(props, &data_type) {
            put("Alarms", Some("1".into()));
            put("Alarm", Some(if info.enabled { "Enabled" } else { "Disabled" }.into()));
            put("AlarmMessage", info.message);
            // El XML sólo da condición, grupo, severidad y límites de las alarmas activas.
            if info.enabled {
                put("AlarmGroup", Some(info.group));
                put("AlarmSeverity", Some(info.severity.to_string()));
                if let Some(trig) = info.trigger {
                    put("AlarmTriggerCondition", Some(trig));
                }
                if let Some(num) = info.numeric {
                    put("AlarmType", Some(num.alarm_type.as_vijeo_str().into()));
                    put("AlarmDeadband", Some(format_alarm_num(num.deadband)));
                    put("AlarmLoLo", num.lolo.map(format_alarm_num));
                    put("AlarmLo", num.lo.map(format_alarm_num));
                    put("AlarmHi", num.hi.map(format_alarm_num));
                    put("AlarmHiHi", num.hihi.map(format_alarm_num));
                    put("AlarmTarget", num.target.map(format_alarm_num));
                    put("AlarmMinor", num.minor.map(format_alarm_num));
                    put("AlarmMajor", num.major.map(format_alarm_num));
                }
            }
        }
        put("LoggingGroup", self.group("logging", int(prop::LOGGING_GROUP)));
        put("NoOfBytes", int(prop::BYTES).map(|n| n.to_string()));
        put("Sharing", int(prop::SHARING).map(|s| if s == 2 { "Read Only".to_owned() } else { s.to_string() }));
        if int(prop::RETENTIVE).is_some_and(|v| v != 0) {
            put("Retentive", Some("Enabled".into()));
        }
        if indirect {
            put("Reference", get(props, prop::INDIRECT_ADDRESS).map(Prop::display));
        }
        if int(prop::INPUT_RANGE).is_some_and(|v| v != 0) {
            put("InputRange", Some(format!("{}..{}", get(props, prop::MIN).map(Prop::display).unwrap_or("0".into()), get(props, prop::MAX).map(Prop::display).unwrap_or("0".into()))));
        }
        VariableInfo {
            target: target.to_owned(),
            name,
            data_type,
            source: source.to_owned(),
            address: get(props, prop::ADDRESS).and_then(Prop::text),
            description: get(props, prop::DESCRIPTION).and_then(Prop::text),
            extra,
        }
    }

    /// Variables, instancias de estructura y (con `elements`) sus miembros, ordenadas por nombre; las del sistema (`_…`)
    /// sólo con `system`.
    pub fn variables(&self, target: &str, elements: bool, system: bool) -> Vec<VariableInfo> {
        let mut vars: Vec<&Var> = self.vars.iter().filter(|v| system || !v.system).collect();
        vars.sort_by(|a, b| a.name.cmp(&b.name));
        let mut out = Vec::new();
        for v in vars {
            let row = self.describe(target, v.name.clone(), &v.props, None);
            let code = get(&v.props, prop::TYPE).and_then(Prop::int);
            let ty = code.and_then(|c| self.types.iter().find(|t| t.key == c));
            let (source, scan) = (row.source.clone(), row.extra.get("ScanGroup").cloned());
            out.push(row);
            if let (true, Some(ty)) = (elements, ty) {
                for e in self.elements(v) {
                    let member = ty.members.iter().find(|m| m.0 == e.index);
                    let ename = format!("{}.{}", v.name, member.map(|m| m.1.clone()).unwrap_or_else(|| e.index.to_string()));
                    let hint = member.map(|m| self.data_type_name(Some(m.2)));
                    let mut row = self.describe(target, ename, &e.props, hint);
                    if row.source == "Internal" && source == "External" {
                        row.source = source.clone();
                        if let Some(s) = &scan {
                            row.extra.insert("ScanGroup".into(), s.clone());
                        }
                    }
                    out.push(row);
                }
            }
        }
        out
    }

    pub fn folder_paths(&self) -> Vec<String> {
        let mut v: Vec<String> = self.folders.iter().map(|f| f.path.clone()).collect();
        v.sort();
        v
    }

    /// Streams `TagDatabase` y `NameServer` como quedan.
    pub fn into_streams(self) -> (Vec<u8>, Vec<u8>) {
        (self.b, self.ns)
    }

    fn reindex(&mut self) -> Result<(), String> {
        if self.batch_depth > 0 {
            self.batch_dirty = true;
            return Ok(());
        }
        self.index().map_err(|e| format!("tras el cambio, {e}"))
    }

    pub fn find_var(&self, name: &str) -> Option<&Var> {
        let &i = self.var_by_name.get(&name.to_ascii_lowercase())?;
        self.vars.get(i)
    }

    pub fn find_folder(&self, path: &str) -> Option<&Folder> {
        let &i = self.folder_by_path.get(&path.to_ascii_lowercase())?;
        self.folders.get(i)
    }
}

fn folder_path(folders: &[Folder], id: u32) -> String {
    let mut parts = Vec::new();
    let mut cur = id;
    for _ in 0..32 {
        let Some(f) = folders.iter().find(|f| f.id == cur) else { break };
        parts.push(f.name.clone());
        if f.parent == 0 {
            break;
        }
        cur = f.parent;
    }
    parts.reverse();
    parts.join(".")
}

/// Códigos de los tipos simples. Los de 6.2 (8OND007); los de 6.3 se comprueban contra el XML.
pub fn simple_type(code: u32) -> Option<&'static str> {
    Some(match code {
        1 => "BOOL",
        7 => "Integer",
        2 => "REAL",
        3 => "STRING",
        8 => "INT",
        9 => "UINT",
        10 => "DINT",
        11 => "UDINT",
        _ => return None,
    })
}

/// Tipos estructurados (`4003`, clase 5) dentro de `4002 | EF×4 | u32 n | n × 4003 … | u32 siguiente clave | MARK`.
/// Cada miembro: `u32 índice | u32 caracteres | nombre | u32 tipo | u32 0 | props (u32 n_props + props)`
/// (p.ej. `prop::BYTES` en miembros `STRING`, verificado en `TEWdgtVal` de `Compact_Hardwired_M221.vdz`).
/// Devuelve `(tipos, offset del contador 4002, offset fin del último 4003, offset de la siguiente clave libre)`.
fn data_types(b: &[u8], limit: usize) -> (Vec<DataType>, usize, usize, usize) {
    let mut out = Vec::new();
    let bound = limit.min(b.len());
    let types_count_at = find_from(b, &class_header(CLS_TYPE_TABLE), 0)
        .filter(|&p| p + 12 <= bound)
        .map(|p| p + 8)
        .unwrap_or(0);
    let starts = find_all(&b[..bound], &class_header(CLS_TYPE));
    let mut last_end = 0usize;
    for (k, &s) in starts.iter().enumerate() {
        let next = starts.get(k + 1).copied().unwrap_or(bound).min(b.len());
        let p = s + 8;
        let (Some(kind), Some(n)) = (u32_at(b, p), u32_at(b, p + 4)) else { continue };
        if !(kind == 5 || kind == 6) || !(1..64).contains(&n) {
            if let Some(m) = find_from(&b[..next], &MARK, p) {
                last_end = last_end.max(m + 4);
            }
            continue;
        }
        let Some(name) = b.get(p + 8..p + 8 + 2 * n as usize).and_then(utf16) else { continue };
        let mut q = p + 8 + 2 * n as usize;
        // Tras el nombre van 1 byte de bandera (0 en UDT con nombre, 1 en Structure anónimo) + 8 bytes 0.
        if b.get(q) == Some(&1) && b.get(q + 1..q + 9) == Some(&[0u8; 8][..]) {
            q += 9;
        } else {
            while b.get(q) == Some(&0) {
                q += 1;
            }
        }
        let (Some(key), Some(_next), Some(count)) = (u32_at(b, q), u32_at(b, q + 4), u32_at(b, q + 8)) else { continue };
        let mut members = Vec::new();
        let mut member_props = BTreeMap::new();
        let mut m = q + 12;
        let mut ok = count < 1024;
        for _ in 0..count.min(1024) {
            let (Some(idx), Some(len)) = (u32_at(b, m), u32_at(b, m + 4)) else {
                ok = false;
                break;
            };
            let Some(mname) = b.get(m + 8..m + 8 + 2 * len as usize).and_then(utf16) else {
                ok = false;
                break;
            };
            let after_name = m + 8 + 2 * len as usize;
            let Some(code) = u32_at(b, after_name) else {
                ok = false;
                break;
            };
            // u32 tipo | u32 0 | props (u32 n_props + props)
            let Some((mprops, mend)) = parse_props(b, after_name + 8) else {
                ok = false;
                break;
            };
            members.push((idx, mname, code));
            if !mprops.is_empty() {
                member_props.insert(idx, mprops);
            }
            m = mend;
        }
        let mark_at = m + 4 + 4 * count as usize;
        if ok && kind == 5 && u32_at(b, m) == Some(count) && b.get(mark_at..mark_at + 4) == Some(&MARK[..]) {
            last_end = last_end.max(mark_at + 4);
            out.push(DataType { key, name, members, member_props, window: b[q..(q + 400).min(next).max(q)].to_vec() });
        } else if kind == 6 || !ok {
            if let Some(mk) = find_from(&b[..next], &MARK, q) {
                last_end = last_end.max(mk + 4);
            }
            // Tipos de sistema: sólo el nombre con su clave.
            out.push(DataType { key, name, members: Vec::new(), member_props: BTreeMap::new(), window: b[q..(q + 400).min(next).max(q)].to_vec() });
        }
    }
    let (types_end, next_key_at) = if last_end > 0 && b.get(last_end + 4..last_end + 8) == Some(&MARK[..]) {
        (last_end, last_end)
    } else {
        (0, 0)
    };
    (out, types_count_at, types_end, next_key_at)
}

/// Grupos de alarma (0x4D), registro (0x4E) y escaneo (0x4F) del bloque 4010: secciones `u32 id | 12 bytes 0`
/// seguidas de entradas `u32 id | u32 id de nombre | u32 caracteres | nombre`. Con varios targets, el `k`-ésimo par
/// 4010/4011.
fn groups(b: &[u8], k: usize) -> BTreeMap<&'static str, BTreeMap<u32, String>> {
    let mut out: BTreeMap<&'static str, BTreeMap<u32, String>> = [("alarm", BTreeMap::new()), ("logging", BTreeMap::new()), ("scan", BTreeMap::new())].into();
    let (Some(&g0), Some(&g1)) = (find_all(b, &class_header(CLS_GROUPS)).get(k), find_all(b, &class_header(CLS_FOLDERS)).get(k)) else { return out };
    if g1 <= g0 {
        return out;
    }
    let blk = &b[g0..g1];
    let mut section: Option<&'static str> = None;
    let mut p = 8;
    while p + 12 < blk.len() {
        let id = u32_at(blk, p).unwrap_or_default();
        let sec = match id {
            0x4D => Some("alarm"),
            0x4E => Some("logging"),
            0x4F => Some("scan"),
            _ => None,
        };
        if sec.is_some() && blk.get(p + 8..p + 20) == Some(&[0u8; 12][..]) {
            section = sec;
            p += 20;
            continue;
        }
        let n = u32_at(blk, p + 8).unwrap_or_default() as usize;
        if let Some(s) = section {
            if (1..64).contains(&n) && p + 12 + 2 * n <= blk.len() {
                if let Some(name) = utf16(&blk[p + 12..p + 12 + 2 * n]) {
                    if !name.is_empty() && name != "None" && name.chars().all(|c| !c.is_control()) {
                        out.get_mut(s).unwrap().insert(id, name);
                        p += 12 + 2 * n;
                        continue;
                    }
                }
            }
        }
        p += 1;
    }
    out
}

/// Para las escrituras: reemplaza `b[start..end]` y actualiza el campo de longitud.
fn splice(b: &mut Vec<u8>, start: usize, end: usize, new: &[u8]) {
    b.splice(start..end, new.iter().copied());
    let len = (b.len() - 9) as u32;
    put_u32(b, 4, len);
}

#[cfg(test)]
mod tests {
    use super::props::get;
    use super::types_indirect::build_indirect_dyn;
    use super::*;

    const MODBUS: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";

    fn modbus() -> Option<TagDb> {
        let p = std::path::Path::new(MODBUS);
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(p).unwrap();
        Some(TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap())
    }

    fn find<'a>(all: &'a [VariableInfo], name: &str) -> &'a VariableInfo {
        all.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("falta {name}"))
    }

    /// Las plantillas de las referencias indirectas (`MyController.%s.wComErrorCode` de `wRefComErrorCode`) frenan
    /// renombrar lo que pueden nombrar.
    #[test]
    fn finds_what_indirect_references_can_reach() {
        let Some(db) = modbus() else { return };
        let target = db.vars.iter().find(|v| v.name.ends_with(".wComErrorCode")).unwrap().name.clone();
        let folder = target.rsplit_once('.').unwrap().0.to_owned();
        assert_eq!(db.indirect_hit(&target, false).map(|h| h.0).as_deref(), Some("wRefComErrorCode"));
        assert!(db.indirect_hit(&folder, true).is_some(), "{folder}");
        assert!(db.indirect_hit("MyController", true).is_some(), "la parte fija la nombra");
        assert!(db.indirect_hit("MyController.Energy", true).is_none());
        assert!(db.indirect_hit("MyController.Energy.reTotalEnergy", false).is_none());
    }

    /// Lectura del ejemplo Modbus de la instalación (sin Vijeo): coincide con lo que exporta Vijeo en el XML
    /// (comprobado variable por variable con `compare_with_exported_xml`).
    #[test]
    fn reads_the_modbus_example() {
        let Some(db) = modbus() else { return };
        let all = db.variables("HMI", true, false);
        assert_eq!(all.len(), 183);
        let e = find(&all, "MyController.Energy.reTotalEnergy");
        assert_eq!((e.data_type.as_str(), e.source.as_str(), e.address.as_deref()), ("REAL", "External", Some("%MF16")));
        assert_eq!(e.extra.get("ScanGroup").map(String::as_str), Some("M221_Controller"));
        let s = find(&all, "sRefStringForComErrCodes");
        assert_eq!((s.data_type.as_str(), s.extra.get("InitialValue").map(String::as_str), s.extra.get("NoOfBytes").map(String::as_str)), ("STRING", Some("ATV_Motor_67"), Some("12")));
        assert_eq!(find(&all, "diNumberofActAlarms").data_type, "Integer");
        assert_eq!(find(&all, "wRefComErrorCode").extra.get("Reference").map(String::as_str), Some("MyController.%s.wComErrorCode"));
        assert!(!all.iter().any(|v| v.name.starts_with('_')), "sin las del sistema");
        assert_eq!(db.folders.len(), 15);
    }

    /// Carpetas y variables nuevas, cambios y borrados en memoria: se releen como se pidieron y el resto no cambia.
    #[test]
    fn edits_round_trip() {
        let Some(mut db) = modbus() else { return };
        let before = db.variables("HMI", true, false);
        let ext = |a: &str| Settings { source: Some("External".into()), address: Some(a.into()), ..Default::default() };
        assert!(db.add_folder("Mcp.Sub").unwrap());
        assert!(!db.add_folder("Mcp").unwrap());
        db.add_variable("Mcp.Contador", "INT", &Settings { initial_value: Some("-5".into()), description: Some("de prueba".into()), ..Default::default() }).unwrap();
        db.add_variable("Mcp.Sub.Marcha", "BOOL", &ext("%M300")).unwrap();
        db.add_variable("Mcp.Nivel", "REAL", &Settings { initial_value: Some("1.5".into()), ..Default::default() }).unwrap();
        db.add_variable("Mcp.Texto", "STRING", &Settings { initial_value: Some("hola".into()), ..Default::default() }).unwrap();
        db.add_variable("McpRaiz", "DINT", &Settings::default()).unwrap();
        assert!(db.add_variable("Mcp.Udint", "UDINT", &Settings::default()).unwrap_err().contains("External"));
        db.add_variable("MyController.Energy.iNueva", "UINT", &ext("%MW400")).unwrap();
        db.set_variable("MyController.Energy.iTimeSec", &Settings { address: Some("%MW99".into()), description: Some("segundos".into()), ..Default::default() }).unwrap();
        db.set_variable("sRefStringForComErrCodes", &Settings { string_bytes: Some(30), ..Default::default() }).unwrap();
        for (name, ty, s) in [
            ("Mcp.Contador", "INT", Settings::default()),
            ("Mcp.Malo", "WORD", Settings::default()),
            ("Mcp.Ext", "INT", Settings { source: Some("External".into()), ..Default::default() }),
            ("Mcp.Ini", "INT", Settings { initial_value: Some("70000".into()), ..Default::default() }),
            ("Mcp.Grupo", "INT", Settings { source: Some("External".into()), address: Some("%MW1".into()), scan_group: Some("NoExiste".into()), ..Default::default() }),
        ] {
            assert!(db.add_variable(name, ty, &s).is_err(), "{name}");
        }
        db.delete_variable("xRTCSyncDone").unwrap();
        assert!(db.delete_folder("Mcp").is_err(), "no está vacía");
        db.add_folder("Vacia").unwrap();
        db.delete_folder("Vacia").unwrap();
        // Releer desde los bytes, como al abrir el .vdz guardado.
        let (b, ns) = db.into_streams();
        let db = TagDb::parse(b, ns).unwrap();
        let after = db.variables("HMI", true, false);
        let c = find(&after, "Mcp.Contador");
        assert_eq!((c.data_type.as_str(), c.source.as_str(), c.description.as_deref(), c.extra.get("InitialValue").map(String::as_str)), ("INT", "Internal", Some("de prueba"), Some("-5")));
        let m = find(&after, "Mcp.Sub.Marcha");
        assert_eq!((m.data_type.as_str(), m.source.as_str(), m.address.as_deref(), m.extra.get("ScanGroup").map(String::as_str)), ("BOOL", "External", Some("%M300"), Some("M221_Controller")));
        assert_eq!(find(&after, "Mcp.Nivel").extra.get("InitialValue").map(String::as_str), Some("1.5"));
        assert_eq!(find(&after, "Mcp.Texto").extra.get("NoOfBytes").map(String::as_str), Some("20"));
        assert_eq!(find(&after, "McpRaiz").data_type, "DINT");
        assert_eq!(find(&after, "MyController.Energy.iNueva").address.as_deref(), Some("%MW400"));
        let t = find(&after, "MyController.Energy.iTimeSec");
        assert_eq!((t.address.as_deref(), t.description.as_deref()), (Some("%MW99"), Some("segundos")));
        assert_eq!(find(&after, "sRefStringForComErrCodes").extra.get("NoOfBytes").map(String::as_str), Some("30"));
        assert!(!after.iter().any(|v| v.name == "xRTCSyncDone"));
        assert!(db.find_folder("Mcp.Sub").is_some() && db.find_folder("Vacia").is_none());
        // El resto, igual.
        let touched = ["MyController.Energy.iTimeSec", "sRefStringForComErrCodes", "xRTCSyncDone"];
        for v in before.iter().filter(|v| !touched.contains(&v.name.as_str())) {
            let a = find(&after, &v.name);
            assert_eq!((&a.data_type, &a.source, &a.address, &a.description, &a.extra), (&v.data_type, &v.source, &v.address, &v.description, &v.extra), "{}", v.name);
        }
        assert_eq!(after.len(), before.len() + 6 - 1);
    }

    /// Lee el `.vdz` de `TAGDB_VDZ` y compara sus variables con las del XML exportado por Vijeo (`TAGDB_XML`).
    #[test]
    #[ignore]
    fn compare_with_exported_xml() {
        let vdz = std::path::PathBuf::from(std::env::var("TAGDB_VDZ").unwrap());
        let xml = std::fs::read_to_string(std::env::var("TAGDB_XML").unwrap()).unwrap();
        let mut c = crate::swx::open_vdz(&vdz).unwrap();
        let db = TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap();
        eprintln!("carpetas {:?}", db.folder_paths());
        eprintln!("tipos {:?}", db.types.iter().map(|t| format!("{}={} ({} miembros)", t.key, t.name, t.members.len())).collect::<Vec<_>>());
        eprintln!("grupos {:?}", db.groups);
        let doc = crate::vxml::parse(&xml).unwrap();
        let t = crate::vxml::targets(&doc)[0];
        let want = crate::vxml::variables(t);
        let got = db.variables("", false, false);
        eprintln!("XML {} variables, TagDatabase {}", want.len(), got.len());
        let mut types: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
        let mut diffs = 0;
        for w in &want {
            let Some(g) = got.iter().find(|g| g.name == w.name) else {
                eprintln!("FALTA {}", w.name);
                diffs += 1;
                continue;
            };
            let code = db.vars.iter().find(|v| v.name == w.name).and_then(|v| get(&v.props, prop::TYPE)).map(|p| p.display()).unwrap_or("-".into());
            *types.entry(w.data_type.clone()).or_default().entry(format!("{} (código {code})", g.data_type)).or_default() += 1;
            let mut d = Vec::new();
            if g.source != w.source {
                d.push(format!("source {} ≠ {}", g.source, w.source));
            }
            if g.address != w.address {
                d.push(format!("address {:?} ≠ {:?}", g.address, w.address));
            }
            if g.description != w.description {
                d.push(format!("description {:?} ≠ {:?}", g.description, w.description));
            }
            for k in ["ScanGroup", "InitialValue", "NoOfBytes"] {
                if g.extra.get(k) != w.extra.get(k) {
                    d.push(format!("{k} {:?} ≠ {:?}", g.extra.get(k), w.extra.get(k)));
                }
            }
            if !d.is_empty() {
                diffs += 1;
                if diffs < 40 {
                    eprintln!("{}: {}", w.name, d.join("; "));
                }
            }
        }
        for g in &got {
            if !want.iter().any(|w| w.name == g.name) {
                eprintln!("SOBRA {}", g.name);
            }
        }
        eprintln!("tipos XML → TagDatabase: {types:#?}");
        eprintln!("diferencias: {diffs}");
    }


    /// Los cuatro ejemplos de Machine Expert Basic contra su XML (corpus de `docs/`): mismas variables y el mismo `extra`
    /// campo por campo, salvo `AlarmGroup` (sólo lo da la lectura offline) y el formato que Vijeo exporta por defecto en
    /// las externas de tipo `Integer` (no está en la base). Sin la instalación o el corpus, no hace nada.
    #[test]
    fn extra_matches_the_exported_xml() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/xml");
        let examples = std::path::Path::new(MODBUS).parent().unwrap();
        let integer_format = ["BitWidth", "DataFormat", "DataLength", "OffsetBitNo", "Signed"];
        let mine = corpus.parent().unwrap().to_owned();
        let mut checked_alarms = 0;
        for (v, x) in [
            ("Compact_Hardwired_M221", "Compact_Hardwired_M221"),
            ("Compact_Modbus SL_M221_Book", "Compact_Modbus SL_M221 Book"),
            ("MaterialWork_Drill_HW_M221", "Material Working_Drill machine_H"),
            ("Packaging_TempCtrl_HW_M221", "Packaging_TempCtrl_HW_M221"),
            ("McpAlarmas", "McpAlarmas"),
        ] {
            let dir = if v.starts_with("Mcp") { &mine } else { examples };
            let (vdz, xml) = (dir.join(format!("{v}.vdz")), corpus.join(format!("{x}.vxml")));
            if !vdz.is_file() || !xml.is_file() {
                continue;
            }
            let mut c = crate::swx::open_vdz(&vdz).unwrap();
            let mut db = TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap();
            db.messages = crate::langdb::load(&mut c, 0).unwrap().1.unwrap().texts();
            let text = crate::reports::decode_text(&std::fs::read(&xml).unwrap());
            let doc = crate::vxml::parse(&text).unwrap();
            let want = crate::vxml::variables(crate::vxml::targets(&doc)[0]);
            let got = db.variables("", false, false);
            assert_eq!(want.len(), got.len(), "{v}");
            for w in &want {
                let g = got.iter().find(|g| g.name == w.name).unwrap_or_else(|| panic!("{v}: falta {}", w.name));
                for k in w.extra.keys().chain(g.extra.keys()) {
                    let skip = w.data_type == "Integer" && w.source == "External" && integer_format.contains(&k.as_str());
                    assert!(skip || w.extra.get(k) == g.extra.get(k), "{v} {} {k}: XML {:?} offline {:?}", w.name, w.extra.get(k), g.extra.get(k));
                }
                checked_alarms += w.extra.contains_key("AlarmMessage") as usize;
            }
        }
        if examples.is_dir() {
            assert!(checked_alarms > 50, "{checked_alarms} alarmas comparadas");
        }
    }

    /// Proyecto hecho con Import Variables (`docs/`): AlHigh, AlLow (When Low), AlSev5 (severidad 5), AlLow999 y
    /// SinAlarma, todas internas y sin grupo.
    fn alarm_project() -> Option<(TagDb, crate::langdb::LangTable)> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpAlarmas.vdz");
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(&p).unwrap();
        let mut db = TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap();
        let lang = crate::langdb::load(&mut c, 0).unwrap().1.unwrap();
        db.messages = lang.texts();
        Some((db, lang))
    }

    fn reread(db: TagDb, lang: &crate::langdb::LangTable) -> TagDb {
        let (b, ns) = db.into_streams();
        let mut again = TagDb::parse(b, ns).unwrap();
        again.messages = crate::langdb::LangTable::parse(lang.b.clone()).unwrap().texts();
        again
    }

    /// Crear una alarma como la deja Import Variables: mismas propiedades que AlLow999 y el mensaje en la tabla.
    #[test]
    fn creates_alarms_like_import_variables() {
        let Some((mut db, mut lang)) = alarm_project() else { return };
        let want: Vec<Prop> = db.find_var("AlLow999").unwrap().props.iter().filter(|p| p.id != prop::NAME && p.id != prop::ALARM_MESSAGE).cloned().collect();
        let a = AlarmSettings { message: Some("Nueva por bajo".into()), trigger: Some("when low".into()), severity: Some(999), ..Default::default() };
        db.set_alarm("SinAlarma", &a, &mut lang).unwrap();
        let got = db.find_var("SinAlarma").unwrap().props.clone();
        assert_eq!(got.iter().filter(|p| p.id != prop::NAME && p.id != prop::ALARM_MESSAGE).cloned().collect::<Vec<_>>(), want);
        let id = get(&got, prop::ALARM_MESSAGE).and_then(Prop::int).unwrap();
        assert_eq!(id, 20, "el siguiente id de texto del proyecto");
        let db = reread(db, &lang);
        let all = db.variables("", false, false);
        let v = find(&all, "SinAlarma");
        assert_eq!(v.extra.get("AlarmMessage").map(String::as_str), Some("Nueva por bajo"));
        assert_eq!(v.extra.get("AlarmTriggerCondition").map(String::as_str), Some("When Low"));
        assert_eq!(v.extra.get("AlarmSeverity").map(String::as_str), Some("999"));
        assert_eq!(v.extra.get("AlarmGroup").map(String::as_str), Some("None"));
        assert_eq!(v.extra.get("Alarm").map(String::as_str), Some("Enabled"));
    }

    /// Cambiar, desactivar y quitar; con un grupo que no existe, error sin tocar nada.
    #[test]
    fn changes_disables_and_deletes_alarms() {
        let Some((mut db, mut lang)) = alarm_project() else { return };
        let original = db.b.clone();
        let texts = lang.entries.len();
        assert!(db.set_alarm("AlHigh", &AlarmSettings { group: Some("NoExiste".into()), ..Default::default() }, &mut lang).unwrap_err().contains("AlarmGroup1"));
        assert!(db.set_alarm("SinAlarma", &AlarmSettings::default(), &mut lang).unwrap_err().contains("message"));
        assert_eq!(db.b, original);
        let a = AlarmSettings { message: Some("Cambiado".into()), trigger: Some("when low".into()), severity: Some(1), group: Some("AlarmGroup1".into()), ..Default::default() };
        db.set_alarm("AlSev5", &a, &mut lang).unwrap();
        db.set_alarm("AlLow", &AlarmSettings { enabled: Some(false), ..Default::default() }, &mut lang).unwrap();
        db.delete_alarm("AlHigh", &mut lang).unwrap();
        assert_eq!(lang.entries.len(), texts - 1);
        assert!(db.delete_alarm("AlHigh", &mut lang).is_err());
        let db = reread(db, &lang);
        let all = db.variables("", false, false);
        let s5 = &find(&all, "AlSev5").extra;
        assert_eq!((s5["AlarmMessage"].as_str(), s5["AlarmTriggerCondition"].as_str(), s5["AlarmSeverity"].as_str(), s5["AlarmGroup"].as_str()), ("Cambiado", "When Low", "1", "AlarmGroup1"));
        let low = &find(&all, "AlLow").extra;
        assert_eq!((low["Alarm"].as_str(), low["AlarmMessage"].as_str()), ("Disabled", "Alarma por bajo"));
        assert!(!low.contains_key("AlarmTriggerCondition"));
        assert!(!find(&all, "AlHigh").extra.keys().any(|k| k.starts_with("Alarm")));
        // Volver a activarla deja la condición que tenía.
        let mut db = db;
        db.set_alarm("AlLow", &AlarmSettings { enabled: Some(true), ..Default::default() }, &mut lang).unwrap();
        assert_eq!(find(&db.variables("", false, false), "AlLow").extra["AlarmTriggerCondition"], "When Low");
    }

    /// Sin Vijeo sólo alarmas de BOOL.
    #[test]
    fn refuses_alarms_of_numeric_variables() {
        let Some((mut db, mut lang)) = alarm_project() else { return };
        db.add_variable("Numero", "INT", &Settings::default()).unwrap();
        assert!(db.set_alarm("Numero", &AlarmSettings { message: Some("x".into()), ..Default::default() }, &mut lang).unwrap_err().contains("BOOL"));
    }

    /// Proyecto de prueba con dos targets (Primero y Segundo, hecho con Vijeo): `Comun` en los dos (INT y DINT) y una
    /// carpeta propia en cada uno. Está en `docs/` (local); sin él, las pruebas no hacen nada.
    fn two_targets() -> Option<TagDb> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpDosTargets.vdz");
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(&p).unwrap();
        Some(TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap())
    }

    fn summary(db: &TagDb, target: &str) -> Vec<(String, String)> {
        db.variables(target, true, false).into_iter().map(|v| (v.name, v.data_type)).collect()
    }

    #[test]
    fn reads_each_target_of_a_two_target_project() {
        let Some(mut db) = two_targets() else { return };
        assert_eq!(db.targets, 2);
        let pairs = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert_eq!(summary(&db, "Primero"), pairs(&[("CarpUno.UnoDentro", "BOOL"), ("Comun", "INT"), ("UnoRaiz", "INT")]));
        assert_eq!(db.folder_paths(), ["CarpUno"]);
        assert!(db.variables("Primero", false, true).iter().any(|v| v.name == "_CurPanelID"));
        db.select(1).unwrap();
        assert_eq!(summary(&db, "Segundo"), pairs(&[("CarpDos.DosDentro", "BOOL"), ("Comun", "DINT"), ("DosRaiz", "REAL")]));
        assert_eq!(db.folder_paths(), ["CarpDos"]);
        assert!(db.select(2).is_err());
    }

    /// Cambios en un target: se releen en él y el otro queda igual.
    #[test]
    fn edits_one_target_and_leaves_the_other() {
        for k in 0..2 {
            let Some(mut db) = two_targets() else { return };
            let names = ["Primero", "Segundo"];
            db.select(1 - k).unwrap();
            let other = summary(&db, names[1 - k]);
            let other_groups = db.groups.clone();
            db.select(k).unwrap();
            let groups = db.groups.clone();
            db.add_folder("Nueva.Sub").unwrap();
            db.add_variable("Nueva.Sub.Marcha", "BOOL", &Settings::default()).unwrap();
            db.add_variable("Comun2", "REAL", &Settings { initial_value: Some("2.5".into()), ..Default::default() }).unwrap();
            db.set_variable("Comun", &Settings { description: Some("cambiada".into()), ..Default::default() }).unwrap();
            let (b, ns) = db.into_streams();
            let mut again = TagDb::parse(b, ns).unwrap();
            again.select(k).unwrap();
            let all = again.variables(names[k], true, false);
            assert!(all.iter().any(|v| v.name == "Nueva.Sub.Marcha" && v.data_type == "BOOL"), "{all:?}");
            assert!(all.iter().any(|v| v.name == "Comun2" && v.data_type == "REAL"));
            assert_eq!(find(&all, "Comun").description.as_deref(), Some("cambiada"));
            assert_eq!(again.groups, groups);
            again.delete_variable("Nueva.Sub.Marcha").unwrap();
            again.delete_folder("Nueva.Sub").unwrap();
            again.delete_folder("Nueva").unwrap();
            let (b, ns) = again.into_streams();
            let mut again = TagDb::parse(b, ns).unwrap();
            again.select(1 - k).unwrap();
            assert_eq!(summary(&again, names[1 - k]), other);
            assert_eq!(again.groups, other_groups);
            assert!(again.variables(names[1 - k], true, false).iter().all(|v| v.description.as_deref() != Some("cambiada")));
        }
    }

    /// Lote transaccional O(N): crea 100 variables + carpetas + cambios + borrados sin reindexado O(N²), más rollback.
    #[test]
    fn batch_edits_and_rollback() {
        let Some(mut db) = modbus() else { return };
        let snap_b = db.b.clone();
        let snap_ns = db.ns.clone();
        // Rollback si falla dentro del lote.
        let err = db.batch(|d| {
            d.add_folder("BatchTmp")?;
            d.add_variable("BatchTmp.V1", "INT", &Settings::default())?;
            Err::<(), String>("error forzado".into())
        });
        assert!(err.is_err());
        assert_eq!((&db.b, &db.ns), (&snap_b, &snap_ns));
        assert!(db.find_var("BatchTmp.V1").is_none());

        // Lote con muchas operaciones seguidas.
        db.batch(|d| {
            d.add_folder("Lote.Sub")?;
            for i in 0..80 {
                d.add_variable(&format!("Lote.Sub.Var{i}"), "INT", &Settings { initial_value: Some(i.to_string()), ..Default::default() })?;
            }
            d.set_variable("Lote.Sub.Var10", &Settings { description: Some("editada".into()), ..Default::default() })?;
            d.rename_variable("Lote.Sub.Var20", "Var20Ren")?;
            d.move_variable("Lote.Sub.Var30", "Lote")?;
            d.delete_variable("Lote.Sub.Var5")?;
            Ok(())
        })
        .unwrap();

        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        assert!(again.find_var("Lote.Sub.Var5").is_none());
        assert_eq!(find(&again.variables("H", false, false), "Lote.Sub.Var10").description.as_deref(), Some("editada"));
        assert!(again.find_var("Lote.Sub.Var20Ren").is_some());
        assert!(again.find_var("Lote.Var30").is_some());
        assert!(again.find_var("Lote.Sub.Var79").is_some());
    }

    /// Propiedades escalares adicionales: Sharing (Read Only), Retentive, InputRange y DataScaling.
    #[test]
    fn extra_scalar_properties_round_trip() {
        let Some(mut db) = modbus() else { return };
        let extra_int = ExtraSettings {
            sharing: Some("Read Only".into()),
            retentive: Some(true),
            input_range: Some(InputRangeSpec { enabled: true, min: -10.5, max: 250.5 }),
            data_scaling: None,
        };
        db.add_variable_ext("McpExtInt", "REAL", &Settings { initial_value: Some("1.25".into()), ..Default::default() }, &extra_int).unwrap();
        let extra_scale = ExtraSettings {
            sharing: Some("Read Only".into()),
            retentive: None,
            input_range: None,
            data_scaling: Some(DataScalingSpec { enabled: true, raw_min: 0.0, raw_max: 1000.0, scaled_min: 0.0, scaled_max: 100.0 }),
        };
        db.add_variable_ext("McpExtScale", "INT", &Settings { source: Some("External".into()), address: Some("%MW555".into()), ..Default::default() }, &extra_scale).unwrap();
        // Retentive en External se rechaza.
        assert!(db.set_extra_settings("McpExtScale", &ExtraSettings { retentive: Some(true), ..Default::default() }).is_err());

        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        let all = again.variables("H", false, false);
        let vi = find(&all, "McpExtInt");
        assert_eq!(vi.extra.get("Sharing").map(String::as_str), Some("Read Only"));
        assert_eq!(vi.extra.get("Retentive").map(String::as_str), Some("Enabled"));
        assert_eq!(vi.extra.get("InputRange").map(String::as_str), Some("-10.5..250.5"));
        let vs = again.find_var("McpExtScale").unwrap();
        assert_eq!(get(&vs.props, prop::DATA_SCALING).and_then(Prop::int), Some(1));
        assert_eq!(get(&vs.props, prop::RAW_MAX).and_then(Prop::double), Some(1000.0));
        assert_eq!(get(&vs.props, prop::SCALED_MAX).and_then(Prop::double), Some(100.0));
    }

    /// Parseo de UDTs con miembros STRING (propiedades en 4003), creación de UDT nuevo e instancia de estructura.
    #[test]
    fn udt_and_structure_instance_round_trip() {
        let Some(mut db) = modbus() else { return };
        // Verificar también que Hardwired parsea TEWdgtVal con sus 3 miembros (incluyendo STRING con prop::BYTES).
        let hw = std::path::Path::new(MODBUS).with_file_name("Compact_Hardwired_M221.vdz");
        if hw.is_file() {
            let mut c = crate::swx::open_vdz(&hw).unwrap();
            let hdb = TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap();
            let te = hdb.types.iter().find(|t| t.name == "TEWdgtVal").expect("TEWdgtVal debe parsearse con sus 3 miembros");
            assert_eq!(te.members.len(), 3);
            assert_eq!(te.members[1].1, "sDateRst");
            assert_eq!(te.member_props[&2][0].int(), Some(80));
        }

        let key = db
            .add_data_type(
                "McpBomba",
                &[
                    MemberSpec { name: "Marcha".into(), data_type: "BOOL".into(), string_bytes: None },
                    MemberSpec { name: "Velocidad".into(), data_type: "REAL".into(), string_bytes: None },
                    MemberSpec { name: "Etiqueta".into(), data_type: "STRING".into(), string_bytes: Some(32) },
                ],
            )
            .unwrap();
        assert!(key > 100);
        let mut mset = BTreeMap::new();
        mset.insert("Marcha".into(), Settings { address: Some("%M400".into()), description: Some("Run".into()), ..Default::default() });
        mset.insert("Velocidad".into(), Settings { address: Some("%MF402".into()), ..Default::default() });
        db.add_structure_variable(
            "Bombas.B1",
            "McpBomba",
            &Settings { source: Some("External".into()), description: Some("Bomba 1".into()), ..Default::default() },
            &mset,
        )
        .unwrap();

        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        let ty = again.types.iter().find(|t| t.name == "McpBomba").unwrap();
        assert_eq!(ty.key, key);
        assert_eq!(ty.members.len(), 3);
        let all = again.variables("H", true, false);
        assert_eq!(find(&all, "Bombas.B1").data_type, "McpBomba");
        let m1 = find(&all, "Bombas.B1.Marcha");
        assert_eq!((m1.data_type.as_str(), m1.source.as_str(), m1.address.as_deref(), m1.description.as_deref()), ("BOOL", "External", Some("%M400"), Some("Run")));
        assert_eq!(find(&all, "Bombas.B1.Velocidad").address.as_deref(), Some("%MF402"));
        assert_eq!(find(&all, "Bombas.B1.Etiqueta").extra.get("NoOfBytes").map(String::as_str), Some("32"));
    }

    /// Variables indirectas: el bloque `ndyn = 3` generado coincide byte a byte con `wRefComErrorCode` de Vijeo 6.3,
    /// y la creación / edición / reescritura de plantillas hace round-trip limpio.
    #[test]
    fn indirect_variables_and_template_rewrite() {
        let Some(mut db) = modbus() else { return };
        // Comparar byte a byte el bloque ndyn generado contra el real de `wRefComErrorCode` (vid=310).
        let orig = db.find_var("wRefComErrorCode").unwrap().clone();
        let orig_dyn = &db.b[orig.props_end..orig.end - 8]; // antes de n_children(4) + MARK(4)
        let (_, pfull, praw) = db.tag_link("sRefStringForComErrCodes").unwrap();
        assert_eq!(build_indirect_dyn(&praw, &pfull), orig_dyn, "bloque ndyn de variable indirecta idéntico byte a byte a Vijeo 6.3");

        db.add_indirect_variable("McpInd", "UINT", "MyController.%s.wComErrorCode", "sRefStringForComErrCodes", Some("Indirecta prueba")).unwrap();
        db.set_indirect_template("McpInd", "MyController.Sub.%s.wComErrorCode").unwrap();
        let rewritten = db.rewrite_indirect_templates("MyController", "Plc1", true).unwrap();
        assert!(rewritten.iter().any(|(n, _, new_t)| n == "wRefComErrorCode" && new_t == "Plc1.%s.wComErrorCode"));
        assert!(rewritten.iter().any(|(n, _, new_t)| n == "McpInd" && new_t == "Plc1.Sub.%s.wComErrorCode"));

        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        let all = again.variables("H", false, false);
        assert_eq!(find(&all, "McpInd").extra.get("Reference").map(String::as_str), Some("Plc1.Sub.%s.wComErrorCode"));
        assert_eq!(find(&all, "wRefComErrorCode").extra.get("Reference").map(String::as_str), Some("Plc1.%s.wComErrorCode"));
    }

    /// Renombrar grupo de alarmas en bloque 4010 + NameServer.
    #[test]
    fn renames_alarm_group_in_4010_and_nameserver() {
        let Some(mut db) = modbus() else { return };
        let before_groups = db.alarm_groups();
        assert!(before_groups.iter().any(|(_, n)| n == "Motor1"));
        let id = db.rename_alarm_group("Motor1", "MotorPrincipal").unwrap();
        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        assert_eq!(again.groups["alarm"].get(&id).map(String::as_str), Some("MotorPrincipal"));
        assert!(!again.groups["alarm"].values().any(|n| n == "Motor1"));
    }

    /// Importación masiva desde CSV generado por `varcsv::build` (incluidas carpetas, bits, alarmas BOOL, Sharing y Retentive).
    #[test]
    fn imports_csv_generated_by_varcsv() {
        let Some((mut db, mut lang)) = alarm_project() else { return };
        let specs: Vec<vijeo_core::VariableSpec> = serde_json::from_value(serde_json::json!([
            { "name": "Csv.Run", "data_type": "BOOL", "source": "Internal", "initial_value": "On", "retentive": true, "description": "Marcha", "alarm": { "message": "Paro CSV", "trigger": "when low", "severity": 3, "group": "AlarmGroup1" } },
            { "name": "Csv.Count", "data_type": "INT", "source": "Internal", "initial_value": "42", "sharing": "Read Only" },
            { "name": "Csv.Msg", "data_type": "STRING", "source": "Internal", "string_length": 24, "initial_value": "hola" },
            { "name": "AlHigh", "data_type": "BOOL", "source": "Internal", "description": "no sobreescribir" }
        ]))
        .unwrap();
        let csv = crate::varcsv::build(&specs, "Language1", "6.3.0").unwrap();
        // Dry-run no toca nada.
        let snap = (db.b.clone(), lang.b.clone());
        let dry = db.import_csv(&csv.text, Some(&mut lang), &CsvImportOptions { replace_existing: false, dry_run: true }).unwrap();
        assert_eq!((dry.added, dry.skipped.len(), dry.folders_created), (3, 1, 1));
        assert_eq!((&db.b, &lang.b), (&snap.0, &snap.1));

        // Import real desde bytes UTF-16LE con BOM.
        let (utf16_bytes, _) = crate::varcsv::encode(&csv.text, true);
        let rep = db.import_csv_bytes(&utf16_bytes, Some(&mut lang), &CsvImportOptions { replace_existing: false, dry_run: false }).unwrap();
        assert_eq!((rep.added, rep.updated, rep.skipped.len()), (3, 0, 1));
        let again = reread(db, &lang);
        let all = again.variables("H", false, false);
        let run = find(&all, "Csv.Run");
        assert_eq!(run.extra.get("Retentive").map(String::as_str), Some("Enabled"));
        assert_eq!(run.extra.get("AlarmMessage").map(String::as_str), Some("Paro CSV"));
        assert_eq!(run.extra.get("AlarmTriggerCondition").map(String::as_str), Some("When Low"));
        assert_eq!(run.extra.get("AlarmSeverity").map(String::as_str), Some("3"));
        assert_eq!(run.extra.get("AlarmGroup").map(String::as_str), Some("AlarmGroup1"));
        assert_eq!(find(&all, "Csv.Count").extra.get("Sharing").map(String::as_str), Some("Read Only"));
        assert_eq!(find(&all, "Csv.Msg").extra.get("NoOfBytes").map(String::as_str), Some("24"));
    }

    fn analog_alarm_project() -> Option<(TagDb, crate::langdb::LangTable)> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF");
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_swx(&p).unwrap();
        let mut db = TagDb::parse(crate::swx::stream(&mut c, "/Services/TagDatabase").unwrap(), crate::swx::stream(&mut c, "/Services/NameServer").unwrap()).unwrap();
        let lang = crate::langdb::load(&mut c, 0).unwrap().1.unwrap();
        db.messages = lang.texts();
        Some((db, lang))
    }

    /// Decodificación exacta de `analogicalarm.SwxCF`: `REAL01` (LoLo=0, Lo=23, Hi=123, HiHi=1241, AlarmGroup1),
    /// `DINT01` (alarma habilitada sin límites activos) e `Integer01` (sin alarma).
    #[test]
    fn decodes_analog_alarm_corpus() {
        let Some((db, _lang)) = analog_alarm_project() else { return };
        let real_info = db.alarm_info_by_name("REAL01").expect("REAL01 debe tener alarma");
        assert!(real_info.enabled);
        assert_eq!(real_info.group, "AlarmGroup1");
        assert_eq!(real_info.severity, 1);
        assert_eq!(real_info.message, None);
        let num = real_info.numeric.expect("REAL01 debe tener NumericAlarmInfo");
        assert_eq!(num.alarm_type, NumericAlarmType::Limit);
        assert_eq!(num.deadband, 0.0);
        assert_eq!((num.lolo, num.lo, num.hi, num.hihi), (Some(0.0), Some(23.0), Some(123.0), Some(1241.0)));
        assert_eq!((num.target, num.minor, num.major), (None, None, None));

        let dint_info = db.alarm_info_by_name("DINT01").expect("DINT01 debe tener alarma");
        assert!(dint_info.enabled);
        assert_eq!(dint_info.group, "AlarmGroup1");
        let dnum = dint_info.numeric.expect("DINT01 debe tener NumericAlarmInfo");
        assert_eq!(dnum.alarm_type, NumericAlarmType::Limit);
        assert_eq!((dnum.lolo, dnum.lo, dnum.hi, dnum.hihi), (None, None, None, None));

        assert!(db.alarm_info_by_name("Integer01").is_none());

        let all = db.variables("Target1", false, false);
        let r = find(&all, "REAL01");
        assert_eq!(r.extra.get("Alarm").map(String::as_str), Some("Enabled"));
        assert_eq!(r.extra.get("AlarmType").map(String::as_str), Some("Limit Alarms"));
        assert_eq!(r.extra.get("AlarmGroup").map(String::as_str), Some("AlarmGroup1"));
        assert_eq!(r.extra.get("AlarmLoLo").map(String::as_str), Some("0"));
        assert_eq!(r.extra.get("AlarmLo").map(String::as_str), Some("23"));
        assert_eq!(r.extra.get("AlarmHi").map(String::as_str), Some("123"));
        assert_eq!(r.extra.get("AlarmHiHi").map(String::as_str), Some("1241"));
        assert_eq!(r.extra.get("AlarmDeadband").map(String::as_str), Some("0"));
        assert!(!find(&all, "Integer01").extra.contains_key("Alarm"));
    }

    /// Edición de límites/deadband/mensaje en `REAL01`, creación de alarma numérica en variable nueva (`INT` con negativos
    /// y `REAL` por desviación), validaciones, borrado y round-trip completo desde bytes.
    #[test]
    fn edits_creates_and_deletes_numeric_alarms_round_trip() {
        let Some((mut db, mut lang)) = analog_alarm_project() else { return };
        // 1. Editar REAL01: cambiar límites, deadband, mensaje, severidad y desactivar LoLo.
        db.set_numeric_alarm(
            "REAL01",
            &NumericAlarmSettings {
                message: Some("Temperatura fuera de rango".into()),
                deadband: Some(2.5),
                lolo: Some(None),
                lo: Some(Some(10.5)),
                hi: Some(Some(85.0)),
                hihi: Some(Some(100.0)),
                severity: Some(4),
                ..Default::default()
            },
            &mut lang,
        )
        .unwrap();

        // 2. Añadir alarma de límites a una variable INT nueva (con límite negativo -> ty=3 i32).
        db.add_variable("TempInt", "INT", &Settings { initial_value: Some("20".into()), ..Default::default() }).unwrap();
        db.set_numeric_alarm(
            "TempInt",
            &NumericAlarmSettings {
                message: Some("Temp INT alerta".into()),
                deadband: Some(1.0),
                lolo: Some(Some(-20.0)),
                lo: Some(Some(-5.0)),
                hi: Some(Some(60.0)),
                hihi: Some(Some(80.0)),
                severity: Some(2),
                group: Some("AlarmGroup1".into()),
                ..Default::default()
            },
            &mut lang,
        )
        .unwrap();

        // 3. Añadir alarma por desviación fija a una variable REAL nueva.
        db.add_variable("PresionReal", "REAL", &Settings { initial_value: Some("50.0".into()), ..Default::default() }).unwrap();
        db.set_numeric_alarm(
            "PresionReal",
            &NumericAlarmSettings {
                message: Some("Desviación presión".into()),
                alarm_type: Some("Deviation (Fixed)".into()),
                deadband: Some(0.5),
                target: Some(50.0),
                minor: Some(Some(5.0)),
                major: Some(Some(12.5)),
                severity: Some(3),
                group: Some("AlarmGroup1".into()),
                ..Default::default()
            },
            &mut lang,
        )
        .unwrap();

        // Validaciones: límites desordenados, fracción en INT, grupo inexistente, tipo BOOL rechazado.
        assert!(db.set_numeric_alarm("TempInt", &NumericAlarmSettings { lo: Some(Some(90.0)), ..Default::default() }, &mut lang).is_err());
        assert!(db.set_numeric_alarm("TempInt", &NumericAlarmSettings { deadband: Some(0.5), ..Default::default() }, &mut lang).is_err());
        assert!(db.set_numeric_alarm("TempInt", &NumericAlarmSettings { group: Some("NoExiste".into()), ..Default::default() }, &mut lang).is_err());
        db.add_variable("SoloBool", "BOOL", &Settings::default()).unwrap();
        assert!(db.set_numeric_alarm("SoloBool", &NumericAlarmSettings { enabled: Some(true), ..Default::default() }, &mut lang).is_err());

        // 4. Round-trip completo desde los streams binarios.
        let mut db = reread(db, &lang);
        let r = db.alarm_info_by_name("REAL01").unwrap();
        assert!(r.enabled);
        assert_eq!(r.message.as_deref(), Some("Temperatura fuera de rango"));
        assert_eq!(r.severity, 4);
        let rn = r.numeric.unwrap();
        assert_eq!((rn.deadband, rn.lolo, rn.lo, rn.hi, rn.hihi), (2.5, None, Some(10.5), Some(85.0), Some(100.0)));

        let ti = db.alarm_info_by_name("TempInt").unwrap();
        assert_eq!(ti.message.as_deref(), Some("Temp INT alerta"));
        assert_eq!((ti.severity, ti.group.as_str()), (2, "AlarmGroup1"));
        let tin = ti.numeric.unwrap();
        assert_eq!((tin.deadband, tin.lolo, tin.lo, tin.hi, tin.hihi), (1.0, Some(-20.0), Some(-5.0), Some(60.0), Some(80.0)));
        // Verificar codificación ty=3 en INT y ty=5 en REAL.
        let ti_var = db.find_var("TempInt").unwrap();
        assert_eq!(get(&ti_var.props, prop::ALARM_LOLO).unwrap().ty, 3);
        let r_var = db.find_var("REAL01").unwrap();
        assert_eq!(get(&r_var.props, prop::ALARM_LO).unwrap().ty, 5);

        let pr = db.alarm_info_by_name("PresionReal").unwrap();
        assert_eq!(pr.message.as_deref(), Some("Desviación presión"));
        let prn = pr.numeric.unwrap();
        assert_eq!(prn.alarm_type, NumericAlarmType::DeviationFixed);
        assert_eq!((prn.deadband, prn.target, prn.minor, prn.major), (0.5, Some(50.0), Some(5.0), Some(12.5)));
        let all = db.variables("Target1", false, false);
        let pr_desc = find(&all, "PresionReal");
        assert_eq!(pr_desc.extra.get("AlarmType").map(String::as_str), Some("Deviation (Fixed)"));
        assert_eq!(pr_desc.extra.get("AlarmTarget").map(String::as_str), Some("50"));
        assert_eq!(pr_desc.extra.get("AlarmMinor").map(String::as_str), Some("5"));
        assert_eq!(pr_desc.extra.get("AlarmMajor").map(String::as_str), Some("12.5"));

        // 5. Borrar alarmas numéricas (y limpiar mensajes en LangTable) + round-trip.
        let texts_before = lang.entries.len();
        db.delete_alarm("TempInt", &mut lang).unwrap();
        assert_eq!(lang.entries.len(), texts_before - 1);
        db.delete_alarm("DINT01", &mut lang).unwrap();
        assert!(db.delete_alarm("TempInt", &mut lang).is_err());

        let db = reread(db, &lang);
        assert!(db.alarm_info_by_name("TempInt").is_none());
        assert!(db.alarm_info_by_name("DINT01").is_none());
        let all = db.variables("Target1", false, false);
        assert!(!find(&all, "TempInt").extra.keys().any(|k| k.starts_with("Alarm")));
        assert!(!find(&all, "DINT01").extra.keys().any(|k| k.starts_with("Alarm")));
    }

    #[test]
    fn adds_scan_group_and_clones_variable() {
        let Some(mut db) = modbus() else { return };
        let sg_id = db.add_scan_group(9999, "PLC_EXTRA").unwrap();
        assert_eq!(db.groups["scan"].get(&sg_id).map(String::as_str), Some("PLC_EXTRA"));
        assert!(db.add_scan_group(9998, "PLC_EXTRA").is_err(), "duplicado debe fallar");

        // Clonar una variable externa existente al nuevo grupo de escaneo.
        let src_name = db
            .vars
            .iter()
            .find(|v| !v.system && get(&v.props, prop::SCAN_GROUP).is_some() && db.elements(v).is_empty() && get(&v.props, prop::INDIRECT).is_none())
            .unwrap()
            .name
            .clone();
        let new_id = db.clone_variable(&src_name, "ClonedVar1", Some("PLC_EXTRA"), None, None, None).unwrap();
        assert!(new_id > 0);
        let (b, ns) = db.into_streams();
        let again = TagDb::parse(b, ns).unwrap();
        assert_eq!(again.groups["scan"].get(&sg_id).map(String::as_str), Some("PLC_EXTRA"));
        let cloned = again.find_var("ClonedVar1").unwrap();
        assert_eq!(cloned.id, new_id);
        assert_eq!(get(&cloned.props, prop::SCAN_GROUP).and_then(Prop::int), Some(sg_id));
    }
}
