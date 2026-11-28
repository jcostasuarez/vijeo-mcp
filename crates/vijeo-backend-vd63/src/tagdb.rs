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

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use vijeo_core::{VariableInfo, VijeoError, VijeoResult};

const EF4: [u8; 4] = [0xEF; 4];
/// Fin de registro.
const MARK: [u8; 4] = [0xDA, 0x50, 0xED, 0x1C];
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

// ---------- propiedades ----------

/// Propiedad de una variable: id, tipo de valor y valor tal cual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub id: u32,
    pub ty: u32,
    pub raw: Vec<u8>,
}

const STR_TYPES: [u32; 2] = [4, 0x17];

impl Prop {
    pub fn text(&self) -> Option<String> {
        STR_TYPES.contains(&self.ty).then(|| utf16(self.raw.get(4..)?)).flatten()
    }

    /// Valor numérico (byte o u32); `None` en textos, doubles y otros.
    pub fn int(&self) -> Option<u32> {
        match self.raw.len() {
            1 => Some(self.raw[0] as u32),
            4 if !STR_TYPES.contains(&self.ty) => u32_at(&self.raw, 0),
            _ => None,
        }
    }

    pub fn double(&self) -> Option<f64> {
        (self.ty == 5).then(|| Some(f64::from_le_bytes(self.raw.as_slice().try_into().ok()?))).flatten()
    }

    /// Valor como texto para mostrar.
    pub fn display(&self) -> String {
        if let Some(t) = self.text() {
            t
        } else if let Some(d) = self.double() {
            d.to_string()
        } else if let Some(i) = self.int() {
            i.to_string()
        } else {
            self.raw.iter().map(|b| format!("{b:02x}")).collect()
        }
    }

    pub fn text_value(id: u32, s: &str) -> Self {
        let mut raw = (s.encode_utf16().count() as u32).to_le_bytes().to_vec();
        raw.extend(utf16_bytes(s));
        Prop { id, ty: 4, raw }
    }

    pub fn u32_value(id: u32, ty: u32, v: u32) -> Self {
        Prop { id, ty, raw: v.to_le_bytes().to_vec() }
    }

    pub fn byte_value(id: u32, v: u8) -> Self {
        Prop { id, ty: 2, raw: vec![v] }
    }

    pub fn double_value(id: u32, v: f64) -> Self {
        Prop { id, ty: 5, raw: v.to_le_bytes().to_vec() }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.id.to_le_bytes());
        out.extend(self.ty.to_le_bytes());
        out.extend(&self.raw);
    }
}

fn value_size(b: &[u8], ty: u32, at: usize) -> Option<usize> {
    Some(match ty {
        4 | 0x17 => 4 + 2 * u32_at(b, at)? as usize,
        0 => 0,
        2 => 1,
        5 => 8,
        0x13 => 12,
        _ => 4,
    })
}

/// `u32 n | n × (u32 id, u32 tipo, valor)` en `p`: (propiedades, fin).
fn parse_props(b: &[u8], mut p: usize) -> Option<(Vec<Prop>, usize)> {
    let n = u32_at(b, p)?;
    if n > 256 {
        return None;
    }
    p += 4;
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let (id, ty) = (u32_at(b, p)?, u32_at(b, p + 4)?);
        p += 8;
        let size = value_size(b, ty, p)?;
        out.push(Prop { id, ty, raw: b.get(p..p + size)?.to_vec() });
        p += size;
    }
    Some((out, p))
}

/// Propiedades ordenadas por id, como las guarda Vijeo.
fn encode_props(props: &[Prop]) -> Vec<u8> {
    let mut sorted: Vec<&Prop> = props.iter().collect();
    sorted.sort_by_key(|p| p.id);
    let mut out = (sorted.len() as u32).to_le_bytes().to_vec();
    for p in sorted {
        p.encode(&mut out);
    }
    out
}

fn get(props: &[Prop], id: u32) -> Option<&Prop> {
    props.iter().find(|p| p.id == id)
}

// ---------- NameServer ----------

/// Nodo de `NameServer`.
#[derive(Debug, Clone)]
pub struct NsNode {
    pub at: usize,
    pub group: u32,
    pub kind: u16,
    /// (id, nombre, posición de la entrada, bytes de la entrada).
    pub entries: Vec<(u32, String, usize, usize)>,
    /// Posición del `u16` con el número de hijos.
    pub kids_at: usize,
    /// Fin del nodo con todos sus hijos.
    pub end: usize,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct NameServer {
    pub nodes: Vec<NsNode>,
    pub counter_at: usize,
    /// Índice O(1): `entry_id → (índice en nodes, índice en entries)`.
    id_to_node: HashMap<u32, (usize, usize)>,
    /// Índice O(1): `group → índice en nodes`.
    group_to_node: HashMap<u32, usize>,
}

fn shift_off(off: usize, delta: isize) -> usize {
    (off as isize + delta) as usize
}

impl NameServer {
    pub fn parse(b: &[u8]) -> Option<Self> {
        fn node(b: &[u8], at: usize, parent: Option<usize>, depth: usize, out: &mut Vec<NsNode>) -> Option<usize> {
            if depth > 64 || u16_at(b, at)? != 1 {
                return None;
            }
            let (group, kind, n) = (u32_at(b, at + 2)?, u16_at(b, at + 6)?, u16_at(b, at + 8)?);
            let mut i = at + 10;
            let mut entries = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let id = u32_at(b, i)?;
                let len = u32_at(b, i + 4)? as usize;
                let body = b.get(i + 8..i + 8 + len)?;
                if len < 2 || !len.is_multiple_of(2) || body[len - 2..] != [0, 0] {
                    return None;
                }
                entries.push((id, utf16(&body[..len - 2])?, i, 8 + len));
                i += 8 + len;
            }
            let kids = u16_at(b, i)?;
            let me = out.len();
            out.push(NsNode { at, group, kind, entries, kids_at: i, end: 0, parent });
            let mut end = i + 2;
            for _ in 0..kids {
                end = node(b, end, Some(me), depth + 1, out)?;
            }
            out[me].end = end;
            Some(end)
        }
        if u16_at(b, 0)? != 1 {
            return None;
        }
        let mut nodes = Vec::new();
        let mut end = 4;
        for _ in 0..u16_at(b, 2)? {
            end = node(b, end, None, 0, &mut nodes)?;
        }
        u32_at(b, end)?;
        let mut ns = NameServer { nodes, counter_at: end, id_to_node: HashMap::new(), group_to_node: HashMap::new() };
        ns.rebuild_maps();
        Some(ns)
    }

    fn rebuild_maps(&mut self) {
        self.id_to_node.clear();
        self.group_to_node.clear();
        for (ni, n) in self.nodes.iter().enumerate() {
            self.group_to_node.entry(n.group).or_insert(ni);
            for (ei, e) in n.entries.iter().enumerate() {
                self.id_to_node.entry(e.0).or_insert((ni, ei));
            }
        }
    }

    /// Desplaza los offsets en `NameServer` tras un splice en `pos` con cambio de longitud `delta`,
    /// actualizando ancestros de `owner_node` y todos los nodos posteriores a `pos`.
    fn shift_after(&mut self, owner_node: usize, pos: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        let mut anc = self.nodes[owner_node].parent;
        while let Some(p) = anc {
            self.nodes[p].end = shift_off(self.nodes[p].end, delta);
            anc = self.nodes[p].parent;
        }
        for (ni, n) in self.nodes.iter_mut().enumerate() {
            if ni == owner_node {
                continue;
            }
            if n.at >= pos {
                n.at = shift_off(n.at, delta);
                n.kids_at = shift_off(n.kids_at, delta);
                n.end = shift_off(n.end, delta);
                for e in &mut n.entries {
                    e.2 = shift_off(e.2, delta);
                }
            }
        }
        self.counter_at = shift_off(self.counter_at, delta);
    }

    pub fn name(&self, id: u32) -> Option<&str> {
        let &(ni, ei) = self.id_to_node.get(&id)?;
        self.nodes.get(ni)?.entries.get(ei).map(|e| e.1.as_str())
    }

    /// Nodo cuyo grupo es `group` (los contenedores de las carpetas).
    pub fn node_of_group(&self, group: u32) -> Option<usize> {
        self.group_to_node.get(&group).copied()
    }

    /// Nodo que tiene la entrada `id`.
    pub fn node_with_entry(&self, id: u32) -> Option<usize> {
        self.id_to_node.get(&id).map(|&(ni, _)| ni)
    }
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
            let signed = matches!(data_type.as_str(), "INT" | "DINT" | "Integer");
            let initial = get(props, prop::INITIAL).map(|p| match (signed, p.int(), p.raw.len()) {
                (true, Some(n), 4) => (n as i32).to_string(),
                _ => p.display(),
            });
            put("InitialValue", if data_type == "BOOL" { Some(if initial.as_deref().is_some_and(|v| v != "0") { "Enabled".into() } else { "Disabled".into() }) } else { initial });
        }
        put("ScanGroup", self.group("scan", int(prop::SCAN_GROUP)));
        // Como en el XML: alarmas definidas (con su mensaje), también las deshabilitadas (sin 0x0A). Verificado con BOOL.
        let alarms = props.iter().filter(|p| p.id == prop::ALARM_MESSAGE).count();
        put("Alarms", (alarms > 0).then(|| alarms.to_string()));
        if alarms > 0 {
            let enabled = int(prop::ALARM).is_some_and(|a| a != 0);
            put("Alarm", Some(if enabled { "Enabled" } else { "Disabled" }.into()));
            put("AlarmMessage", int(prop::ALARM_MESSAGE).and_then(|id| self.messages.get(&id).cloned()));
            // El XML sólo da condición, grupo y severidad de las alarmas activas.
            if enabled {
                put("AlarmGroup", Some(self.group("alarm", int(prop::ALARM_GROUP)).unwrap_or_else(|| "None".into())));
                put("AlarmSeverity", Some(int(prop::ALARM_SEVERITY).unwrap_or(1).to_string()));
                if data_type == "BOOL" {
                    put("AlarmTriggerCondition", Some(if int(prop::ALARM_TRIGGER) == Some(2) { "When Low" } else { "When High" }.into()));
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

const CLS_TYPE_TABLE: u32 = 4002;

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

// ---------- escritura ----------

/// Ajustes de una variable al crearla o cambiarla. `None` = no se toca; texto vacío = se quita.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `Internal` / `External`.
    pub source: Option<String>,
    pub scan_group: Option<String>,
    pub address: Option<String>,
    pub description: Option<String>,
    pub initial_value: Option<String>,
    pub logging_group: Option<String>,
    pub string_bytes: Option<u32>,
}

/// Alarma de una variable BOOL al crearla o cambiarla. `None` = no se toca (al crearla: activa, When High, severidad 1,
/// sin grupo).
#[derive(Debug, Clone, Default)]
pub struct AlarmSettings {
    pub enabled: Option<bool>,
    pub message: Option<String>,
    /// `when high` / `when low`.
    pub trigger: Option<String>,
    pub severity: Option<u32>,
    /// Grupo de alarmas; vacío o `None` = sin grupo.
    pub group: Option<String>,
}

/// Propiedades de la alarma de una variable.
const ALARM_PROPS: [u32; 6] = [prop::ALARM, prop::ALARM_MESSAGE, prop::ALARM_TRIGGER, prop::ALARM_SEVERITY, prop::ALARM_FLAG, prop::ALARM_GROUP];

/// Tipos que se pueden crear y su código.
pub const CREATABLE_TYPES: [(&str, u32); 8] = [("BOOL", 0), ("INT", 8), ("UINT", 9), ("DINT", 10), ("UDINT", 11), ("Integer", 7), ("REAL", 2), ("STRING", 3)];

/// Rango de entrada (`0x14` activo, `0x15` min f64, `0x16` max f64) de una variable numérica.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputRangeSpec {
    pub enabled: bool,
    pub min: f64,
    pub max: f64,
}

/// Escalado de datos (`0x36` activo, `0x37`..`0x3A` f64) de una variable numérica externa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataScalingSpec {
    pub enabled: bool,
    pub raw_min: f64,
    pub raw_max: f64,
    pub scaled_min: f64,
    pub scaled_max: f64,
}

/// Ajustes escalares adicionales verificados en 6.3 (`Sharing`, `Retentive`, `InputRange`, `DataScaling`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtraSettings {
    /// `"None"` o `"Read Only"` (`prop::SHARING` 0x06, tipo 8 = 2; `"Read Write"` no verificado en corpus).
    #[serde(default)]
    pub sharing: Option<String>,
    /// Retentiva (`prop::RETENTIVE` 0x09, tipo 2 = 1; sólo variables Internal).
    #[serde(default)]
    pub retentive: Option<bool>,
    /// Rango de entrada (sólo variables numéricas).
    #[serde(default)]
    pub input_range: Option<InputRangeSpec>,
    /// Escalado de datos (sólo variables numéricas External).
    #[serde(default)]
    pub data_scaling: Option<DataScalingSpec>,
}

/// Especificación de un miembro al crear un tipo de datos estructurado (`4003`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberSpec {
    pub name: String,
    pub data_type: String,
    /// Bytes de un miembro `STRING` (por defecto 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Opciones de importación masiva desde CSV de Vijeo (`import_csv` / `import_csv_bytes`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportOptions {
    #[serde(default)]
    pub replace_existing: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// Resumen de importación CSV offline sobre `TagDb`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvImportReport {
    pub added: usize,
    pub updated: usize,
    pub skipped: Vec<String>,
    pub folders_created: usize,
    pub warnings: Vec<String>,
}

/// Propiedades que dicen qué es la variable o cómo se configura: al tomar otra variable del mismo tipo como plantilla,
/// sólo se copian las demás (formato, límites por defecto…).
const SETTING_PROPS: [u32; 26] = [
    prop::TYPE,
    prop::NAME,
    prop::DESCRIPTION,
    prop::SHARING,
    prop::INITIAL,
    prop::RETENTIVE,
    prop::ALARM,
    prop::ALARM_MESSAGE,
    prop::INPUT_RANGE,
    prop::MIN,
    prop::MAX,
    prop::ALARM_FLAG,
    prop::ALARM_TRIGGER,
    prop::ALARM_SEVERITY,
    prop::BYTES,
    prop::ADDRESS,
    prop::DATA_SCALING,
    prop::RAW_MIN,
    prop::RAW_MAX,
    prop::SCALED_MIN,
    prop::SCALED_MAX,
    prop::ALARM_GROUP,
    prop::LOGGING_GROUP,
    prop::SCAN_GROUP,
    prop::PARENT,
    prop::EXTERNAL,
];

impl TagDb {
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

    /// Reemplaza las propiedades de una variable de primer nivel y actualiza sus offsets en memoria.
    fn replace_var_props(&mut self, var_id: u32, props: Vec<Prop>) -> Result<(), String> {
        let idx = self.vars.iter().position(|v| v.id == var_id).ok_or("variable no encontrada")?;
        let (at, props_end) = (self.vars[idx].at, self.vars[idx].props_end);
        let enc = encode_props(&props);
        let old_len = props_end - (at + 12);
        let delta = enc.len() as isize - old_len as isize;
        splice(&mut self.b, at + 12, props_end, &enc);
        self.shift_b(props_end, delta);
        self.vars[idx].props = props;
        Ok(())
    }

    /// Recalcula las rutas de carpetas y nombres completos de variables tras renombrar/mover una carpeta.
    fn refresh_paths(&mut self) {
        let paths: Vec<String> = self.folders.iter().map(|f| folder_path(&self.folders, f.id)).collect();
        for (f, p) in self.folders.iter_mut().zip(paths) {
            f.path = p;
        }
        for v in &mut self.vars {
            let short = get(&v.props, prop::NAME)
                .and_then(Prop::int)
                .and_then(|id| self.names.name(id))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("#{}", v.id));
            let parent = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
            v.name = match self.folders.iter().find(|f| f.id == parent) {
                Some(f) => format!("{}.{short}", f.path),
                None => short,
            };
        }
        self.rebuild_lookup_maps();
    }

    fn group_id(&self, kind: &str, name: &str) -> Result<u32, String> {
        let all = self.groups.get(kind).cloned().unwrap_or_default();
        all.iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(id, _)| *id)
            .ok_or_else(|| format!("no hay grupo de {} «{name}» (hay: {})", group_label(kind), all.values().cloned().collect::<Vec<_>>().join(", ")))
    }

    /// Nodo de NameServer con los nombres de primer nivel (variables y carpetas de la raíz, también las del sistema).
    fn root_container(&self) -> Result<usize, String> {
        self.vars
            .iter()
            .filter(|v| get(&v.props, prop::PARENT).is_none())
            .filter_map(|v| get(&v.props, prop::NAME).and_then(Prop::int))
            .chain(self.folders.iter().filter(|f| f.parent == 0).map(|f| f.name_id))
            .find_map(|id| self.names.node_with_entry(id))
            .ok_or_else(|| "no se encontró el nodo de nombres de la raíz en NameServer".into())
    }

    /// Nodo de NameServer donde van los nombres de lo que contiene la carpeta (`0` = raíz).
    fn container_of(&self, folder: u32) -> Result<usize, String> {
        if folder == 0 {
            return self.root_container();
        }
        let f = self.folders.iter().find(|f| f.id == folder).ok_or("carpeta inexistente")?;
        self.names.node_of_group(f.container).ok_or_else(|| format!("no está el nodo {} de la carpeta «{}» en NameServer", f.container, f.path))
    }

    /// ¿Hay ya algo llamado `short` (variable o carpeta) en la carpeta?
    fn taken(&self, node: usize, short: &str) -> bool {
        self.names.nodes[node].entries.iter().any(|e| e.1.eq_ignore_ascii_case(short))
    }

    fn new_name_id(&mut self) -> u32 {
        let at = self.names.counter_at;
        let id = u32_at(&self.ns, at).unwrap_or_default() + 1;
        put_u32(&mut self.ns, at, id);
        id
    }

    fn ns_add_entry(&mut self, node: usize, id: u32, name: &str) -> Result<(), String> {
        let (at, kids_at) = (self.names.nodes[node].at, self.names.nodes[node].kids_at);
        let mut text = utf16_bytes(name);
        text.extend([0, 0]);
        let mut entry = id.to_le_bytes().to_vec();
        entry.extend((text.len() as u32).to_le_bytes());
        entry.extend(text);
        let delta = entry.len() as isize;
        let entry_len = entry.len();
        self.ns.splice(kids_at..kids_at, entry);
        let n = u16_at(&self.ns, at + 8).unwrap_or_default() + 1;
        put_u16(&mut self.ns, at + 8, n);
        let ei = self.names.nodes[node].entries.len();
        self.names.nodes[node].entries.push((id, name.to_owned(), kids_at, entry_len));
        self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
        self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
        self.names.id_to_node.insert(id, (node, ei));
        self.names.shift_after(node, kids_at, delta);
        Ok(())
    }

    fn ns_remove_entry(&mut self, id: u32) -> Result<(), String> {
        let (node, ei) = self.names.id_to_node.remove(&id).ok_or_else(|| format!("el nombre {id} no está en NameServer"))?;
        let at = self.names.nodes[node].at;
        let (_, _, pos, size) = self.names.nodes[node].entries.remove(ei);
        let delta = -(size as isize);
        self.ns.drain(pos..pos + size);
        let n = u16_at(&self.ns, at + 8).unwrap_or_default() - 1;
        put_u16(&mut self.ns, at + 8, n);
        for (i, e) in self.names.nodes[node].entries.iter_mut().enumerate().skip(ei) {
            e.2 = shift_off(e.2, delta);
            self.names.id_to_node.insert(e.0, (node, i));
        }
        self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
        self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
        self.names.shift_after(node, pos, delta);
        Ok(())
    }

    /// Nodo contenedor nuevo y vacío para una carpeta: hijo del mismo nodo que los de las demás carpetas (el del target),
    /// al final.
    fn ns_add_container(&mut self, group: u32) -> Result<(), String> {
        let parent = self
            .folders
            .iter()
            .find_map(|f| self.names.node_of_group(f.container))
            .and_then(|i| self.names.nodes[i].parent)
            .unwrap_or(0);
        let (end, kids_at) = (self.names.nodes[parent].end, self.names.nodes[parent].kids_at);
        let mut node = 1u16.to_le_bytes().to_vec();
        node.extend(group.to_le_bytes());
        node.extend([0u8; 6]); // tipo 0, 0 nombres, 0 hijos
        let delta = node.len() as isize;
        self.ns.splice(end..end, node);
        let kids = u16_at(&self.ns, kids_at).unwrap_or_default() + 1;
        put_u16(&mut self.ns, kids_at, kids);
        self.names.nodes[parent].end = shift_off(self.names.nodes[parent].end, delta);
        self.names.shift_after(parent, end, delta);
        let new_idx = self.names.nodes.len();
        self.names.nodes.push(NsNode {
            at: end,
            group,
            kind: 0,
            entries: Vec::new(),
            kids_at: end + 10,
            end: end + 12,
            parent: Some(parent),
        });
        self.names.group_to_node.insert(group, new_idx);
        Ok(())
    }

    fn ns_remove_container(&mut self, group: u32) -> Result<(), String> {
        let i = self.names.node_of_group(group).ok_or_else(|| format!("no está el nodo {group} en NameServer"))?;
        let n = &self.names.nodes[i];
        if !n.entries.is_empty() || n.end != n.kids_at + 2 {
            return Err(format!("el nodo {group} de NameServer no está vacío"));
        }
        let (at, end, parent) = (n.at, n.end, n.parent);
        self.ns.drain(at..end);
        if let Some(p) = parent {
            let kids_at = self.names.nodes[p].kids_at;
            let kids = u16_at(&self.ns, kids_at).unwrap_or_default() - 1;
            put_u16(&mut self.ns, kids_at, kids);
        }
        self.names = NameServer::parse(&self.ns).ok_or("NameServer quedó ilegible")?;
        Ok(())
    }

    /// Crea la carpeta `path` (`A.B`) y las que falten por encima. `false` si ya existía.
    pub fn add_folder(&mut self, path: &str) -> Result<bool, String> {
        let path = path.trim();
        if self.find_folder(path).is_some() {
            return Ok(false);
        }
        let (parent_path, short) = match path.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, path),
        };
        let parent = match parent_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(parent)?;
        if self.taken(node, short) {
            return Err(format!("ya hay una variable «{path}»"));
        }
        let last = u32_at(&self.b, self.folder_header).unwrap_or_default();
        let id = self.folders.iter().map(|f| f.id).max().unwrap_or(0).max(last) + 1;
        let container = self.new_name_id();
        let name_id = self.new_name_id();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_FOLDER));
        for v in [id, parent, container, name_id, 0, 1] {
            rec.extend(v.to_le_bytes());
        }
        rec.extend(MARK);
        let (at, header) = (self.folders_end, self.folder_header);
        splice(&mut self.b, at, at, &rec);
        put_u32(&mut self.b, header, id);
        let n = u32_at(&self.b, header + 4).unwrap_or_default() + 1;
        put_u32(&mut self.b, header + 4, n);
        self.shift_b(at, rec.len() as isize);
        let f_idx = self.folders.len();
        let full_path = match parent_path {
            Some(p) => format!("{p}.{short}"),
            None => short.to_owned(),
        };
        self.folder_by_path.insert(full_path.to_ascii_lowercase(), f_idx);
        self.folders.push(Folder { id, at, parent, container, name_id, name: short.to_owned(), path: full_path });
        self.ns_add_entry(node, name_id, short)?;
        self.ns_add_container(container)?;
        self.reindex()?;
        Ok(true)
    }

    /// Borra una carpeta vacía.
    pub fn delete_folder(&mut self, path: &str) -> Result<(), String> {
        let f = self.find_folder(path.trim()).cloned().ok_or_else(|| format!("no hay carpeta «{path}»"))?;
        let inside: Vec<String> = self
            .vars
            .iter()
            .filter(|v| get(&v.props, prop::PARENT).and_then(Prop::int) == Some(f.id))
            .map(|v| v.name.clone())
            .chain(self.folders.iter().filter(|s| s.parent == f.id).map(|s| s.path.clone()))
            .collect();
        if !inside.is_empty() {
            return Err(format!("la carpeta «{}» no está vacía: {}", f.path, inside.join(", ")));
        }
        splice(&mut self.b, f.at, f.at + 40, &[]);
        let header = self.folder_header;
        let n = u32_at(&self.b, header + 4).unwrap_or_default() - 1;
        put_u32(&mut self.b, header + 4, n);
        self.folders.retain(|x| x.id != f.id);
        self.shift_b(f.at + 1, -40);
        self.rebuild_lookup_maps();
        self.ns_remove_entry(f.name_id)?;
        self.ns_remove_container(f.container)?;
        self.reindex()
    }

    /// Propiedades base de una variable nueva: las no configurables (formato, límites por defecto…) de otra del mismo tipo,
    /// mejor de la misma fuente; si el proyecto no tiene ninguna de ese tipo, las que llevan siempre las de Vijeo.
    fn template(&self, code: u32, external: bool) -> Vec<Prop> {
        let ty = |v: &Var| get(&v.props, prop::TYPE).and_then(Prop::int).unwrap_or(0);
        let same: Vec<&Var> = self.vars.iter().filter(|v| !v.system && ty(v) == code && get(&v.props, prop::INDIRECT).is_none()).collect();
        let pick = same.iter().find(|v| get(&v.props, prop::SCAN_GROUP).is_some() == external).or(same.first());
        match pick {
            Some(v) => v.props.iter().filter(|p| !SETTING_PROPS.contains(&p.id) && p.id != prop::INDIRECT && p.id != prop::INDIRECT_ADDRESS).cloned().collect(),
            // UDINT e Integer llevan `0x30 = 1` (sin ella un UDINT da «[Variable] [X] [ScanGroup] invalid selection»).
            None if matches!(code, 7 | 11) => vec![Prop::u32_value(0x30, 0xf, 1)],
            None => Vec::new(),
        }
    }

    /// Crea una variable simple (`Carpeta.Nombre`; las carpetas que falten se crean).
    pub fn add_variable(&mut self, name: &str, data_type: &str, s: &Settings) -> Result<(), String> {
        let name = name.trim();
        let (ty_name, code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(data_type.trim()))
            .copied()
            .ok_or_else(|| format!("tipo «{data_type}» no admitido (hay: {})", CREATABLE_TYPES.map(|t| t.0).join(", ")))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("ya existe «{name}»"));
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("ya existe «{name}»"));
        }
        let external = s.source.as_deref().is_some_and(|x| x.eq_ignore_ascii_case("External"));
        let mut props = self.template(code, external);
        let name_id = self.new_name_id();
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if code != 0 {
            props.push(Prop::u32_value(prop::TYPE, 1, code));
        }
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        let mut s = s.clone();
        s.source.get_or_insert_with(|| "Internal".into());
        if ty_name == "STRING" && s.string_bytes.is_none() {
            s.string_bytes = Some(20);
        }
        self.apply(&mut props, ty_name, &s)?;
        // Una numérica interna sin valor inicial no compila (Vijeo: «[Variable] [X] [ScanGroup] invalid selection», verificado
        // con un UDINT): las de Vijeo lo llevan siempre, aunque sea 0.
        let internal = get(&props, prop::SCAN_GROUP).is_none();
        if internal && !matches!(ty_name, "BOOL" | "STRING") && get(&props, prop::INITIAL).is_none() {
            props.push(initial(ty_name, "0")?);
        }
        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        let props_len = enc_props.len();
        rec.extend(enc_props);
        rec.extend([0u8; 8]); // sin dinámicas, sin hijos
        rec.extend(MARK);
        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    /// Cambia los ajustes de una variable o de un elemento de estructura (`Instancia.Miembro`: dirección, descripción,
    /// valor inicial).
    pub fn set_variable(&mut self, name: &str, s: &Settings) -> Result<(), String> {
        let name = name.trim();
        if let Some(v) = self.find_var(name).cloned() {
            if get(&v.props, prop::INDIRECT).is_some() {
                return Err(format!("«{}» es una referencia indirecta: no se edita sin Vijeo", v.name));
            }
            let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
            let mut props = v.props.clone();
            self.apply(&mut props, &ty, s)?;
            self.replace_var_props(v.id, props)?;
            return self.reindex();
        }
        let (inst, member) = name.rsplit_once('.').ok_or_else(|| format!("no hay ninguna variable «{name}»"))?;
        let v = self.find_var(inst).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}»"))?;
        let ty = get(&v.props, prop::TYPE).and_then(Prop::int).and_then(|c| self.data_type(c)).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}»"))?;
        let m = ty.members.iter().find(|m| m.1.eq_ignore_ascii_case(member)).cloned().ok_or_else(|| format!("«{inst}» ({}) no tiene el miembro «{member}»", ty.name))?;
        if s.source.is_some() || s.scan_group.is_some() || s.logging_group.is_some() || s.string_bytes.is_some() {
            return Err("en un elemento de estructura sólo se cambian address, description e initial_value (la fuente y el grupo de escaneo son de la instancia)".into());
        }
        let e = self.elements(&v).into_iter().find(|e| e.index == m.0).ok_or_else(|| format!("«{name}» no está en la instancia"))?;
        let mut props = e.props.clone();
        let ety = self.data_type_name(Some(m.2));
        if let Some(a) = &s.address {
            set_text(&mut props, prop::ADDRESS, a);
        }
        let only = Settings { description: s.description.clone(), initial_value: s.initial_value.clone(), ..Default::default() };
        self.apply(&mut props, &ety, &only)?;
        let enc = encode_props(&props);
        let delta = enc.len() as isize - (e.props_end - (e.at + 12)) as isize;
        splice(&mut self.b, e.at + 12, e.props_end, &enc);
        self.shift_b(e.props_end, delta);
        self.reindex()
    }

    /// Cambia el nombre de una variable de primer nivel dentro de su carpeta (`Carpeta.Viejo` → `Carpeta.<new_leaf>`): sólo
    /// su entrada de `NameServer`; el id no cambia. Devuelve el nombre completo nuevo.
    pub fn rename_variable(&mut self, name: &str, new_leaf: &str) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}» (los elementos de una estructura no se renombran)"))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name es sólo el nombre, sin carpetas: la variable se queda en su carpeta".into());
        }
        let prefix = v.name.rsplit_once('.').map(|(p, _)| format!("{p}.")).unwrap_or_default();
        let full = format!("{prefix}{new_leaf}");
        if full == v.name {
            return Err(format!("«{}» ya se llama así", v.name));
        }
        let taken = self.vars.iter().any(|o| o.id != v.id && o.name.eq_ignore_ascii_case(&full)) || self.find_folder(&full).is_some();
        if taken {
            return Err(format!("ya hay una variable o carpeta «{full}»"));
        }
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable sin nombre")?;
        self.ns_set_entry(name_id, new_leaf)?;
        if let Some(idx) = self.vars.iter().position(|x| x.id == v.id) {
            self.var_by_name.remove(&self.vars[idx].name.to_ascii_lowercase());
            self.vars[idx].name = full.clone();
            self.var_by_name.insert(full.to_ascii_lowercase(), idx);
        }
        self.reindex()?;
        Ok(full)
    }

    /// Cambia el nombre de una carpeta dentro de su carpeta padre (`A.Vieja` → `A.<new_leaf>`): sólo su entrada de
    /// `NameServer`; el id no cambia y lo que contiene pasa a llamarse `A.<new_leaf>.…`. Devuelve la ruta nueva.
    pub fn rename_folder(&mut self, path: &str, new_leaf: &str) -> Result<String, String> {
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no hay ninguna carpeta «{}»", path.trim()))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name es sólo el nombre, sin carpetas: la carpeta se queda donde está".into());
        }
        let prefix = f.path.rsplit_once('.').map(|(p, _)| format!("{p}.")).unwrap_or_default();
        let full = format!("{prefix}{new_leaf}");
        if full == f.path {
            return Err(format!("«{}» ya se llama así", f.path));
        }
        let taken = self.folders.iter().any(|o| o.id != f.id && o.path.eq_ignore_ascii_case(&full)) || self.vars.iter().any(|v| v.name.eq_ignore_ascii_case(&full));
        if taken {
            return Err(format!("ya hay una variable o carpeta «{full}»"));
        }
        self.ns_set_entry(f.name_id, new_leaf)?;
        if let Some(fo) = self.folders.iter_mut().find(|x| x.id == f.id) {
            fo.name = new_leaf.to_owned();
        }
        self.refresh_paths();
        self.reindex()?;
        Ok(full)
    }

    /// Referencia indirecta (`Carpeta.%s.Var`) de otra variable a la que puede apuntar `name` (una variable o, con
    /// `folder`, cualquier cosa dentro de esa carpeta): (variable que la tiene, plantilla). Al renombrar, la plantilla,
    /// que es texto y no un enlace, dejaría de llevar a ella.
    pub fn indirect_hit(&self, name: &str, folder: bool) -> Option<(String, String)> {
        let lower = name.to_lowercase();
        let fits = |n: &str, parts: &[String]| match parts {
            [one] => n == one,
            [first, .., last] => n.starts_with(first.as_str()) && n.ends_with(last.as_str()) && n.len() >= first.len() + last.len(),
            [] => false,
        };
        let inside: Vec<String> = if folder {
            let pre = format!("{lower}.");
            self.vars.iter().map(|v| v.name.to_lowercase()).filter(|n| n.starts_with(&pre)).collect()
        } else {
            vec![lower.clone()]
        };
        self.vars.iter().find_map(|v| {
            let t = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text)?;
            let parts: Vec<String> = t.to_lowercase().split("%s").map(str::to_owned).collect();
            // La parte fija del principio nombra la carpeta, o alguna variable de dentro (o la propia) encaja.
            let hit = (folder && parts[0].starts_with(&format!("{lower}."))) || inside.iter().any(|n| fits(n, &parts));
            hit.then(|| (v.name.clone(), t))
        })
    }

    /// Mueve una variable de primer nivel a la carpeta `to` (`""` = la raíz; las carpetas que falten se crean), con el
    /// mismo nombre y el mismo id: su carpeta padre (prop `0x51`) y su entrada de `NameServer`, que pasa al nodo de la
    /// carpeta nueva. Devuelve el nombre completo nuevo.
    pub fn move_variable(&mut self, name: &str, to: &str) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}» (los elementos de una estructura no se mueven)", name.trim()))?;
        let to = to.trim().trim_matches('.');
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name).to_owned();
        let full = if to.is_empty() { leaf.clone() } else { format!("{to}.{leaf}") };
        let from = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
        if !to.is_empty() && self.find_var(to).is_some() {
            return Err(format!("«{to}» es una variable, no una carpeta"));
        }
        if !to.is_empty() {
            self.add_folder(to)?;
        }
        let dest = if to.is_empty() { 0 } else { self.find_folder(to).map(|f| f.id).ok_or_else(|| format!("no se pudo crear la carpeta «{to}»"))? };
        if dest == from {
            return Err(format!("«{}» ya está en esa carpeta", v.name));
        }
        if self.taken(self.container_of(dest)?, &leaf) {
            return Err(format!("ya hay una variable o carpeta «{full}»"));
        }
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable sin nombre")?;
        // Con la carpeta nueva creada, la variable puede haber cambiado de sitio en la base.
        let v = self.vars.iter().find(|x| x.id == v.id).cloned().ok_or("la variable desapareció al crear la carpeta")?;
        let mut props: Vec<Prop> = v.props.iter().filter(|p| p.id != prop::PARENT).cloned().collect();
        if dest != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, dest));
        }
        self.replace_var_props(v.id, props)?;
        self.ns_remove_entry(name_id)?;
        let node = self.container_of(dest)?;
        self.ns_add_entry(node, name_id, &leaf)?;
        if let Some(idx) = self.vars.iter().position(|x| x.id == v.id) {
            self.var_by_name.remove(&self.vars[idx].name.to_ascii_lowercase());
            self.vars[idx].name = full.clone();
            self.var_by_name.insert(full.to_ascii_lowercase(), idx);
        }
        self.reindex()?;
        Ok(full)
    }

    /// Mueve una carpeta, con todo lo que contiene, dentro de la carpeta `to` (`""` = la raíz; las que falten se crean),
    /// con el mismo nombre y el mismo id: su padre (en su registro, +16) y su entrada de `NameServer`, que pasa al nodo de
    /// la carpeta nueva (el nodo con lo que contiene no cambia). Devuelve la ruta nueva.
    pub fn move_folder(&mut self, path: &str, to: &str) -> Result<String, String> {
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no hay ninguna carpeta «{}»", path.trim()))?;
        let to = to.trim().trim_matches('.');
        if to.eq_ignore_ascii_case(&f.path) || to.to_lowercase().starts_with(&format!("{}.", f.path.to_lowercase())) {
            return Err(format!("no se puede mover «{}» dentro de sí misma", f.path));
        }
        if !to.is_empty() && self.find_var(to).is_some() {
            return Err(format!("«{to}» es una variable, no una carpeta"));
        }
        if !to.is_empty() {
            self.add_folder(to)?;
        }
        let dest = if to.is_empty() { 0 } else { self.find_folder(to).map(|d| d.id).ok_or_else(|| format!("no se pudo crear la carpeta «{to}»"))? };
        if dest == f.parent {
            return Err(format!("«{}» ya está en esa carpeta", f.path));
        }
        let full = if to.is_empty() { f.name.clone() } else { format!("{to}.{}", f.name) };
        if self.taken(self.container_of(dest)?, &f.name) {
            return Err(format!("ya hay una variable o carpeta «{full}»"));
        }
        // Con la carpeta nueva creada, el registro puede haber cambiado de sitio.
        let at = self.folders.iter().find(|x| x.id == f.id).map(|x| x.at).ok_or("la carpeta desapareció al crear la otra")?;
        put_u32(&mut self.b, at + 16, dest);
        self.ns_remove_entry(f.name_id)?;
        let node = self.container_of(dest)?;
        self.ns_add_entry(node, f.name_id, &f.name)?;
        if let Some(fo) = self.folders.iter_mut().find(|x| x.id == f.id) {
            fo.parent = dest;
        }
        self.refresh_paths();
        self.reindex()?;
        Ok(full)
    }

    /// La carpeta `folder` (`0` = raíz, ninguna) y las que la contienen, de la raíz hacia abajo, como (id, nombre): las de los
    /// enlaces que van delante del de algo que está en ella (`{F,2:1.1,MyController}.{F,2:1.4,System}.`).
    pub fn ancestors(&self, folder: u32) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut at = folder;
        while let Some(f) = self.folders.iter().find(|f| f.id == at) {
            out.push((f.id, f.name.clone()));
            at = f.parent;
            if out.len() > 64 {
                break;
            }
        }
        out.reverse();
        out
    }

    /// Cambia el texto de la entrada `id` de `NameServer` (en su sitio, con el mismo id), actualizando offsets en memoria.
    fn ns_set_entry(&mut self, id: u32, name: &str) -> Result<(), String> {
        let &(node, ei) = self.names.id_to_node.get(&id).ok_or_else(|| format!("el nombre {id} no está en NameServer"))?;
        let (_, _, pos, size) = self.names.nodes[node].entries[ei];
        let mut text = utf16_bytes(name);
        text.extend([0, 0]);
        let mut entry = id.to_le_bytes().to_vec();
        entry.extend((text.len() as u32).to_le_bytes());
        entry.extend(text);
        let new_size = entry.len();
        let delta = new_size as isize - size as isize;
        self.ns.splice(pos..pos + size, entry);
        let e = &mut self.names.nodes[node].entries[ei];
        e.1 = name.to_owned();
        e.3 = new_size;
        if delta != 0 {
            for e in self.names.nodes[node].entries.iter_mut().skip(ei + 1) {
                e.2 = shift_off(e.2, delta);
            }
            self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
            self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
            self.names.shift_after(node, pos, delta);
        }
        Ok(())
    }

    /// Borra una variable de primer nivel (con sus elementos, si es una instancia de estructura).
    /// Ids de los mensajes de alarma de una variable y de sus elementos (los textos que hay que quitar al borrarla).
    pub fn alarm_text_ids(&self, v: &Var) -> Vec<u32> {
        let ids = |props: &[Prop]| props.iter().filter(|p| p.id == prop::ALARM_MESSAGE).filter_map(Prop::int).collect::<Vec<_>>();
        let mut out = ids(&v.props);
        for e in self.elements(v) {
            out.extend(ids(&e.props));
        }
        out.retain(|&id| id != u32::MAX);
        out
    }

    /// ¿Hay otra variable (u otro elemento) del target, aparte de `except`, cuyo mensaje de alarma es el texto `id`?
    pub fn text_shared(&self, id: u32, except: u32) -> bool {
        self.vars.iter().filter(|v| v.id != except).any(|v| self.alarm_text_ids(v).contains(&id))
    }

    /// Crea o cambia la alarma de una variable BOOL (las de límites de los numéricos todavía no). El mensaje va a la tabla
    /// de textos del target (`lang`). Como Import Variables de Vijeo 6.3: 0x0A activa, 0x0B id del mensaje, 0x0C = 2
    /// When Low, 0x10 severidad (sin ella, 1), 0x26 = 1, 0x4D grupo (sin él, None). Devuelve qué se hizo.
    pub fn set_alarm(&mut self, name: &str, a: &AlarmSettings, lang: &mut crate::langdb::LangTable) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}» (las alarmas de elementos de estructura no se cambian sin Vijeo)", name.trim()))?;
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if ty != "BOOL" {
            return Err(format!("«{}» es {ty}: sin Vijeo sólo se definen alarmas de variables BOOL (las de límites de los numéricos todavía no)", v.name));
        }
        if get(&v.props, prop::INDIRECT).is_some_and(|p| p.int() != Some(0)) {
            return Err(format!("«{}» es una referencia indirecta: no se edita sin Vijeo", v.name));
        }
        let mut props = v.props.clone();
        let old = get(&props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id));
        let creating = old.is_none();
        let message = match &a.message {
            Some(m) => {
                let m = m.trim();
                if m.is_empty() || m.chars().count() > 160 || m.chars().any(char::is_control) {
                    return Err("el mensaje de alarma no puede estar vacío, tiene como mucho 160 caracteres y va en una línea".into());
                }
                Some(m.to_owned())
            }
            None if creating => return Err(format!("«{}» no tiene alarma: para crearla hace falta alarm.message", v.name)),
            None => None,
        };
        // Primero lo que puede fallar.
        let trigger = match a.trigger.as_deref().map(|t| t.trim().to_ascii_lowercase()) {
            None => None,
            Some(t) if t == "when high" || t == "high" => Some(false),
            Some(t) if t == "when low" || t == "low" => Some(true),
            Some(t) => return Err(format!("alarm.trigger «{t}»: when high o when low")),
        };
        if let Some(s) = a.severity {
            if !(1..=999).contains(&s) {
                return Err("alarm.severity: de 1 (máxima) a 999".into());
            }
        }
        let group = match a.group.as_deref().map(str::trim) {
            None => None,
            Some(g) if g.is_empty() || g.eq_ignore_ascii_case("None") => Some(None),
            Some(g) => Some(Some(self.group_id("alarm", g)?)),
        };
        let mut done = Vec::new();
        match (old, &message) {
            (Some(id), Some(m)) if lang.text(id) != Some(m.as_str()) => {
                if self.text_shared(id, v.id) {
                    let new = lang.add(m)?;
                    set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, new));
                } else {
                    lang.set(id, m)?;
                }
                done.push(format!("mensaje «{m}»"));
            }
            (None, Some(m)) => {
                let id = lang.add(m)?;
                set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, id));
                set(&mut props, Prop::byte_value(prop::ALARM_FLAG, 1));
                done.push(format!("mensaje «{m}»"));
            }
            _ => {}
        }
        if a.enabled.unwrap_or(creating) {
            if get(&props, prop::ALARM).and_then(Prop::int) != Some(1) {
                done.push("activada".into());
            }
            set(&mut props, Prop::byte_value(prop::ALARM, 1));
        } else if a.enabled == Some(false) {
            if get(&props, prop::ALARM).is_some() {
                done.push("desactivada (conserva mensaje, condición, grupo y severidad)".into());
            }
            props.retain(|p| p.id != prop::ALARM);
        }
        match trigger {
            Some(true) => {
                set(&mut props, Prop::u32_value(prop::ALARM_TRIGGER, 12, 2));
                done.push("condición When Low".into());
            }
            Some(false) => {
                props.retain(|p| p.id != prop::ALARM_TRIGGER);
                done.push("condición When High".into());
            }
            None => {}
        }
        match a.severity {
            Some(1) => props.retain(|p| p.id != prop::ALARM_SEVERITY),
            Some(s) => set(&mut props, Prop::u32_value(prop::ALARM_SEVERITY, 3, s)),
            None => {}
        }
        if let Some(s) = a.severity {
            done.push(format!("severidad {s}"));
        }
        match group {
            Some(Some(id)) => {
                set(&mut props, Prop::u32_value(prop::ALARM_GROUP, 0x14, id));
                done.push(format!("grupo {}", self.groups["alarm"][&id]));
            }
            Some(None) => {
                props.retain(|p| p.id != prop::ALARM_GROUP);
                done.push("sin grupo (None)".into());
            }
            None => {}
        }
        self.messages = lang.texts();
        self.replace_var_props(v.id, props)?;
        self.reindex()?;
        Ok(if done.is_empty() { "sin cambios".into() } else { done.join(", ") })
    }

    /// Quita la alarma de una variable (y su mensaje de la tabla de textos, si nadie más lo usa).
    pub fn delete_alarm(&mut self, name: &str, lang: &mut crate::langdb::LangTable) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»", name.trim()))?;
        if get(&v.props, prop::ALARM_MESSAGE).is_none() && get(&v.props, prop::ALARM).is_none() {
            return Err(format!("«{}» no tiene alarma", v.name));
        }
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if ty != "BOOL" {
            return Err(format!("«{}» es {ty}: sin Vijeo sólo se quitan alarmas de variables BOOL", v.name));
        }
        let text = get(&v.props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| lang.has(id) && !self.text_shared(id, v.id));
        let mut props = v.props.clone();
        props.retain(|p| !ALARM_PROPS.contains(&p.id));
        if let Some(id) = text {
            lang.remove(id)?;
        }
        self.messages = lang.texts();
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    pub fn delete_variable(&mut self, name: &str) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}» (los elementos se borran con su instancia)"))?;
        let name_id = get(&v.props, prop::NAME).and_then(Prop::int).ok_or("variable sin nombre")?;
        let delta = -((v.end - v.at) as isize);
        splice(&mut self.b, v.at, v.end, &[]);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() - 1;
        put_u32(&mut self.b, count_at, n);
        self.vars.retain(|x| x.id != v.id);
        self.shift_b(v.at + 1, delta);
        self.rebuild_lookup_maps();
        self.ns_remove_entry(name_id)?;
        self.reindex()
    }

    fn apply(&self, props: &mut Vec<Prop>, ty: &str, s: &Settings) -> Result<(), String> {
        if let Some(d) = &s.description {
            set_text(props, prop::DESCRIPTION, d);
        }
        let external = match s.source.as_deref().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("External") => true,
            Some(x) if x.eq_ignore_ascii_case("Internal") => false,
            Some(x) => return Err(format!("source «{x}»: Internal o External")),
            None => get(props, prop::SCAN_GROUP).is_some(),
        };
        if external {
            if let Some(g) = &s.scan_group {
                let id = self.group_id("scan", g)?;
                set(props, Prop::u32_value(prop::SCAN_GROUP, 0x14, id));
            } else if get(props, prop::SCAN_GROUP).is_none() {
                let scan = self.groups.get("scan").cloned().unwrap_or_default();
                match scan.len() {
                    1 => set(props, Prop::u32_value(prop::SCAN_GROUP, 0x14, *scan.keys().next().unwrap())),
                    0 => return Err("el proyecto no tiene grupos de escaneo: crea uno en Vijeo (equipo de comunicación)".into()),
                    _ => return Err(format!("indica scan_group (hay: {})", scan.values().cloned().collect::<Vec<_>>().join(", "))),
                }
            }
            set(props, Prop::u32_value(prop::EXTERNAL, 7, 1));
            if let Some(a) = &s.address {
                set_text(props, prop::ADDRESS, a);
            }
            if get(props, prop::ADDRESS).is_none() {
                return Err("una variable External necesita address (p.ej. %MW10)".into());
            }
        } else {
            if s.scan_group.is_some() || s.address.is_some() {
                return Err("scan_group y address son de variables External (source: External)".into());
            }
            // Verificado compilando: un UDINT interno da «[Variable] [X] [ScanGroup] invalid selection» (1110); los demás
            // tipos internos compilan.
            if ty == "UDINT" {
                return Err("en Vijeo un UDINT sólo puede ser External (interno no compila: error 1110); usa DINT o UINT".into());
            }
            props.retain(|p| ![prop::SCAN_GROUP, prop::EXTERNAL, prop::ADDRESS].contains(&p.id));
        }
        if let Some(iv) = s.initial_value.as_deref().map(str::trim) {
            if iv.is_empty() {
                props.retain(|p| p.id != prop::INITIAL);
            } else if external {
                return Err("initial_value es de variables Internal".into());
            } else {
                set(props, initial(ty, iv)?);
            }
        }
        if let Some(g) = &s.logging_group {
            if g.trim().is_empty() {
                props.retain(|p| p.id != prop::LOGGING_GROUP);
            } else {
                let id = self.group_id("logging", g)?;
                set(props, Prop::u32_value(prop::LOGGING_GROUP, 0x14, id));
            }
        }
        if let Some(n) = s.string_bytes {
            if ty != "STRING" {
                return Err("string_bytes es de variables STRING".into());
            }
            if !(1..=1024).contains(&n) {
                return Err("string_bytes: de 1 a 1024".into());
            }
            set(props, Prop::u32_value(prop::BYTES, 3, n));
        }
        Ok(())
    }

    // ---------- propiedades escalares extendidas ----------

    fn apply_extra(&self, props: &mut Vec<Prop>, ty: &str, extra: &ExtraSettings) -> Result<(), String> {
        let external = get(props, prop::SCAN_GROUP).is_some();
        let numeric = matches!(ty, "INT" | "UINT" | "DINT" | "UDINT" | "Integer" | "REAL");
        if let Some(sh) = &extra.sharing {
            match sh.trim().to_ascii_lowercase().replace(['_', '-'], " ").as_str() {
                "" | "none" => props.retain(|p| p.id != prop::SHARING),
                "read only" | "readonly" => set(props, Prop::u32_value(prop::SHARING, 8, 2)),
                other => return Err(format!("sharing «{other}»: sólo None o Read Only están verificados offline")),
            }
        }
        if let Some(ret) = extra.retentive {
            if ret {
                if external {
                    return Err("retentive sólo aplica a variables Internal".into());
                }
                set(props, Prop::byte_value(prop::RETENTIVE, 1));
            } else {
                props.retain(|p| p.id != prop::RETENTIVE);
            }
        }
        if let Some(ir) = &extra.input_range {
            if !numeric {
                return Err(format!("input_range sólo aplica a variables numéricas (no a {ty})"));
            }
            if ir.enabled {
                if !ir.min.is_finite() || !ir.max.is_finite() || ir.min > ir.max {
                    return Err(format!("input_range no válido: min={} max={}", ir.min, ir.max));
                }
                set(props, Prop::byte_value(prop::INPUT_RANGE, 1));
                set(props, Prop::double_value(prop::MIN, ir.min));
                set(props, Prop::double_value(prop::MAX, ir.max));
            } else {
                props.retain(|p| ![prop::INPUT_RANGE, prop::MIN, prop::MAX].contains(&p.id));
            }
        }
        if let Some(ds) = &extra.data_scaling {
            if !numeric || !external {
                return Err(format!("data_scaling sólo aplica a variables numéricas External (no a {ty} {})", if external { "External" } else { "Internal" }));
            }
            if ds.enabled {
                if ![ds.raw_min, ds.raw_max, ds.scaled_min, ds.scaled_max].iter().all(|v| v.is_finite()) {
                    return Err("data_scaling: todos los límites deben ser números finitos".into());
                }
                set(props, Prop::byte_value(prop::DATA_SCALING, 1));
                set(props, Prop::double_value(prop::RAW_MIN, ds.raw_min));
                set(props, Prop::double_value(prop::RAW_MAX, ds.raw_max));
                set(props, Prop::double_value(prop::SCALED_MIN, ds.scaled_min));
                set(props, Prop::double_value(prop::SCALED_MAX, ds.scaled_max));
            } else {
                props.retain(|p| ![prop::DATA_SCALING, prop::RAW_MIN, prop::RAW_MAX, prop::SCALED_MIN, prop::SCALED_MAX].contains(&p.id));
            }
        }
        Ok(())
    }

    /// Cambia ajustes escalares adicionales (`sharing`, `retentive`, `input_range`, `data_scaling`) de una variable.
    pub fn set_extra_settings(&mut self, name: &str, extra: &ExtraSettings) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»", name.trim()))?;
        if get(&v.props, prop::INDIRECT).is_some() {
            return Err(format!("«{}» es una referencia indirecta", v.name));
        }
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        let mut props = v.props.clone();
        self.apply_extra(&mut props, &ty, extra)?;
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Crea una variable simple con [`Settings`] y [`ExtraSettings`].
    pub fn add_variable_ext(&mut self, name: &str, data_type: &str, s: &Settings, extra: &ExtraSettings) -> Result<(), String> {
        self.batch(|db| {
            db.add_variable(name, data_type, s)?;
            if extra.sharing.is_some() || extra.retentive.is_some() || extra.input_range.is_some() || extra.data_scaling.is_some() {
                db.set_extra_settings(name, extra)?;
            }
            Ok(())
        })
    }

    // ---------- tipos de datos (UDT 4003) e instancias de estructura (4005) ----------

    /// Crea un tipo de datos estructurado (`4003`, clase 5, verificado contra `TEWdgtVal`/`TEWdgtConf` de 6.3).
    /// Devuelve la clave (`key`) asignada al tipo.
    pub fn add_data_type(&mut self, name: &str, members: &[MemberSpec]) -> Result<u32, String> {
        let name = name.trim();
        if name.is_empty() || name.len() >= 64 || name.contains('.') {
            return Err(format!("nombre de tipo de datos no válido: «{name}»"));
        }
        if members.is_empty() || members.len() >= 1024 {
            return Err("un tipo de datos estructurado necesita entre 1 y 1023 miembros".into());
        }
        if self.types.iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
            return Err(format!("ya existe el tipo de datos «{name}»"));
        }
        if self.types_count_at == 0 || self.types_end == 0 || self.next_type_key_at == 0 {
            return Err("no se localizó la tabla de tipos (4002/4003) en TagDatabase".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut encoded_members = Vec::new();
        let mut parsed_members = Vec::with_capacity(members.len());
        let mut parsed_member_props = BTreeMap::new();
        for (idx0, m) in members.iter().enumerate() {
            let mname = m.name.trim();
            if mname.is_empty() || mname.contains('.') {
                return Err(format!("nombre de miembro no válido: «{mname}»"));
            }
            if !seen.insert(mname.to_ascii_lowercase()) {
                return Err(format!("miembro duplicado «{mname}» en el tipo «{name}»"));
            }
            // En registros 4003, BOOL es 1 (en variables 4005 BOOL omite prop::TYPE).
            let code = match m.data_type.trim().to_ascii_uppercase().as_str() {
                "BOOL" => 1u32,
                "REAL" => 2,
                "STRING" => 3,
                "INTEGER" => 7,
                "INT" => 8,
                "UINT" => 9,
                "DINT" => 10,
                "UDINT" => 11,
                other => return Err(format!("tipo de miembro «{other}» no admitido en UDT (BOOL/INT/UINT/DINT/UDINT/Integer/REAL/STRING)")),
            };
            let idx = (idx0 as u32) + 1;
            let mut mprops = Vec::new();
            if code == 3 {
                let bytes = m.string_bytes.unwrap_or(20);
                if !(1..=1024).contains(&bytes) {
                    return Err(format!("string_bytes de «{mname}» fuera de rango (1..=1024)"));
                }
                mprops.push(Prop::u32_value(prop::BYTES, 3, bytes));
            } else if m.string_bytes.is_some() {
                return Err(format!("string_bytes en «{mname}» sólo vale para STRING"));
            }
            encoded_members.extend(idx.to_le_bytes());
            encoded_members.extend((mname.encode_utf16().count() as u32).to_le_bytes());
            encoded_members.extend(utf16_bytes(mname));
            encoded_members.extend(code.to_le_bytes());
            encoded_members.extend(0u32.to_le_bytes());
            encoded_members.extend(encode_props(&mprops));
            parsed_members.push((idx, mname.to_owned(), code));
            if !mprops.is_empty() {
                parsed_member_props.insert(idx, mprops);
            }
        }
        let key = u32_at(&self.b, self.next_type_key_at).ok_or("siguiente clave de tipo no legible")?;
        let count = members.len() as u32;
        let mut rec = Vec::new();
        rec.extend(class_header(CLS_TYPE));
        rec.extend(5u32.to_le_bytes()); // kind = 5 (StructureType)
        rec.extend((name.encode_utf16().count() as u32).to_le_bytes());
        rec.extend(utf16_bytes(name));
        rec.extend([0u8; 9]); // flag 0 (UDT nombrado) + 8 bytes 0
        rec.extend(key.to_le_bytes());
        rec.extend((count + 1).to_le_bytes()); // next_member_index
        rec.extend(count.to_le_bytes());
        rec.extend(encoded_members);
        rec.extend(count.to_le_bytes());
        for i in 1..=count {
            rec.extend(i.to_le_bytes());
        }
        rec.extend(MARK);

        let at = self.types_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let tc = u32_at(&self.b, self.types_count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, self.types_count_at, tc);
        put_u32(&mut self.b, self.next_type_key_at + rec_len, key + 1);
        self.shift_b(at, rec_len as isize);
        self.types.push(DataType { key, name: name.to_owned(), members: parsed_members, member_props: parsed_member_props, window: Vec::new() });
        self.reindex()?;
        Ok(key)
    }

    /// Crea una instancia de un tipo de datos estructurado existente (`4005` con un hijo `4005` por miembro).
    /// `s` fija `source`, `scan_group`, `description` y `logging_group` de la instancia; `member_settings` fija
    /// `address`, `description`, `initial_value` o `string_bytes` por nombre de miembro.
    pub fn add_structure_variable(
        &mut self,
        name: &str,
        type_name: &str,
        s: &Settings,
        member_settings: &BTreeMap<String, Settings>,
    ) -> Result<(), String> {
        let name = name.trim();
        let udt = self
            .types
            .iter()
            .find(|t| !t.members.is_empty() && t.name.eq_ignore_ascii_case(type_name.trim()))
            .cloned()
            .ok_or_else(|| format!("no existe el tipo estructurado «{}»", type_name.trim()))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("ya existe «{name}»"));
        }
        for mk in member_settings.keys() {
            if !udt.members.iter().any(|m| m.1.eq_ignore_ascii_case(mk.trim())) {
                return Err(format!("el tipo «{}» no tiene el miembro «{mk}»", udt.name));
            }
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("ya existe «{name}»"));
        }
        let external = match s.source.as_deref().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("External") => true,
            Some(x) if x.eq_ignore_ascii_case("Internal") => false,
            Some(x) => return Err(format!("source «{x}»: Internal o External")),
            None => s.scan_group.is_some(),
        };
        let name_id = self.new_name_id();
        let mut props = Vec::new();
        props.push(Prop::u32_value(prop::TYPE, 1, udt.key));
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = &s.description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if external {
            if let Some(g) = &s.scan_group {
                let gid = self.group_id("scan", g)?;
                set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, gid));
            } else {
                let scan = self.groups.get("scan").cloned().unwrap_or_default();
                match scan.len() {
                    1 => set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, *scan.keys().next().unwrap())),
                    0 => return Err("el proyecto no tiene grupos de escaneo".into()),
                    _ => return Err(format!("indica scan_group (hay: {})", scan.values().cloned().collect::<Vec<_>>().join(", "))),
                }
            }
            set(&mut props, Prop::u32_value(prop::EXTERNAL, 7, 1));
        }
        if let Some(lg) = &s.logging_group {
            if !lg.trim().is_empty() {
                let lid = self.group_id("logging", lg)?;
                set(&mut props, Prop::u32_value(prop::LOGGING_GROUP, 0x14, lid));
            }
        }

        // Construir hijos (un 4005 por miembro del UDT).
        let mut children_bytes = Vec::new();
        for &(midx, ref mname, mcode) in &udt.members {
            let mty = self.data_type_name(Some(mcode));
            let mut mprops = udt.member_props.get(&midx).cloned().unwrap_or_default();
            let ms = member_settings.iter().find(|(k, _)| k.eq_ignore_ascii_case(mname)).map(|(_, v)| v);
            if let Some(ms) = ms {
                if let Some(d) = &ms.description {
                    set_text(&mut mprops, prop::DESCRIPTION, d);
                }
                if let Some(a) = &ms.address {
                    set_text(&mut mprops, prop::ADDRESS, a);
                }
                if let Some(iv) = ms.initial_value.as_deref().map(str::trim) {
                    if !iv.is_empty() {
                        if external {
                            return Err(format!("initial_value en «{name}.{mname}» es sólo de variables Internal"));
                        }
                        set(&mut mprops, initial(&mty, iv)?);
                    }
                }
                if let Some(nb) = ms.string_bytes {
                    if mty != "STRING" {
                        return Err(format!("string_bytes en «{name}.{mname}» es sólo de STRING"));
                    }
                    set(&mut mprops, Prop::u32_value(prop::BYTES, 3, nb));
                }
            }
            if !external && !matches!(mty.as_str(), "BOOL" | "STRING") && get(&mprops, prop::INITIAL).is_none() {
                mprops.push(initial(&mty, "0")?);
            }
            children_bytes.extend(midx.to_le_bytes());
            children_bytes.extend(class_header(CLS_VAR));
            children_bytes.extend(encode_props(&mprops));
            children_bytes.extend([0u8; 8]); // sin dinámicas, sin hijos
            children_bytes.extend(MARK);
        }

        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(0u32.to_le_bytes()); // ndyn = 0
        rec.extend((udt.members.len() as u32).to_le_bytes());
        rec.extend(children_bytes);
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    // ---------- grupos de alarmas (4010 sección 0x4D) ----------

    /// Lista los grupos de alarmas del target activo `(id, nombre)` leídos del bloque `4010`.
    pub fn alarm_groups(&self) -> Vec<(u32, String)> {
        self.groups.get("alarm").map(|m| m.iter().map(|(&id, n)| (id, n.clone())).collect()).unwrap_or_default()
    }

    /// Renombra un grupo de alarmas existente en el bloque `4010` (`0x4D`) y en `NameServer`.
    /// Nota: crear grupos de alarmas nuevos requiere también serializar el stream `Alarms/AlarmUnits` del target
    /// (formato aún no verificado en Ghidra), y al renombrar conviene actualizar igualmente la etiqueta en `AlarmUnits`
    /// si el proyecto la usa. Devuelve el `id` del grupo renombrado.
    pub fn rename_alarm_group(&mut self, old_name: &str, new_name: &str) -> Result<u32, String> {
        let old_name = old_name.trim();
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.eq_ignore_ascii_case("None") || new_name.chars().any(char::is_control) {
            return Err(format!("nombre de grupo de alarmas no válido: «{new_name}»"));
        }
        let target_id = self.group_id("alarm", old_name)?;
        if self.groups.get("alarm").is_some_and(|m| m.iter().any(|(&id, n)| id != target_id && n.eq_ignore_ascii_case(new_name))) {
            return Err(format!("ya existe un grupo de alarmas «{new_name}»"));
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("no se encontró el bloque 4010")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("no se encontró el bloque 4011")?;
        if g1 <= g0 {
            return Err("bloque 4010/4011 inválido".into());
        }
        // Recorrer la sección 0x4D dentro de b[g0..g1]: `4010 | EF×4 | u32 next_id | u32 3 | u32 0x4D | u32 count | entries...`
        let sec_start = (g0 + 8..g1.saturating_sub(20))
            .find(|&p| u32_at(&self.b, p) == Some(0x4D) && self.b.get(p + 8..p + 20) == Some(&[0u8; 12][..]))
            .ok_or("no se encontró la sección de grupos de alarmas (0x4D) en 4010")?;
        let count = u32_at(&self.b, sec_start + 4).ok_or("contador de sección 0x4D ilegible")?;
        let mut p = sec_start + 8;
        let mut found: Option<(usize, usize, u32)> = None;
        for _ in 0..count {
            let id = u32_at(&self.b, p).ok_or("entrada 0x4D truncada")?;
            let name_id = u32_at(&self.b, p + 4).ok_or("entrada 0x4D truncada")?;
            let chars = u32_at(&self.b, p + 8).ok_or("entrada 0x4D truncada")? as usize;
            let entry_end = p + 12 + 2 * chars;
            if entry_end > g1 {
                return Err("entrada 0x4D fuera de límites".into());
            }
            if id == target_id {
                found = Some((p + 8, entry_end, name_id));
                break;
            }
            p = entry_end;
        }
        let (str_start, str_end, name_id) = found.ok_or_else(|| format!("no se encontró el grupo {target_id} en la sección 0x4D"))?;
        let mut repl = (new_name.encode_utf16().count() as u32).to_le_bytes().to_vec();
        repl.extend(utf16_bytes(new_name));
        let delta = repl.len() as isize - (str_end - str_start) as isize;
        splice(&mut self.b, str_start, str_end, &repl);
        self.shift_b(str_end, delta);
        if name_id != 0 && name_id != u32::MAX && self.names.node_with_entry(name_id).is_some() {
            self.ns_set_entry(name_id, new_name)?;
        }
        if let Some(m) = self.groups.get_mut("alarm") {
            m.insert(target_id, new_name.to_owned());
        }
        self.reindex()?;
        Ok(target_id)
    }

    // ---------- variables indirectas (0x5F / 0x60 + bloque ndyn=3 CExpression) ----------

    /// Construye la referencia `{F,2:1.<fid>,Carpeta}.{T,2:1.<vid>,Var}` de una variable del target activo.
    pub fn tag_link(&self, name: &str) -> Result<(u32, String, String), String> {
        let v = self.find_var(name.trim()).ok_or_else(|| format!("no hay ninguna variable «{}»", name.trim()))?;
        let parent = get(&v.props, prop::PARENT).and_then(Prop::int).unwrap_or(0);
        let leaf = v.name.rsplit('.').next().unwrap_or(&v.name);
        let mut parts: Vec<String> = self.ancestors(parent).into_iter().map(|(fid, fnm)| format!("{{F,2:1.{fid},{fnm}}}")).collect();
        parts.push(format!("{{T,2:1.{},{leaf}}}", v.id));
        Ok((v.id, v.name.clone(), parts.join(".")))
    }

    /// Crea una variable indirecta (`prop::INDIRECT = 1`, `prop::INDIRECT_ADDRESS = template`, y el bloque `ndyn = 3`
    /// de `CExpression` verificado byte a byte contra `wRefComErrorCode`/`dwOperErrorCode` de `Compact_Modbus SL_M221_Book.vdz`).
    pub fn add_indirect_variable(
        &mut self,
        name: &str,
        data_type: &str,
        template: &str,
        param_var: &str,
        description: Option<&str>,
    ) -> Result<(), String> {
        let name = name.trim();
        let template = template.trim();
        if !template.contains("%s") {
            return Err("la plantilla indirecta debe contener «%s» (p. ej. Carpeta.%s.Variable)".into());
        }
        let (_, param_full, param_raw) = self.tag_link(param_var)?;
        let (ty_name, code) = CREATABLE_TYPES
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(data_type.trim()))
            .copied()
            .ok_or_else(|| format!("tipo «{data_type}» no admitido (hay: {})", CREATABLE_TYPES.map(|t| t.0).join(", ")))?;
        if self.find_var(name).is_some() || self.find_folder(name).is_some() {
            return Err(format!("ya existe «{name}»"));
        }
        let (folder_path, short) = match name.rsplit_once('.') {
            Some((p, sh)) => (Some(p), sh),
            None => (None, name),
        };
        let folder = match folder_path {
            Some(p) => {
                self.add_folder(p)?;
                self.find_folder(p).map(|f| f.id).unwrap_or(0)
            }
            None => 0,
        };
        let node = self.container_of(folder)?;
        if self.taken(node, short) {
            return Err(format!("ya existe «{name}»"));
        }
        let mut props = self.template(code, false);
        let name_id = self.new_name_id();
        props.push(Prop::u32_value(prop::NAME, 0x10, name_id));
        if code != 0 {
            props.push(Prop::u32_value(prop::TYPE, 1, code));
        }
        if folder != 0 {
            props.push(Prop::u32_value(prop::PARENT, 0x15, folder));
        }
        if let Some(d) = description {
            set_text(&mut props, prop::DESCRIPTION, d);
        }
        if !matches!(ty_name, "BOOL" | "STRING") && get(&props, prop::INITIAL).is_none() {
            props.push(initial(ty_name, "0")?);
        }
        set(&mut props, Prop::byte_value(prop::INDIRECT, 1));
        set(&mut props, indirect_template_prop(template));

        let dyn_bytes = build_indirect_dyn(&param_raw, &param_full);
        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let props_len = enc_props.len();
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        rec.extend(enc_props);
        rec.extend(dyn_bytes);
        rec.extend(0u32.to_le_bytes()); // n_children = 0
        rec.extend(MARK);

        let at = self.list_end;
        let rec_len = rec.len();
        splice(&mut self.b, at, at, &rec);
        let next_at = self.next_id_at + rec_len;
        put_u32(&mut self.b, next_at, id + 1);
        let count_at = self.count_at;
        let n = u32_at(&self.b, count_at).unwrap_or_default() + 1;
        put_u32(&mut self.b, count_at, n);
        self.shift_b(at, rec_len as isize);
        let full_name = match folder_path {
            Some(p) => {
                let fp = self.find_folder(p).map(|f| f.path.as_str()).unwrap_or(p);
                format!("{fp}.{short}")
            }
            None => short.to_owned(),
        };
        let v_idx = self.vars.len();
        self.var_by_name.insert(full_name.to_ascii_lowercase(), v_idx);
        self.vars.push(Var {
            id,
            at,
            end: at + rec_len,
            props,
            props_end: at + 12 + props_len,
            name: full_name,
            system: false,
        });
        self.ns_add_entry(node, name_id, short)?;
        self.reindex()
    }

    /// Actualiza la plantilla (`prop::INDIRECT_ADDRESS` `0x60`, tipo `0x17`) de una variable indirecta existente,
    /// conservando su bloque dinámico `ndyn`.
    pub fn set_indirect_template(&mut self, name: &str, template: &str) -> Result<(), String> {
        let template = template.trim();
        if !template.contains("%s") {
            return Err("la plantilla indirecta debe contener «%s»".into());
        }
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»", name.trim()))?;
        if get(&v.props, prop::INDIRECT).is_none() {
            return Err(format!("«{}» no es una variable indirecta", v.name));
        }
        let mut props = v.props.clone();
        set(&mut props, indirect_template_prop(template));
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Reescribe de forma segura las plantillas (`0x60`) de las variables indirectas cuya parte fija apunta a `old_path`
    /// (al renombrar o mover una carpeta o variable). Devuelve `(variable_indirecta, plantilla_vieja, plantilla_nueva)`.
    pub fn rewrite_indirect_templates(&mut self, old_path: &str, new_path: &str, is_folder: bool) -> Result<Vec<(String, String, String)>, String> {
        let old_path = old_path.trim().trim_matches('.');
        let new_path = new_path.trim().trim_matches('.');
        let old_lower = old_path.to_ascii_lowercase();
        let mut edits: Vec<(u32, String, String, String)> = Vec::new();
        for v in &self.vars {
            let Some(tmpl) = get(&v.props, prop::INDIRECT_ADDRESS).and_then(Prop::text) else { continue };
            let updated = if is_folder {
                let prefix = format!("{old_lower}.");
                if tmpl.to_ascii_lowercase().starts_with(&prefix) {
                    let rest = &tmpl[old_path.len()..]; // empieza por '.'
                    Some(if new_path.is_empty() { rest.trim_start_matches('.').to_owned() } else { format!("{new_path}{rest}") })
                } else {
                    None
                }
            } else {
                // Para una variable hoja: `Carpeta.%s.Viejo` → `Carpeta.%s.Nuevo` si coincide la hoja tras el último '.'.
                let old_leaf = old_path.rsplit('.').next().unwrap_or(old_path);
                let new_leaf = new_path.rsplit('.').next().unwrap_or(new_path);
                let old_dir = old_path.rsplit_once('.').map(|(d, _)| d);
                let new_dir = new_path.rsplit_once('.').map(|(d, _)| d);
                if old_dir == new_dir {
                    let suffix = format!(".{}", old_leaf.to_ascii_lowercase());
                    if tmpl.to_ascii_lowercase().ends_with(&suffix) {
                        let head = &tmpl[..tmpl.len() - old_leaf.len()];
                        Some(format!("{head}{new_leaf}"))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(new_tmpl) = updated {
                if new_tmpl != tmpl {
                    edits.push((v.id, v.name.clone(), tmpl, new_tmpl));
                }
            }
        }
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(edits.len());
        self.batch(|db| {
            for (vid, vname, old_t, new_t) in edits {
                let mut props = db.vars.iter().find(|v| v.id == vid).ok_or("variable indirecta desaparecida")?.props.clone();
                set(&mut props, indirect_template_prop(&new_t));
                db.replace_var_props(vid, props)?;
                out.push((vname, old_t, new_t));
            }
            Ok(())
        })?;
        Ok(out)
    }

    // ---------- importación masiva desde CSV (formato Export/Import Variables de Vijeo 6.3) ----------

    /// Importa variables y carpetas desde los bytes de un CSV de Vijeo (UTF-16 LE con BOM, UTF-8 con/sin BOM, o OEM/Latin-1).
    pub fn import_csv_bytes(
        &mut self,
        bytes: &[u8],
        lang: Option<&mut crate::langdb::LangTable>,
        opts: &CsvImportOptions,
    ) -> Result<CsvImportReport, String> {
        let text = decode_csv_bytes(bytes);
        self.import_csv(&text, lang, opts)
    }

    /// Importa masivamente carpetas y variables desde el texto de un CSV de Vijeo (`varcsv.rs` / Export Variables 6.3)
    /// dentro de un lote transaccional O(N). Si `opts.dry_run`, valida todo y descarta los cambios al terminar.
    pub fn import_csv(
        &mut self,
        csv_text: &str,
        mut lang: Option<&mut crate::langdb::LangTable>,
        opts: &CsvImportOptions,
    ) -> Result<CsvImportReport, String> {
        let parsed = parse_vijeo_csv(csv_text)?;
        let mut report = CsvImportReport::default();

        let run = |db: &mut TagDb, lang: &mut Option<&mut crate::langdb::LangTable>, report: &mut CsvImportReport| -> Result<(), String> {
            for folder in &parsed.folders {
                if db.add_folder(folder)? {
                    report.folders_created += 1;
                }
            }
            for row in &parsed.rows {
                let exists = db.find_var(&row.name).is_some();
                if exists && !opts.replace_existing {
                    report.skipped.push(row.name.clone());
                    continue;
                }
                if exists {
                    db.set_variable(&row.name, &row.settings)?;
                    if row.has_extra() {
                        db.set_extra_settings(&row.name, &row.extra)?;
                    }
                    report.updated += 1;
                } else {
                    db.add_variable(&row.name, &row.data_type, &row.settings)?;
                    if row.has_extra() {
                        db.set_extra_settings(&row.name, &row.extra)?;
                    }
                    report.added += 1;
                }
                if let Some(alarm) = &row.alarm {
                    if row.data_type.eq_ignore_ascii_case("BOOL") {
                        match lang.as_deref_mut() {
                            Some(t) => {
                                db.set_alarm(&row.name, alarm, t)?;
                            }
                            None => report.warnings.push(format!("{}: alarma omitida (sin tabla de textos LangTable)", row.name)),
                        }
                    } else {
                        report.warnings.push(format!(
                            "{}: alarma numérica ({}) no soportada offline sin fixture verificado; variable importada sin alarma",
                            row.name, row.data_type
                        ));
                    }
                }
            }
            Ok(())
        };

        self.begin_batch();
        if let Some(t) = lang.as_deref_mut() {
            if let Err(e) = t.begin_batch() {
                self.abort_batch();
                return Err(e);
            }
        }
        let res = run(self, &mut lang, &mut report);
        if res.is_err() || opts.dry_run {
            self.abort_batch();
            if let Some(t) = lang.as_deref_mut() {
                t.abort_batch();
            }
            return res.map(|()| report);
        }
        if let Some(t) = lang.as_deref_mut() {
            if let Err(e) = t.commit_batch() {
                self.abort_batch();
                return Err(e);
            }
        }
        self.commit_batch()?;
        Ok(report)
    }
}

/// Propiedad `0x60` (`INDIRECT_ADDRESS`, tipo `0x17`): `u32 chars | UTF-16`.
fn indirect_template_prop(template: &str) -> Prop {
    let mut raw = (template.encode_utf16().count() as u32).to_le_bytes().to_vec();
    raw.extend(utf16_bytes(template));
    Prop { id: prop::INDIRECT_ADDRESS, ty: 0x17, raw }
}

/// Bloque `ndyn = 3` de una variable indirecta (idéntico byte a byte al de `wRefComErrorCode`/`dwOperErrorCode` en 6.3).
fn build_indirect_dyn(param_raw: &str, param_full: &str) -> Vec<u8> {
    use crate::widgets::bin::Writer;
    use crate::widgets::expr::Expr;

    let tagdb_name = format!("TagDB.{param_full}");
    let param_expr = Expr {
        raw: param_raw.to_owned(),
        compiled: tagdb_name.clone(),
        compiled2: tagdb_name.clone(),
        kind: 0,
        l24: 0x0410,
        l28: 0x2002,
        l2c: 2,
        lists: [
            format!("{param_full}\n"),
            format!("{tagdb_name}\n"),
            String::new(),
            format!("{tagdb_name}\n"),
            String::new(),
            String::new(),
            String::new(),
        ],
        l30: 0x10,
        flags: 0x24,
        placeholders: Vec::new(),
    };
    let empty_expr = Expr {
        raw: String::new(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0xFFFF,
        l24: 0x0416,
        l28: 0x2002,
        l2c: 0x20,
        lists: Default::default(),
        l30: 0x20,
        flags: 0x54,
        placeholders: Vec::new(),
    };

    let mut w = Writer::new();
    w.u32(3); // ndyn = 3
    w.u32(0x1C5);
    param_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0x57);
    empty_expr.write(&mut w);
    w.u32(0); // cierre del bloque ndyn antes de n_children(0) + MARK (verificado en wRefComErrorCode y dwOperErrorCode)
    w.o
}

fn decode_csv_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

struct CsvVarRow {
    name: String,
    data_type: String,
    settings: Settings,
    extra: ExtraSettings,
    alarm: Option<AlarmSettings>,
}

impl CsvVarRow {
    fn has_extra(&self) -> bool {
        self.extra.sharing.is_some() || self.extra.retentive.is_some() || self.extra.input_range.is_some() || self.extra.data_scaling.is_some()
    }
}

struct ParsedCsv {
    folders: Vec<String>,
    rows: Vec<CsvVarRow>,
}

fn split_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == delim {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn parse_vijeo_csv(text: &str) -> Result<ParsedCsv, String> {
    let mut lines = text.lines().enumerate().peekable();
    // Saltar línea de versión `'5.1.0, Vijeo-Designer ...` si está presente.
    while let Some(&(_, l)) = lines.peek() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('\'') {
            lines.next();
        } else {
            break;
        }
    }
    let Some((_, header_line)) = lines.next() else {
        return Err("CSV vacío".into());
    };
    let delim = if header_line.matches(';').count() > header_line.matches(',').count() { ';' } else { ',' };
    let headers: Vec<String> = split_csv_line(header_line, delim).into_iter().map(|h| h.trim().to_ascii_lowercase()).collect();
    let col = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n));

    let c_type = col(&["type"]).ok_or("falta la columna Type en la cabecera CSV")?;
    let c_name = col(&["name"]).ok_or("falta la columna Name en la cabecera CSV")?;
    let c_dt = col(&["data type"]).ok_or("falta la columna Data Type en la cabecera CSV")?;
    let c_src = col(&["data source"]);
    let c_desc = col(&["description"]);
    let c_init = col(&["initial value"]);
    let c_bytes = col(&["numofbytes"]);
    let c_sharing = col(&["data sharing"]);
    let c_alarm = col(&["alarm"]);
    let c_alarm_msg = col(&["alarm message"]);
    let c_trigger = col(&["trigger condition"]);
    let c_alarm_grp = col(&["alarm group"]);
    let c_sev = col(&["severity"]);
    let c_scan = col(&["scan group"]);
    let c_addr = col(&["device address"]);
    let c_bit = col(&["bit number"]);
    let c_ir = col(&["inputrange"]);
    let c_min = col(&["min"]);
    let c_max = col(&["max"]);
    let c_ds = col(&["datascaling"]);
    let c_rmin = col(&["rawmin"]);
    let c_rmax = col(&["rawmax"]);
    let c_smin = col(&["scaledmin"]);
    let c_smax = col(&["scaledmax"]);
    let c_ret = col(&["retentive"]);
    let c_log = col(&["logginggroup"]);

    let mut folders = Vec::new();
    let mut rows = Vec::new();
    for (line_idx, raw_line) in lines {
        let line_no = line_idx + 1;
        if raw_line.trim().is_empty() {
            continue;
        }
        let fields = split_csv_line(raw_line, delim);
        let get_f = |c: Option<usize>| -> Option<&str> { c.and_then(|i| fields.get(i)).map(|s| s.trim()).filter(|s| !s.is_empty()) };
        let kind = fields.get(c_type).map(|s| s.trim()).unwrap_or("");
        let name = fields.get(c_name).map(|s| s.trim()).unwrap_or("");
        if kind.eq_ignore_ascii_case("Folder") {
            if !name.is_empty() {
                folders.push(name.to_owned());
            }
            continue;
        }
        if !kind.eq_ignore_ascii_case("Variable") {
            continue;
        }
        if name.is_empty() {
            return Err(format!("línea {line_no}: variable sin nombre"));
        }
        let data_type = get_f(Some(c_dt)).ok_or_else(|| format!("línea {line_no}: «{name}» sin Data Type"))?.to_owned();
        let source = get_f(c_src).map(str::to_owned);
        let external = source.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("External"));
        let address = match (get_f(c_addr), get_f(c_bit)) {
            (Some(a), Some(b)) if !a.contains(':') => Some(format!("{a}:{b}")),
            (Some(a), _) => Some(a.to_owned()),
            (None, _) => None,
        };
        let string_bytes = match get_f(c_bytes) {
            Some(s) => Some(s.parse::<u32>().map_err(|_| format!("línea {line_no}: NumofBytes «{s}» no válido"))?),
            None => None,
        };
        let settings = Settings {
            source,
            scan_group: get_f(c_scan).map(str::to_owned),
            address,
            description: get_f(c_desc).map(str::to_owned),
            initial_value: if external { None } else { get_f(c_init).map(str::to_owned) },
            logging_group: get_f(c_log).map(str::to_owned),
            string_bytes,
        };
        let sharing = get_f(c_sharing).filter(|s| !s.eq_ignore_ascii_case("None")).map(str::to_owned);
        let retentive = get_f(c_ret).and_then(|s| match s.to_ascii_lowercase().as_str() {
            "enable" | "enabled" | "true" | "1" => Some(true),
            _ => None,
        });
        let input_range = if get_f(c_ir).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let min = get_f(c_min).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            let max = get_f(c_max).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(InputRangeSpec { enabled: true, min, max })
        } else {
            None
        };
        let data_scaling = if get_f(c_ds).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let pf = |c| get_f(c).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            Some(DataScalingSpec { enabled: true, raw_min: pf(c_rmin), raw_max: pf(c_rmax), scaled_min: pf(c_smin), scaled_max: pf(c_smax) })
        } else {
            None
        };
        let extra = ExtraSettings { sharing, retentive, input_range, data_scaling };
        let alarm = if get_f(c_alarm).is_some_and(|s| s.eq_ignore_ascii_case("Enable") || s.eq_ignore_ascii_case("Enabled")) {
            let severity = match get_f(c_sev) {
                Some(s) => Some(s.parse::<u32>().map_err(|_| format!("línea {line_no}: Severity «{s}» no válida"))?),
                None => None,
            };
            Some(AlarmSettings {
                enabled: Some(true),
                message: get_f(c_alarm_msg).map(str::to_owned),
                trigger: get_f(c_trigger).map(str::to_owned),
                severity,
                group: get_f(c_alarm_grp).map(str::to_owned),
            })
        } else {
            None
        };
        rows.push(CsvVarRow { name: name.to_owned(), data_type, settings, extra, alarm });
    }
    Ok(ParsedCsv { folders, rows })
}

fn group_label(kind: &str) -> &'static str {
    match kind {
        "scan" => "escaneo",
        "logging" => "registro",
        _ => "alarma",
    }
}

fn set(props: &mut Vec<Prop>, p: Prop) {
    props.retain(|x| x.id != p.id);
    props.push(p);
}

/// Texto: vacío = se quita.
fn set_text(props: &mut Vec<Prop>, id: u32, text: &str) {
    if text.is_empty() {
        props.retain(|x| x.id != id);
    } else {
        set(props, Prop::text_value(id, text));
    }
}

/// Valor inicial como lo guarda Vijeo: entero (tipo 3, también BOOL 0/1), double (REAL) o texto (STRING).
fn initial(ty: &str, v: &str) -> Result<Prop, String> {
    match ty {
        "STRING" => Ok(Prop::text_value(prop::INITIAL, v)),
        "REAL" => v.parse::<f64>().map(|d| Prop::double_value(prop::INITIAL, d)).map_err(|_| format!("initial_value «{v}» no es un número")),
        "BOOL" => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "enabled" | "on" => Ok(Prop::u32_value(prop::INITIAL, 3, 1)),
            "0" | "false" | "disabled" | "off" => Ok(Prop::u32_value(prop::INITIAL, 3, 0)),
            _ => Err(format!("initial_value «{v}» de un BOOL: 0/1, true/false")),
        },
        _ => {
            let n: i64 = v.parse().map_err(|_| format!("initial_value «{v}» no es un entero"))?;
            let (lo, hi) = match ty {
                "INT" => (i16::MIN as i64, i16::MAX as i64),
                "UINT" => (0, u16::MAX as i64),
                "UDINT" => (0, u32::MAX as i64),
                _ => (i32::MIN as i64, i32::MAX as i64),
            };
            if !(lo..=hi).contains(&n) {
                return Err(format!("initial_value {n} fuera de rango para {ty} ({lo}..{hi})"));
            }
            Ok(Prop::u32_value(prop::INITIAL, 3, n as u32))
        }
    }
}

#[cfg(test)]
mod tests {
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
}
