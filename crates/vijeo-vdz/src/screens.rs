//! Pantallas de un target leídas y manipuladas en el `.vdz`, sin Vijeo: paneles base (con sus carpetas),
//! paneles maestros y ventanas emergentes, con el número que muestra el Navigator, lectura de objetos con
//! resolución de textos en `LangManagerData` y ciclo de vida offline (crear, clonar, renombrar, borrar y carpetas).
//!
//! Cada grupo es un almacén con `FolderList` (almacenes `FolderN` de sus carpetas), `WindowList` (almacenes `PanelN`
//! de sus paneles) y `WindowEditorProperties` (grupo de `NameServer`, contador de storage `PanelN` y, en carpetas,
//! nombre e id). Cada panel tiene `WindowObject` (`u32 0x0B | u32 name_id | BSTR nombre | u32 PanelID…`) y
//! `GraphicalObject` (sus objetos). Las ventanas emergentes son `PopupWindowList/UniqueNameK` (lista en
//! `PopupWindows`), con `PageListProperties` (`u32 6 | u32 name_id | u32 WindowID…` y el nombre) y sus paneles.

use std::collections::BTreeMap;

use vijeo_core::{PanelObject, SmartProperty};

use crate::langdb::LangTable;
use crate::objects::{strings_in, Node, PanelObjects};
use crate::widgets::{action, display, hmi, lamp, shapes, smartobj, switch};

pub const BASE: &str = "Base Panels";
pub const MASTER: &str = "Master Panels";
pub const POPUP: &str = "Popup Windows";

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Panel del `.vdz`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenFile {
    /// [`BASE`], [`MASTER`] o [`POPUP`].
    pub group: &'static str,
    /// Carpetas que lo contienen (sin la ventana en los popups).
    pub folders: Vec<String>,
    pub name: String,
    /// PanelID (`21` de `21: RFID_1`; 10001… en los paneles de las ventanas emergentes, 1000001… en los maestros).
    pub id: u32,
    /// Ventana emergente que lo contiene y su WindowID (`1` de `1: ComErrorCodes`).
    pub window: Option<(String, u32)>,
    /// Almacén del panel (`…/BasePanelsList/Folder0/Panel3`, con `/`).
    pub dir: String,
    /// Objetos de primer nivel (los grupos cuentan como uno).
    pub objects: usize,
}

impl ScreenFile {
    /// Ruta dentro del grupo, como en el XML de Vijeo: `Carpeta\Panel`; en los popups, `Carpeta\Ventana\Panel`.
    pub fn path(&self) -> String {
        let mut parts = self.folders.clone();
        if let Some((w, _)) = &self.window {
            parts.push(w.clone());
        }
        parts.push(self.name.clone());
        parts.join("\\")
    }

    /// Sitio legible, como el de las referencias del XML: `Folder «F» › Panel «P»`, `Window «W» › Panel «P»`,
    /// `MasterPanel «M»`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = self.folders.iter().map(|f| format!("Folder «{f}»")).collect();
        match (self.group, &self.window) {
            (_, Some((w, _))) => {
                parts.push(format!("Window «{w}»"));
                parts.push(format!("Panel «{}»", self.name));
            }
            (MASTER, None) => parts.push(format!("MasterPanel «{}»", self.name)),
            _ => parts.push(format!("Panel «{}»", self.name)),
        }
        parts.join(" › ")
    }
}

/// Resultado de [`read_panel_objects`].
#[derive(Debug, Clone)]
pub struct ReadPanelResult {
    pub screen: ScreenFile,
    /// Objetos contando los de dentro de los grupos.
    pub count: usize,
    pub objects: Vec<PanelObject>,
}

/// Resultado de [`rename_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedScreen {
    pub group: String,
    pub old_path: String,
    pub path: String,
    pub name: String,
    pub id: u32,
}

/// Resultado de [`delete_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedScreen {
    pub group: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    pub dangling_references: Vec<String>,
}

/// Resultado de [`create_panel`] / [`clone_panel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedScreen {
    pub group: String,
    pub path: String,
    pub name: String,
    pub id: u32,
    pub storage_dir: String,
}

/// Resultado de [`create_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedFolder {
    pub path: String,
    pub name: String,
    pub storage_dir: String,
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn bstr_at(b: &[u8], o: usize) -> Option<(String, usize)> {
    let n = u32_at(b, o)? as usize;
    if n < 2 || !n.is_multiple_of(2) {
        return None;
    }
    let body = b.get(o + 4..o + 4 + n)?;
    if body[n - 2..] != [0, 0] {
        return None;
    }
    let units: Vec<u16> = body[..n - 2].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Some((String::from_utf16(&units).ok()?, o + 4 + n))
}

fn bstr_bytes(s: &str) -> Vec<u8> {
    let mut text: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    text.extend([0, 0]);
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text);
    out
}

fn first_string_ref(streams: &BTreeMap<String, &[u8]>, path: &str) -> Option<String> {
    streams.get(path).and_then(|b| strings_in(b, 0).into_iter().next())
}

/// `(name_id, name, panel_id, after_id)` de `WindowObject`.
fn parse_window_object(b: &[u8]) -> Option<(u32, String, u32, usize)> {
    if u32_at(b, 0) != Some(0x0B) {
        return None;
    }
    let name_id = u32_at(b, 4)?;
    let (name, end) = bstr_at(b, 8)?;
    let panel_id = u32_at(b, end)?;
    Some((name_id, name, panel_id, end + 4))
}

/// Nombre y PanelID de un panel (`WindowObject`).
fn window_object(b: &[u8]) -> Option<(String, u32)> {
    let (_, name, id, _) = parse_window_object(b)?;
    Some((name, id))
}

fn rewrite_window_object(b: &[u8], name_id: u32, name: &str, panel_id: u32) -> Result<Vec<u8>, String> {
    let (_, _, _, after_id) = parse_window_object(b).ok_or("WindowObject no reconocido")?;
    let mut out = Vec::with_capacity(b.len() + 32);
    out.extend_from_slice(&0x0Bu32.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&bstr_bytes(name));
    out.extend_from_slice(&panel_id.to_le_bytes());
    out.extend_from_slice(&b[after_id..]);
    Ok(out)
}

/// `(name_id, window_id, name, len_field_offset, str_end)` de `PageListProperties` (ventana emergente).
fn parse_page_list_props(b: &[u8]) -> Option<(u32, u32, String, usize, usize)> {
    if u32_at(b, 0) != Some(6) {
        return None;
    }
    let name_id = u32_at(b, 4)?;
    let window_id = u32_at(b, 8)?;
    // El nombre está en un BSTR cerca del final (precedido de u32 len1 == len2 en 6.3).
    for o in 48..b.len().saturating_sub(6) {
        if let Some((name, end)) = bstr_at(b, o) {
            if !name.is_empty() && end <= b.len() && b.len() - end <= 4 {
                return Some((name_id, window_id, name, o, end));
            }
        }
    }
    None
}

fn rewrite_page_list_props(b: &[u8], name_id: u32, window_id: u32, new_name: &str) -> Result<Vec<u8>, String> {
    let (_, _, _, len_at, end) = parse_page_list_props(b).ok_or("PageListProperties no reconocido")?;
    let old_len = u32_at(b, len_at).ok_or("PageListProperties corrupto")?;
    let enc = bstr_bytes(new_name);
    let new_len = u32_at(&enc, 0).unwrap();
    let mut out = b.to_vec();
    put_u32(&mut out, 4, name_id);
    put_u32(&mut out, 8, window_id);
    // En 6.3 hay dos u32 consecutivos con la longitud en bytes (len_at - 4 y len_at).
    if len_at >= 4 && u32_at(&out, len_at - 4) == Some(old_len) {
        put_u32(&mut out, len_at - 4, new_len);
    }
    out.splice(len_at..end, enc);
    Ok(out)
}

/// Paneles de un grupo o carpeta `dir` y, recursivamente, de sus carpetas.
fn walk(
    streams: &BTreeMap<String, &[u8]>,
    dir: &str,
    group: &'static str,
    folders: &[String],
    window: Option<&(String, u32)>,
    count_objects: bool,
    out: &mut Vec<ScreenFile>,
) {
    let list = |name: &str| streams.get(&format!("{dir}/{name}")).map(|b| strings_in(b, 0)).unwrap_or_default();
    for panel in list("WindowList") {
        let pdir = format!("{dir}/{panel}");
        let Some((name, id)) = streams.get(&format!("{pdir}/WindowObject")).and_then(|b| window_object(b)) else { continue };
        let objects = if count_objects {
            streams.get(&format!("{pdir}/GraphicalObject")).and_then(|b| PanelObjects::parse_fast(b).ok()).map(|p| p.objects.len()).unwrap_or(0)
        } else {
            0
        };
        out.push(ScreenFile { group, folders: folders.to_vec(), name, id, window: window.cloned(), dir: pdir, objects });
    }
    for folder in list("FolderList") {
        let fdir = format!("{dir}/{folder}");
        let name = first_string_ref(streams, &format!("{fdir}/WindowEditorProperties")).unwrap_or_else(|| folder.clone());
        let mut inner = folders.to_vec();
        inner.push(name);
        walk(streams, &fdir, group, &inner, window, count_objects, out);
    }
}

fn collect_screens(streams: &BTreeMap<String, &[u8]>, count_objects: bool) -> Vec<ScreenFile> {
    let mut out = Vec::new();
    // Componente del target que tiene las pantallas (`/Targets/Target 1/Component 1`).
    let Some(comp) = streams.keys().find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned())) else { return out };
    walk(streams, &format!("{comp}/WindowList/BasePanelsList"), BASE, &[], None, count_objects, &mut out);
    walk(streams, &format!("{comp}/WindowList/MasterPanelsNodeStorage"), MASTER, &[], None, count_objects, &mut out);
    let popups = format!("{comp}/PopupWindowList");
    for w in streams.get(&format!("{popups}/PopupWindows")).map(|b| strings_in(b, 0)).unwrap_or_default() {
        let wdir = format!("{popups}/{w}");
        let Some(props) = streams.get(&format!("{wdir}/PageListProperties")) else { continue };
        let name = strings_in(props, 0).into_iter().next().unwrap_or_else(|| w.clone());
        let window = (name, u32_at(props, 8).unwrap_or_default());
        walk(streams, &wdir, POPUP, &[], Some(&window), count_objects, &mut out);
    }
    out
}

/// Metadatos de pantallas sin parsear `GraphicalObject` (`objects` = 0). Rápido para `usage::scan` y búsquedas.
pub fn screen_metadata(streams: &BTreeMap<String, &[u8]>) -> Vec<ScreenFile> {
    collect_screens(streams, false)
}

/// Pantallas de los streams de un target (rutas con `/`). Cada grupo sale en el orden del `.vdz`.
pub fn screens(streams: &BTreeMap<String, Vec<u8>>) -> Vec<ScreenFile> {
    let refs: BTreeMap<String, &[u8]> = streams.iter().map(|(k, v)| (k.clone(), v.as_slice())).collect();
    collect_screens(&refs, true)
}

/// Pantallas del target `target_index` leídas selectivamente del `.SwxCF` (sin leer imágenes ni otros targets).
pub fn list_screens(cfb: &mut Cfb, target_index: usize, count_objects: bool) -> Vec<ScreenFile> {
    let raw = crate::vdz::target_screen_streams(cfb, target_index, count_objects);
    let refs: BTreeMap<String, &[u8]> = raw.iter().map(|(k, v)| (k.clone(), v.as_slice())).collect();
    collect_screens(&refs, count_objects)
}

fn norm_group(g: &str) -> Option<&'static str> {
    let l = g.trim().to_ascii_lowercase();
    if l.is_empty() {
        None
    } else if l == "base" || l == "base panels" || l.starts_with("base") {
        Some(BASE)
    } else if l == "master" || l == "master panels" || l.starts_with("master") {
        Some(MASTER)
    } else if l == "popup" || l == "popup windows" || l.starts_with("popup") {
        Some(POPUP)
    } else {
        None
    }
}

/// Busca una pantalla por ruta (`BP:\Carpeta\Panel`, `Carpeta\Panel`, `Ventana\Panel`), nombre único o nombre
/// único de ventana emergente. `group` opcional: `"base"`, `"master"`, `"popup"` o los nombres completos.
pub fn find_screen<'a>(all: &'a [ScreenFile], group: Option<&str>, query: &str) -> Result<&'a ScreenFile, String> {
    let g_filter = match group {
        Some(g) => Some(norm_group(g).ok_or_else(|| format!("grupo «{g}» no válido (base, master o popup)"))?),
        None => None,
    };
    let candidates: Vec<&ScreenFile> = all.iter().filter(|s| g_filter.is_none_or(|g| s.group == g)).collect();
    let mut w = query.trim();
    if w.len() >= 3 && w[..3].eq_ignore_ascii_case("BP:") {
        w = &w[3..];
    }
    let w = w.replace('/', "\\");
    let w = w.trim_matches('\\');

    // 1. Ruta exacta dentro del grupo.
    let exact: Vec<&ScreenFile> = candidates.iter().copied().filter(|s| s.path().eq_ignore_ascii_case(w)).collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    // 2. Nombre del panel (único).
    let by_name: Vec<&ScreenFile> = candidates.iter().copied().filter(|s| s.name.eq_ignore_ascii_case(w)).collect();
    if by_name.len() == 1 {
        return Ok(by_name[0]);
    }
    if by_name.len() > 1 {
        let paths: Vec<String> = by_name.iter().map(|s| format!("{} ({})", s.path(), s.group)).collect();
        return Err(format!("«{query}» es ambiguo, indica la ruta o el grupo: {}", paths.join(", ")));
    }
    // 3. Nombre de la ventana emergente (si tiene un solo panel).
    let by_win: Vec<&ScreenFile> =
        candidates.iter().copied().filter(|s| s.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(w))).collect();
    if by_win.len() == 1 {
        return Ok(by_win[0]);
    }
    if by_win.len() > 1 {
        let paths: Vec<String> = by_win.iter().map(|s| s.path()).collect();
        return Err(format!("la ventana «{query}» tiene varios paneles, indica la ruta: {}", paths.join(", ")));
    }
    if candidates.is_empty() {
        return Err(format!("«{query}» no existe: el target no tiene pantallas en ese grupo"));
    }
    let avail: Vec<String> = candidates.iter().take(30).map(|s| s.path()).collect();
    let hint = vijeo_core::format_suggestions(w, candidates.iter().map(|s| s.path()));
    Err(format!("no se encontró la pantalla «{query}» (hay: {}){hint}", avail.join(", ")))
}

// ---------------------------------------------------------------------------------------------------------------
// Lectura offline de objetos de pantalla (`vdz_panel_objects`) con resolución de textos vía LangManagerData
// ---------------------------------------------------------------------------------------------------------------

const MAX_STRINGS: usize = 40;

fn resolve_label_texts(labels: &hmi::LabelStorage, lang: Option<&LangTable>, out: &mut Vec<String>) {
    for l in &labels.labels {
        if let Some(list) = &l.texts {
            for item in &list.items {
                if !item.text.trim().is_empty() && !out.contains(&item.text) {
                    out.push(item.text.clone());
                }
            }
        } else if l.string_id != u32::MAX {
            if let Some(t) = lang.and_then(|lt| lt.text(l.string_id)) {
                if !t.trim().is_empty() && !out.iter().any(|x| x == t) {
                    out.push(t.to_owned());
                }
            }
        }
    }
}

/// Resuelve los textos guardados por `string_id` en `LangManagerData` según la clase del objeto en `.SwxCF`.
fn resolved_class_texts(n: &Node, lang: Option<&LangTable>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(lang) = lang else { return out };
    let data = n.class_data();
    match n.kind().as_str() {
        "Text" => {
            if let Ok(t) = shapes::Text::parse(data) {
                if t.languages.is_none() && t.string_id != u32::MAX {
                    if let Some(s) = lang.text(t.string_id) {
                        if !s.trim().is_empty() {
                            out.push(s.to_owned());
                        }
                    }
                }
            }
        }
        "Switch" => {
            if let Ok(s) = switch::Switch::parse(data) {
                resolve_label_texts(&s.labels, Some(lang), &mut out);
            }
        }
        "Lamp" => {
            if let Ok(l) = lamp::Lamp::parse(data) {
                resolve_label_texts(&l.labels, Some(lang), &mut out);
            }
        }
        "DataDisplay" => {
            if let Ok(d) = display::DataDisplay::parse(data) {
                if let Some(num) = &d.numeric {
                    if num.unit_texts.is_none() && num.unit_id != u32::MAX {
                        if let Some(s) = lang.text(num.unit_id) {
                            if !s.trim().is_empty() {
                                out.push(s.to_owned());
                            }
                        }
                    }
                }
                resolve_label_texts(&d.labels, Some(lang), &mut out);
            }
        }
        _ => {}
    }
    out
}

/// Extrae variables y textos limpios de las cadenas propias de un objeto (añadiendo los textos resueltos de
/// `LangManagerData` al principio).
fn classify_offline(resolved: Vec<String>, raw_strings: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut vars: Vec<String> = Vec::new();
    for s in &raw_strings {
        if let Some(v) = s.strip_prefix("TagDB.") {
            let clean = v.split(['.', '(', ' ', ')', ';', '=', '!', '<', '>', '+', '-', '*', '/']).next();
            let _ = clean;
            if !vars.iter().any(|x| x == v) {
                vars.push(v.to_owned());
            }
        }
    }
    let mut texts: Vec<String> = Vec::new();
    for s in resolved {
        if !s.trim().is_empty() && !texts.contains(&s) {
            texts.push(s);
        }
    }
    for s in raw_strings {
        let internal = s.starts_with("TagDB.") || s.contains("{T,") || s.contains("{F,") || vars.contains(&s);
        if !internal && !s.trim().is_empty() && !texts.contains(&s) {
            texts.push(s);
        }
    }
    texts.truncate(MAX_STRINGS);
    (texts, vars)
}

fn smart_tail_offline(n: &Node) -> Option<Result<smartobj::Tail, String>> {
    let Node::Group { tail, .. } = n else { return None };
    let is_smart = n.kind() == "SmartObject" || smartobj::item_id(n).is_some();
    if !is_smart {
        return None;
    }
    let v = n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))?;
    Some(smartobj::Tail::parse(v, tail))
}

fn describe_smart_props_offline(t: &smartobj::Tail, lang: Option<&LangTable>) -> Vec<SmartProperty> {
    let base = smartobj::describe(t);
    t.props
        .iter()
        .zip(base)
        .map(|(p, (name, kind, label, mut value, options))| {
            if value.is_empty() {
                if let smartobj::PropValue::Texts { string_id, texts: None } = &p.value {
                    if *string_id != u32::MAX {
                        if let Some(txt) = lang.and_then(|l| l.text(*string_id)) {
                            value = txt.to_owned();
                        }
                    }
                }
            }
            SmartProperty { label: label.filter(|l| *l != name), name, kind, value, options }
        })
        .collect()
}

fn node_to_panel_object(n: &Node, prefix: &str, lang: Option<&LangTable>) -> PanelObject {
    let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
    let r = n.rect();
    let mut kind = n.kind();
    let (strings, variables, smart_object, properties) = match smart_tail_offline(n) {
        Some(Ok(t)) => {
            kind = "SmartObject".into();
            let vars = t.props.iter().filter_map(|p| p.variable()).collect();
            (Vec::new(), vars, smartobj::item_id(n), describe_smart_props_offline(&t, lang))
        }
        Some(Err(e)) => {
            kind = "SmartObject".into();
            tracing::warn!(object = %path, "propiedades del smart object no leídas: {e}");
            (Vec::new(), Vec::new(), smartobj::item_id(n), Vec::new())
        }
        None => {
            let resolved = resolved_class_texts(n, lang);
            let (s, v) = classify_offline(resolved, n.strings());
            (s, v, None, Vec::new())
        }
    };
    PanelObject {
        smart_object,
        properties,
        children: n.children().iter().map(|(_, c)| node_to_panel_object(c, &path, lang)).collect(),
        path,
        name: n.name(),
        kind,
        left: r[0],
        top: r[1],
        width: r[2] - r[0] + 1,
        height: r[3] - r[1] + 1,
        strings,
        variables,
    }
}

fn count_panel_objects(objs: &[PanelObject]) -> usize {
    objs.iter().map(|o| 1 + count_panel_objects(&o.children)).sum()
}

/// Convierte el stream `GraphicalObject` de un panel en [`PanelObject`], resolviendo los textos `string_id` con `lang`.
pub fn parse_panel_objects(graphical: &[u8], lang: Option<&LangTable>) -> Result<Vec<PanelObject>, String> {
    let parsed = PanelObjects::parse_fast(graphical)?;
    Ok(parsed.objects.iter().map(|(_, n)| node_to_panel_object(n, "", lang)).collect())
}

/// Lee los objetos de cualquier panel (base, maestro o ventana emergente) directamente del `.SwxCF`, sin Vijeo,
/// resolviendo los textos por `string_id` en `LangManagerData`.
pub fn read_panel_objects(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str) -> Result<ReadPanelResult, String> {
    let all = list_screens(cfb, target_index, false);
    let mut screen = find_screen(&all, group, panel)?.clone();
    let lang = crate::langdb::load(cfb, target_index).and_then(|(_, r)| r.ok());
    let go_path = format!("{}/GraphicalObject", screen.dir);
    let objects = match crate::swx::stream(cfb, &go_path) {
        Some(bytes) => parse_panel_objects(&bytes, lang.as_ref())?,
        None => Vec::new(),
    };
    screen.objects = objects.len();
    let count = count_panel_objects(&objects);
    Ok(ReadPanelResult { screen, count, objects })
}

// ---------------------------------------------------------------------------------------------------------------
// Ciclo de vida offline de pantallas y carpetas (NameServer + WindowList/FolderList + WindowObject + WEP)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct NsNode {
    group: u32,
    kind: u16,
    entries: Vec<(u32, String)>,
    children: Vec<NsNode>,
}

#[derive(Debug, Clone)]
struct NsTree {
    roots: Vec<NsNode>,
    counter: u32,
}

impl NsTree {
    fn parse(b: &[u8]) -> Result<Self, String> {
        fn parse_node(b: &[u8], mut i: usize, depth: usize) -> Result<(NsNode, usize), String> {
            if depth > 64 || u16_at(b, i) != Some(1) {
                return Err(format!("NameServer: nodo inválido en {i:#x}"));
            }
            let group = u32_at(b, i + 2).ok_or("NameServer cortado")?;
            let kind = u16_at(b, i + 6).ok_or("NameServer cortado")?;
            let n = u16_at(b, i + 8).ok_or("NameServer cortado")? as usize;
            i += 10;
            let mut entries = Vec::with_capacity(n);
            for _ in 0..n {
                let id = u32_at(b, i).ok_or("NameServer: entrada cortada")?;
                let (name, end) = bstr_at(b, i + 4).ok_or("NameServer: nombre inválido")?;
                entries.push((id, name));
                i = end;
            }
            let kids = u16_at(b, i).ok_or("NameServer: nº de hijos cortado")? as usize;
            i += 2;
            let mut children = Vec::with_capacity(kids);
            for _ in 0..kids {
                let (child, next) = parse_node(b, i, depth + 1)?;
                children.push(child);
                i = next;
            }
            Ok((NsNode { group, kind, entries, children }, i))
        }
        if u16_at(b, 0) != Some(1) {
            return Err("NameServer: cabecera no reconocida".into());
        }
        let nroots = u16_at(b, 2).ok_or("NameServer cortado")? as usize;
        let mut i = 4;
        let mut roots = Vec::with_capacity(nroots);
        for _ in 0..nroots {
            let (node, next) = parse_node(b, i, 0)?;
            roots.push(node);
            i = next;
        }
        let counter = u32_at(b, i).ok_or("NameServer: contador final cortado")?;
        Ok(NsTree { roots, counter })
    }

    fn encode(&self) -> Vec<u8> {
        fn write_node(n: &NsNode, out: &mut Vec<u8>) {
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&n.group.to_le_bytes());
            out.extend_from_slice(&n.kind.to_le_bytes());
            out.extend_from_slice(&(n.entries.len() as u16).to_le_bytes());
            for (id, name) in &n.entries {
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&bstr_bytes(name));
            }
            out.extend_from_slice(&(n.children.len() as u16).to_le_bytes());
            for c in &n.children {
                write_node(c, out);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(self.roots.len() as u16).to_le_bytes());
        for r in &self.roots {
            write_node(r, &mut out);
        }
        out.extend_from_slice(&self.counter.to_le_bytes());
        out
    }

    fn alloc_id(&mut self) -> u32 {
        self.counter += 1;
        self.counter
    }

    fn find_group_mut(&mut self, group_id: u32) -> Option<&mut NsNode> {
        fn go(n: &mut NsNode, group_id: u32) -> Option<&mut NsNode> {
            if n.group == group_id {
                return Some(n);
            }
            for c in &mut n.children {
                if let Some(hit) = go(c, group_id) {
                    return Some(hit);
                }
            }
            None
        }
        for r in &mut self.roots {
            if let Some(hit) = go(r, group_id) {
                return Some(hit);
            }
        }
        None
    }

    fn rename_entry(&mut self, id: u32, new_name: &str) -> bool {
        fn go(n: &mut NsNode, id: u32, new_name: &str) -> bool {
            for (eid, name) in &mut n.entries {
                if *eid == id {
                    *name = new_name.to_owned();
                    return true;
                }
            }
            n.children.iter_mut().any(|c| go(c, id, new_name))
        }
        self.roots.iter_mut().any(|r| go(r, id, new_name))
    }

    fn add_entry(&mut self, group_id: u32, name: &str) -> Result<u32, String> {
        let id = self.alloc_id();
        let node = self.find_group_mut(group_id).ok_or_else(|| format!("NameServer: falta el grupo {group_id:#x}"))?;
        node.entries.push((id, name.to_owned()));
        Ok(id)
    }

    fn remove_entry(&mut self, id: u32) -> bool {
        fn go(n: &mut NsNode, id: u32) -> bool {
            let before = n.entries.len();
            n.entries.retain(|(eid, _)| *eid != id);
            if n.entries.len() != before {
                return true;
            }
            n.children.iter_mut().any(|c| go(c, id))
        }
        self.roots.iter_mut().any(|r| go(r, id))
    }

    fn add_child_group(&mut self, parent_group_id: u32, folder_name: &str) -> Result<(u32, u32), String> {
        let child_group = self.alloc_id();
        let name_id = self.alloc_id();
        let parent = self.find_group_mut(parent_group_id).ok_or_else(|| format!("NameServer: falta el grupo padre {parent_group_id:#x}"))?;
        let kind = parent.kind;
        parent.entries.push((name_id, folder_name.to_owned()));
        parent.children.push(NsNode { group: child_group, kind, entries: Vec::new(), children: Vec::new() });
        Ok((child_group, name_id))
    }

    fn remove_group(&mut self, group_id: u32) -> bool {
        fn go(n: &mut NsNode, group_id: u32) -> bool {
            let before = n.children.len();
            n.children.retain(|c| c.group != group_id);
            if n.children.len() != before {
                return true;
            }
            n.children.iter_mut().any(|c| go(c, group_id))
        }
        self.roots.iter_mut().any(|r| go(r, group_id))
    }
}

/// Lista de nombres `u32 count | count × BSTR | cola` (`WindowList`, `FolderList`).
fn parse_name_list(b: &[u8]) -> Result<(Vec<String>, Vec<u8>), String> {
    let n = u32_at(b, 0).ok_or("lista vacía")? as usize;
    let mut p = 4;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        let (s, end) = bstr_at(b, p).ok_or("entrada inválida en lista de pantallas/carpetas")?;
        items.push(s);
        p = end;
    }
    Ok((items, b[p..].to_vec()))
}

fn encode_name_list(items: &[String], tail: &[u8]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_le_bytes().to_vec();
    for s in items {
        out.extend_from_slice(&bstr_bytes(s));
    }
    if tail.is_empty() {
        out.push(0);
    } else {
        out.extend_from_slice(tail);
    }
    out
}

/// Lista `PopupWindows`: `u8 prefix (1) | u32 count | count × BSTR | cola`.
fn parse_popup_list(b: &[u8]) -> Result<(u8, Vec<String>, Vec<u8>), String> {
    let prefix = *b.first().ok_or("PopupWindows vacío")?;
    let (items, tail) = parse_name_list(&b[1..])?;
    Ok((prefix, items, tail))
}

fn encode_popup_list(prefix: u8, items: &[String], tail: &[u8]) -> Vec<u8> {
    let mut out = vec![prefix];
    out.extend_from_slice(&encode_name_list(items, tail));
    out
}

/// Offset del contador `next_panel_storage_counter` en `WindowEditorProperties`:
/// - `BasePanelsList` (79 B): offset fijo `0x42` (66).
/// - `FolderN` (≥87 B): `BSTR nombre` en `+58`, `u32 name_id` detrás, `u32 contador` 4 bytes después.
fn wep_panel_counter_offset(b: &[u8], is_folder: bool) -> Result<usize, String> {
    if !is_folder {
        if b.len() < 0x46 {
            return Err("WindowEditorProperties demasiado corto".into());
        }
        return Ok(0x42);
    }
    let (_, name_end) = bstr_at(b, 58).ok_or("WindowEditorProperties de carpeta sin nombre en +58")?;
    let counter_at = name_end + 4;
    if counter_at + 4 > b.len() {
        return Err("WindowEditorProperties de carpeta cortado".into());
    }
    Ok(counter_at)
}

/// Construye `FolderN/WindowEditorProperties` con el formato exacto de Vijeo 6.3 (`McpCarpetas.vdz`).
fn build_folder_wep(ns_group: u32, parent_ns_group: u32, folder_name: &str, name_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(&ns_group.to_le_bytes()); // +0
    out.extend_from_slice(&parent_ns_group.to_le_bytes()); // +4
    out.extend_from_slice(&1u32.to_le_bytes()); // +8
    out.extend_from_slice(&10u32.to_le_bytes()); // +12
    out.extend_from_slice(&10u32.to_le_bytes()); // +16
    out.extend_from_slice(&20u32.to_le_bytes()); // +20
    out.extend_from_slice(&20u32.to_le_bytes()); // +24
    out.extend_from_slice(&1u32.to_le_bytes()); // +28
    out.extend_from_slice(&0u32.to_le_bytes()); // +32
    out.extend_from_slice(&1u32.to_le_bytes()); // +36
    out.extend_from_slice(&0u32.to_le_bytes()); // +40
    out.extend_from_slice(&1u32.to_le_bytes()); // +44
    out.extend_from_slice(&1u32.to_le_bytes()); // +48
    out.extend_from_slice(&0u32.to_le_bytes()); // +52
    out.extend_from_slice(&4u16.to_le_bytes()); // +56
    out.extend_from_slice(&bstr_bytes(folder_name)); // +58
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // next_panel_storage_counter = 0
    out.extend_from_slice(&[0u8; 8]);
    out.push(0);
    out
}

fn target_component_dir(cfb: &mut Cfb, target_index: usize) -> Result<String, String> {
    let storage = crate::swx::target_storages(cfb).into_iter().nth(target_index).ok_or_else(|| format!("no existe el target #{target_index}"))?;
    let base = format!("/Targets/{storage}");
    let walk = cfb.walk_storage(&base).map_err(|e| format!("no se pudo leer {base}: {e}"))?;
    walk.filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find_map(|p| p.split_once("/WindowList/BasePanelsList/").map(|(c, _)| c.to_owned()))
        .ok_or_else(|| format!("el target «{storage}» no tiene WindowList/BasePanelsList"))
}

fn load_ns(cfb: &mut Cfb) -> Result<NsTree, String> {
    let raw = crate::swx::stream(cfb, "/Services/NameServer").ok_or("el .SwxCF no tiene /Services/NameServer")?;
    NsTree::parse(&raw)
}

fn save_ns(cfb: &mut Cfb, ns: &NsTree) -> Result<(), String> {
    crate::swx::write_stream(cfb, "/Services/NameServer", &ns.encode()).map_err(|e| e.to_string())
}

fn check_screen_identifier(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 128 {
        return Err("el nombre de pantalla no puede estar vacío ni superar 128 bytes".into());
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_alphabetic() || first == '_') {
        return Err(format!("nombre de pantalla «{name}» no válido: debe empezar por letra o '_'"));
    }
    if !chars.all(|c| c.is_alphanumeric() || c == '_') {
        return Err(format!("nombre de pantalla «{name}» no válido: sólo letras, dígitos o '_'"));
    }
    Ok(name)
}

/// Busca referencias offline a cualquiera de los `panel_ids` dentro de las pantallas del target (acciones
/// `ChangePanel`, `PopupOpen`, `PopupOpenCentered`, `PopupClose` en botones) y `ActionsManagerStream`.
pub fn panel_id_references(cfb: &mut Cfb, target_index: usize, panel_ids: &[u32]) -> Vec<String> {
    if panel_ids.is_empty() {
        return Vec::new();
    }
    let id_strs: Vec<String> = panel_ids.iter().map(u32::to_string).collect();
    let p_tags: Vec<String> = panel_ids.iter().map(|id| format!("P{id}")).collect();
    let all = list_screens(cfb, target_index, false);
    let mut refs = Vec::new();

    for s in &all {
        // Un botón dentro del propio panel no cuenta como referencia externa.
        if panel_ids.contains(&s.id) {
            continue;
        }
        let Some(bytes) = crate::swx::stream(cfb, &format!("{}/GraphicalObject", s.dir)) else { continue };
        let Ok(parsed) = PanelObjects::parse_fast(&bytes) else { continue };
        for (obj_path, node) in parsed.walk() {
            if node.kind() != "Switch" {
                continue;
            }
            let Ok(sw) = switch::Switch::parse(node.class_data()) else { continue };
            let mut check_ops = |when: &str, acts: &[action::Action]| {
                for a in acts {
                    let target_id = match &a.op {
                        action::Op::ChangePanel(t) | action::Op::PopupOpen { target: t, .. } | action::Op::PopupOpenCentered(t) | action::Op::PopupClose(t) => Some(t.as_str()),
                        _ => None,
                    };
                    if let Some(tid) = target_id {
                        if id_strs.iter().any(|x| x == tid) || p_tags.iter().any(|x| x == tid) {
                            refs.push(format!("{} › Switch «{obj_path}» ({when})", s.label()));
                        }
                    }
                }
            };
            check_ops("WhenTouch", &sw.on_touch);
            check_ops("WhenRelease", &sw.on_release);
            check_ops("WhileTouch", &sw.while_pressed);
        }
    }
    refs.sort();
    refs.dedup();
    refs
}

/// Renombra un panel base, maestro o ventana emergente (o panel interno de popup) directamente en el `.SwxCF`,
/// sin abrir Vijeo. El `PanelID`/`WindowID` no cambia, así que las acciones que lo abren siguen valiendo.
pub fn rename_panel(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str, new_name: &str) -> Result<RenamedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    let target = find_screen(&all, group, panel)?.clone();

    // Si es un popup y el usuario indicó el nombre de la ventana emergente (no `Ventana\Panel`), renombramos la ventana.
    let renaming_popup_window = target.group == POPUP
        && target.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(panel.trim()));

    if renaming_popup_window {
        let (old_win, win_id) = target.window.clone().unwrap();
        if old_win == new_name {
            return Err(format!("la ventana emergente «{old_win}» ya se llama así"));
        }
        if all.iter().any(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(wn, id)| *id != win_id && wn.eq_ignore_ascii_case(new_name))) {
            return Err(format!("ya existe una ventana emergente llamada «{new_name}»"));
        }
        let wdir = target.dir.rsplit_once('/').map(|(p, _)| p).ok_or("ruta de popup inválida")?;
        let props_path = format!("{wdir}/PageListProperties");
        let raw = crate::swx::stream(cfb, &props_path).ok_or("falta PageListProperties de la ventana emergente")?;
        let (name_id, _, _, _, _) = parse_page_list_props(&raw).ok_or("PageListProperties no reconocido")?;
        let updated = rewrite_page_list_props(&raw, name_id, win_id, new_name)?;
        let mut ns = load_ns(cfb)?;
        if !ns.rename_entry(name_id, new_name) {
            return Err(format!("NameServer no contiene la entrada {name_id} de «{old_win}»"));
        }
        crate::swx::write_stream(cfb, &props_path, &updated).map_err(|e| e.to_string())?;
        save_ns(cfb, &ns)?;
        return Ok(RenamedScreen {
            group: POPUP.to_owned(),
            old_path: old_win,
            path: new_name.to_owned(),
            name: new_name.to_owned(),
            id: win_id,
        });
    }

    if target.name == new_name {
        return Err(format!("«{}» ya se llama así", target.path()));
    }
    if all.iter().any(|s| s.group == target.group && s.dir != target.dir && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("ya existe una pantalla «{new_name}» en {}", target.group));
    }
    let wo_path = format!("{}/WindowObject", target.dir);
    let raw = crate::swx::stream(cfb, &wo_path).ok_or("falta WindowObject del panel")?;
    let (name_id, _, panel_id, _) = parse_window_object(&raw).ok_or("WindowObject no reconocido")?;
    let updated = rewrite_window_object(&raw, name_id, new_name, panel_id)?;
    let mut ns = load_ns(cfb)?;
    if !ns.rename_entry(name_id, new_name) {
        return Err(format!("NameServer no contiene la entrada {name_id} de «{}»", target.name));
    }
    crate::swx::write_stream(cfb, &wo_path, &updated).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;

    let mut new_screen = target.clone();
    new_screen.name = new_name.to_owned();
    Ok(RenamedScreen {
        group: target.group.to_owned(),
        old_path: target.path(),
        path: new_screen.path(),
        name: new_name.to_owned(),
        id: panel_id,
    })
}

/// Borra un panel base, maestro o ventana emergente del `.SwxCF`, sin abrir Vijeo.
/// Si alguna acción de botón apunta a su `PanelID`, se niega salvo con `force = true`.
pub fn delete_panel(cfb: &mut Cfb, target_index: usize, group: Option<&str>, panel: &str, force: bool) -> Result<DeletedScreen, String> {
    let all = list_screens(cfb, target_index, false);
    let target = find_screen(&all, group, panel)?.clone();

    let deleting_popup_window = target.group == POPUP
        && target.window.as_ref().is_some_and(|(wn, _)| wn.eq_ignore_ascii_case(panel.trim()));

    if target.group == BASE && all.iter().filter(|s| s.group == BASE).count() <= 1 {
        return Err(format!("«{}» es el único panel base del target", target.path()));
    }

    let check_ids: Vec<u32> = if deleting_popup_window {
        let win_id = target.window.as_ref().unwrap().1;
        all.iter().filter(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(_, id)| *id == win_id)).map(|s| s.id).collect()
    } else {
        vec![target.id]
    };

    let refs = panel_id_references(cfb, target_index, &check_ids);
    if !refs.is_empty() && !force {
        return Err(format!("«{}» se usa en {} sitio(s): {} (borra con force=true para forzar)", target.path(), refs.len(), refs.join("; ")));
    }

    let mut ns = load_ns(cfb)?;
    if deleting_popup_window {
        let (win_name, win_id) = target.window.clone().unwrap();
        let wdir = target.dir.rsplit_once('/').map(|(p, _)| p.to_owned()).ok_or("ruta de popup inválida")?;
        let (popups_dir, storage_name) = wdir.rsplit_once('/').ok_or("ruta de PopupWindowList inválida")?;
        if let Some(props) = crate::swx::stream(cfb, &format!("{wdir}/PageListProperties")) {
            if let Some((nid, _, _, _, _)) = parse_page_list_props(&props) {
                ns.remove_entry(nid);
            }
        }
        if let Some(wep) = crate::swx::stream(cfb, &format!("{wdir}/WindowEditorProperties")) {
            if let Some(grp) = u32_at(&wep, 0) {
                ns.remove_group(grp);
            }
        }
        for s in all.iter().filter(|s| s.dir.starts_with(&format!("{wdir}/"))) {
            if let Some(wo) = crate::swx::stream(cfb, &format!("{}/WindowObject", s.dir)) {
                if let Some((nid, _, _, _)) = parse_window_object(&wo) {
                    ns.remove_entry(nid);
                }
            }
        }
        let pw_path = format!("{popups_dir}/PopupWindows");
        let pw_raw = crate::swx::stream(cfb, &pw_path).ok_or("falta PopupWindows")?;
        let (prefix, mut items, tail) = parse_popup_list(&pw_raw)?;
        items.retain(|x| x != storage_name);
        crate::swx::write_stream(cfb, &pw_path, &encode_popup_list(prefix, &items, &tail)).map_err(|e| e.to_string())?;
        cfb.remove_storage_all(&wdir).map_err(|e| format!("no se pudo borrar {wdir}: {e}"))?;
        save_ns(cfb, &ns)?;
        return Ok(DeletedScreen { group: POPUP.to_owned(), path: win_name.clone(), name: win_name, id: win_id, dangling_references: refs });
    }

    let (parent_dir, storage_name) = target.dir.rsplit_once('/').ok_or("ruta de panel inválida")?;
    if let Some(wo) = crate::swx::stream(cfb, &format!("{}/WindowObject", target.dir)) {
        if let Some((nid, _, _, _)) = parse_window_object(&wo) {
            ns.remove_entry(nid);
        }
    }
    let wl_path = format!("{parent_dir}/WindowList");
    let wl_raw = crate::swx::stream(cfb, &wl_path).ok_or("falta WindowList del padre")?;
    let (mut items, tail) = parse_name_list(&wl_raw)?;
    items.retain(|x| x != storage_name);
    crate::swx::write_stream(cfb, &wl_path, &encode_name_list(&items, &tail)).map_err(|e| e.to_string())?;
    cfb.remove_storage_all(&target.dir).map_err(|e| format!("no se pudo borrar {}: {e}", target.dir))?;
    save_ns(cfb, &ns)?;

    Ok(DeletedScreen { group: target.group.to_owned(), path: target.path(), name: target.name, id: target.id, dangling_references: refs })
}

/// Resuelve (y opcionalmente crea) la ruta de carpetas `folder_path` bajo `BasePanelsList`, devolviendo su storage
/// (`…/BasePanelsList/Folder0/...`) y si es carpeta (`true`) o raíz (`false`).
fn resolve_or_create_folder(cfb: &mut Cfb, comp: &str, folder_path: &str, create_missing: bool) -> Result<(String, bool), String> {
    let base_dir = format!("{comp}/WindowList/BasePanelsList");
    let segs: Vec<&str> = folder_path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Ok((base_dir, false));
    }
    let mut cur_dir = base_dir;
    for seg in segs {
        check_screen_identifier(seg)?;
        let fl_path = format!("{cur_dir}/FolderList");
        let (mut folders, fl_tail) = match crate::swx::stream(cfb, &fl_path) {
            Some(raw) => parse_name_list(&raw)?,
            None => (Vec::new(), vec![0]),
        };
        let mut hit = None;
        for fstorage in &folders {
            let fdir = format!("{cur_dir}/{fstorage}");
            if let Some(wep) = crate::swx::stream(cfb, &format!("{fdir}/WindowEditorProperties")) {
                if let Some((fname, _)) = bstr_at(&wep, 58) {
                    if fname.eq_ignore_ascii_case(seg) {
                        hit = Some(fdir);
                        break;
                    }
                }
            }
        }
        if let Some(fdir) = hit {
            cur_dir = fdir;
            continue;
        }
        if !create_missing {
            return Err(format!("no existe la carpeta de paneles «{seg}» en «{folder_path}»"));
        }
        // Crear FolderN nueva bajo cur_dir.
        let next_idx = folders
            .iter()
            .filter_map(|s| s.strip_prefix("Folder").and_then(|n| n.parse::<u32>().ok()))
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let new_storage = format!("Folder{next_idx}");
        let new_dir = format!("{cur_dir}/{new_storage}");
        let parent_wep = crate::swx::stream(cfb, &format!("{cur_dir}/WindowEditorProperties")).ok_or_else(|| format!("falta WindowEditorProperties en {cur_dir}"))?;
        let parent_ns_group = u32_at(&parent_wep, 0).ok_or("WindowEditorProperties padre sin grupo NameServer")?;
        let mut ns = load_ns(cfb)?;
        let (child_group, name_id) = ns.add_child_group(parent_ns_group, seg)?;
        cfb.create_storage(&new_dir).map_err(|e| format!("no se pudo crear {new_dir}: {e}"))?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/Version"), &12u32.to_le_bytes()).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/WindowList"), &encode_name_list(&[], &[0])).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/FolderList"), &encode_name_list(&[], &[0])).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_dir}/WindowEditorProperties"), &build_folder_wep(child_group, parent_ns_group, seg, name_id))
            .map_err(|e| e.to_string())?;
        folders.push(new_storage);
        crate::swx::write_stream(cfb, &fl_path, &encode_name_list(&folders, &fl_tail)).map_err(|e| e.to_string())?;
        save_ns(cfb, &ns)?;
        cur_dir = new_dir;
    }
    Ok((cur_dir, true))
}

/// Crea una carpeta (o jerarquía `A\B`) dentro de `Base Panels` en el `.SwxCF`, sin abrir Vijeo.
pub fn create_folder(cfb: &mut Cfb, target_index: usize, path: &str) -> Result<CreatedFolder, String> {
    let segs: Vec<&str> = path.trim().split(['\\', '/']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Err("la ruta de la carpeta está vacía".into());
    }
    let comp = target_component_dir(cfb, target_index)?;
    let norm = segs.join("\\");
    let (storage_dir, _) = resolve_or_create_folder(cfb, &comp, &norm, true)?;
    Ok(CreatedFolder { path: norm, name: segs.last().unwrap().to_string(), storage_dir })
}

/// Copia un panel base existente (`source_panel`) con un nombre nuevo (`new_name`) y `PanelID` libre en `Base Panels`
/// (o dentro de `dest_folder`, creándola si no existe). Con `empty = true` crea un panel vacío usando la cabecera
/// del panel origen (mismo GUID de target/versión, sin `GraphicalObject` y con `StatusFlags` vacío).
pub fn clone_panel(
    cfb: &mut Cfb,
    target_index: usize,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
) -> Result<CreatedScreen, String> {
    clone_panel_with_id(cfb, target_index, source_panel, new_name, dest_folder, empty, None)
}

/// Como [`clone_panel`], pero permite fijar explícitamente el `PanelID` (validando que no esté en uso en `Base Panels`).
pub fn clone_panel_with_id(
    cfb: &mut Cfb,
    target_index: usize,
    source_panel: &str,
    new_name: &str,
    dest_folder: Option<&str>,
    empty: bool,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    if all.iter().any(|s| s.group == BASE && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("ya existe un panel base llamado «{new_name}»"));
    }
    let src = find_screen(&all, Some(BASE), source_panel)?.clone();
    let comp = target_component_dir(cfb, target_index)?;
    let (dest_dir, is_folder) = match dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => resolve_or_create_folder(cfb, &comp, f, true)?,
        None => (format!("{comp}/WindowList/BasePanelsList"), false),
    };

    // PanelID libre en Base Panels (o el solicitado si no colisiona).
    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == BASE && s.id == id) {
                return Err(format!("ya existe un panel base con PanelID {id}"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == BASE).map(|s| s.id).max().unwrap_or(0) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, &src.dir, &dest_dir, is_folder, new_name, new_panel_id, empty)?;

    let out_path = match dest_folder.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => format!("{}\\{new_name}", f.replace('/', "\\").trim_matches('\\')),
        None => new_name.to_owned(),
    };
    Ok(CreatedScreen { group: BASE.to_owned(), path: out_path, name: new_name.to_owned(), id: new_panel_id, storage_dir: new_panel_dir })
}

/// Copia un panel maestro existente (`source_master`) con un nombre nuevo (`new_name`) y `PanelID` libre
/// (o `panel_id` explícito) en `Master Panels`.
pub fn clone_master_panel(
    cfb: &mut Cfb,
    target_index: usize,
    source_master: &str,
    new_name: &str,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    if all.iter().any(|s| s.group == MASTER && s.name.eq_ignore_ascii_case(new_name)) {
        return Err(format!("ya existe un panel maestro llamado «{new_name}»"));
    }
    let src = find_screen(&all, Some(MASTER), source_master)?.clone();
    let comp = target_component_dir(cfb, target_index)?;
    let dest_dir = format!("{comp}/WindowList/MasterPanelsNodeStorage");

    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == MASTER && s.id == id) {
                return Err(format!("ya existe un panel maestro con PanelID {id}"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == MASTER).map(|s| s.id).max().unwrap_or(1_000_000) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, &src.dir, &dest_dir, false, new_name, new_panel_id, false)?;
    Ok(CreatedScreen {
        group: MASTER.to_owned(),
        path: new_name.to_owned(),
        name: new_name.to_owned(),
        id: new_panel_id,
        storage_dir: new_panel_dir,
    })
}

/// Copia un panel dentro de una ventana emergente existente (`window_name`) con un nombre nuevo (`new_name`)
/// y `PanelID` libre (o `panel_id` explícito).
pub fn clone_popup_panel(
    cfb: &mut Cfb,
    target_index: usize,
    window_name: &str,
    source_panel: &str,
    new_name: &str,
    panel_id: Option<u32>,
) -> Result<CreatedScreen, String> {
    let new_name = check_screen_identifier(new_name)?;
    let all = list_screens(cfb, target_index, false);
    let src_query = if source_panel.contains('\\') {
        source_panel.to_owned()
    } else {
        format!("{window_name}\\{source_panel}")
    };
    let src = find_screen(&all, Some(POPUP), &src_query)?.clone();
    let (win_name, _) = src.window.clone().ok_or("el panel origen no pertenece a una ventana emergente")?;
    if all.iter().any(|s| {
        s.group == POPUP
            && s.window.as_ref().is_some_and(|(w, _)| w.eq_ignore_ascii_case(&win_name))
            && s.name.eq_ignore_ascii_case(new_name)
    }) {
        return Err(format!("ya existe un panel emergente «{win_name}\\{new_name}»"));
    }
    let dest_dir = src.dir.rsplit_once('/').map(|(p, _)| p.to_owned()).ok_or("ruta de popup inválida")?;

    let new_panel_id = match panel_id {
        Some(id) => {
            if all.iter().any(|s| s.group == POPUP && s.id == id) {
                return Err(format!("ya existe un panel emergente con PanelID {id}"));
            }
            id
        }
        None => all.iter().filter(|s| s.group == POPUP).map(|s| s.id).max().unwrap_or(10_000) + 1,
    };

    let (new_panel_dir, _) = clone_panel_into_dir(cfb, &src.dir, &dest_dir, false, new_name, new_panel_id, false)?;
    Ok(CreatedScreen {
        group: POPUP.to_owned(),
        path: format!("{win_name}\\{new_name}"),
        name: new_name.to_owned(),
        id: new_panel_id,
        storage_dir: new_panel_dir,
    })
}

/// Núcleo compartido de clonación de un panel (`BasePanelsList`, `FolderN`, `MasterPanelsNodeStorage` o
/// `PopupWindowList/UniqueNameK`): asigna storage `PanelN`, actualiza `WindowList`, `WindowEditorProperties`
/// y `NameServer`, y copia sus streams reescribiendo `WindowObject`.
fn clone_panel_into_dir(
    cfb: &mut Cfb,
    src_dir: &str,
    dest_dir: &str,
    is_folder: bool,
    new_name: &str,
    new_panel_id: u32,
    empty: bool,
) -> Result<(String, u32), String> {
    let wep_path = format!("{dest_dir}/WindowEditorProperties");
    let mut wep = crate::swx::stream(cfb, &wep_path).ok_or_else(|| format!("falta {wep_path}"))?;
    let dest_ns_group = u32_at(&wep, 0).ok_or("WindowEditorProperties sin grupo NameServer")?;
    let counter_at = wep_panel_counter_offset(&wep, is_folder)?;
    let wl_path = format!("{dest_dir}/WindowList");
    let (mut wl_items, wl_tail) = match crate::swx::stream(cfb, &wl_path) {
        Some(raw) => parse_name_list(&raw)?,
        None => (Vec::new(), vec![0]),
    };
    let mut storage_num = u32_at(&wep, counter_at).unwrap_or(0);
    while wl_items.iter().any(|x| x == &format!("Panel{storage_num}")) {
        storage_num += 1;
    }
    let new_storage = format!("Panel{storage_num}");
    put_u32(&mut wep, counter_at, storage_num + 1);
    let new_panel_dir = format!("{dest_dir}/{new_storage}");

    let mut ns = load_ns(cfb)?;
    let new_name_id = ns.add_entry(dest_ns_group, new_name)?;

    let src_wo = crate::swx::stream(cfb, &format!("{src_dir}/WindowObject")).ok_or("falta WindowObject del panel origen")?;
    let new_wo = rewrite_window_object(&src_wo, new_name_id, new_name, new_panel_id)?;

    let src_streams = if empty {
        Vec::new()
    } else {
        crate::vdz::streams_under(cfb, src_dir)
    };
    cfb.create_storage(&new_panel_dir).map_err(|e| format!("no se pudo crear {new_panel_dir}: {e}"))?;
    if empty {
        let ver = crate::swx::stream(cfb, &format!("{src_dir}/Version")).unwrap_or_else(|| 14u32.to_le_bytes().to_vec());
        let tab = crate::swx::stream(cfb, &format!("{src_dir}/TabGroup")).unwrap_or_else(|| vec![1, 0, 0, 0, 0, 0, 0]);
        let empty_sf: [u8; 13] = [6, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0];
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/Version"), &ver).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/TabGroup"), &tab).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/StatusFlags"), &empty_sf).map_err(|e| e.to_string())?;
        crate::swx::write_stream(cfb, &format!("{new_panel_dir}/WindowObject"), &new_wo).map_err(|e| e.to_string())?;
    } else {
        let src_prefix = format!("{src_dir}/");
        for (p, data) in src_streams {
            let Some(rel) = p.strip_prefix(&src_prefix) else { continue };
            let target_p = format!("{new_panel_dir}/{rel}");
            if let Some((parent, _)) = target_p.rsplit_once('/') {
                if parent != new_panel_dir && !cfb.exists(parent) {
                    cfb.create_storage_all(parent).map_err(|e| format!("no se pudo crear {parent}: {e}"))?;
                }
            }
            let payload = if rel == "WindowObject" { new_wo.as_slice() } else { data.as_slice() };
            crate::swx::write_stream(cfb, &target_p, payload).map_err(|e| e.to_string())?;
        }
    }

    wl_items.push(new_storage);
    crate::swx::write_stream(cfb, &wl_path, &encode_name_list(&wl_items, &wl_tail)).map_err(|e| e.to_string())?;
    crate::swx::write_stream(cfb, &wep_path, &wep).map_err(|e| e.to_string())?;
    save_ns(cfb, &ns)?;
    Ok((new_panel_dir, new_name_id))
}

/// Nodo de `MasterPanelManagerStream` (panel base de 5 bytes o panel maestro de 16 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MasterPanelNode {
    Base(u32),
    Master { id: u32, tail: [u8; 12] },
}

/// Enlace panel maestro → panel base en `MasterPanelManagerStream` (13 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterPanelLink {
    pub master_id: u32,
    pub base_id: u32,
    pub tail: [u8; 5],
}

/// Stream `MasterPanelManagerStorage/MasterPanelManagerStream`: registro de paneles base/maestros y
/// enlaces `master_id → base_id` que determinan qué panel maestro hereda cada panel base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterPanelManager {
    pub version: u8,
    pub nodes: Vec<MasterPanelNode>,
    pub links: Vec<MasterPanelLink>,
    pub trailer: Vec<u8>,
}

impl MasterPanelManager {
    pub fn parse(b: &[u8]) -> Result<Self, String> {
        if b.len() < 9 {
            return Err("MasterPanelManagerStream demasiado corto".into());
        }
        let version = b[0];
        let node_count = u32_at(b, 1).ok_or("MasterPanelManagerStream sin contador de nodos")? as usize;
        let mut p = 5;
        let mut nodes = Vec::with_capacity(node_count);
        for _ in 0..node_count {
            let id = u32_at(b, p).ok_or("nodo MasterPanelManagerStream truncado")?;
            let is_master = *b.get(p + 4).ok_or("flag de nodo MasterPanelManagerStream truncado")?;
            if is_master == 0 {
                nodes.push(MasterPanelNode::Base(id));
                p += 5;
            } else {
                let tail: [u8; 12] = b
                    .get(p + 4..p + 16)
                    .ok_or("nodo maestro MasterPanelManagerStream truncado")?
                    .try_into()
                    .unwrap();
                nodes.push(MasterPanelNode::Master { id, tail });
                p += 16;
            }
        }
        let link_count = u32_at(b, p).ok_or("MasterPanelManagerStream sin contador de enlaces")? as usize;
        p += 4;
        let mut links = Vec::with_capacity(link_count);
        for _ in 0..link_count {
            let master_id = u32_at(b, p).ok_or("enlace MasterPanelManagerStream truncado")?;
            let base_id = u32_at(b, p + 4).ok_or("enlace MasterPanelManagerStream truncado")?;
            let tail: [u8; 5] = b
                .get(p + 8..p + 13)
                .ok_or("cola de enlace MasterPanelManagerStream truncada")?
                .try_into()
                .unwrap();
            links.push(MasterPanelLink { master_id, base_id, tail });
            p += 13;
        }
        Ok(Self { version, nodes, links, trailer: b[p..].to_vec() })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.nodes.len() * 16 + self.links.len() * 13 + self.trailer.len());
        out.push(self.version);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        for n in &self.nodes {
            match n {
                MasterPanelNode::Base(id) => {
                    out.extend_from_slice(&id.to_le_bytes());
                    out.push(0);
                }
                MasterPanelNode::Master { id, tail } => {
                    out.extend_from_slice(&id.to_le_bytes());
                    out.extend_from_slice(tail);
                }
            }
        }
        out.extend_from_slice(&(self.links.len() as u32).to_le_bytes());
        for l in &self.links {
            out.extend_from_slice(&l.master_id.to_le_bytes());
            out.extend_from_slice(&l.base_id.to_le_bytes());
            out.extend_from_slice(&l.tail);
        }
        out.extend_from_slice(&self.trailer);
        out
    }

    pub fn load(cfb: &mut Cfb, target_index: usize) -> Result<(String, Self), String> {
        let comp = target_component_dir(cfb, target_index)?;
        let path = format!("{comp}/MasterPanelManagerStorage/MasterPanelManagerStream");
        let raw = crate::swx::stream(cfb, &path).ok_or_else(|| format!("falta {path}"))?;
        Ok((path, Self::parse(&raw)?))
    }

    pub fn save(&self, cfb: &mut Cfb, path: &str) -> Result<(), String> {
        crate::swx::write_stream(cfb, path, &self.encode()).map_err(|e| e.to_string())
    }

    pub fn add_base_panel(&mut self, panel_id: u32) {
        if !self.nodes.iter().any(|n| matches!(n, MasterPanelNode::Base(id) if *id == panel_id)) {
            self.nodes.push(MasterPanelNode::Base(panel_id));
        }
    }

    pub fn add_master_panel(&mut self, master_id: u32) {
        if !self.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == master_id)) {
            let default_tail = self
                .nodes
                .iter()
                .find_map(|n| match n {
                    MasterPanelNode::Master { tail, .. } => Some(*tail),
                    _ => None,
                })
                .unwrap_or([1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
            self.nodes.push(MasterPanelNode::Master { id: master_id, tail: default_tail });
        }
    }

    pub fn link(&mut self, master_id: u32, base_id: u32) {
        self.add_master_panel(master_id);
        self.add_base_panel(base_id);
        if let Some(existing) = self.links.iter_mut().find(|l| l.base_id == base_id) {
            existing.master_id = master_id;
        } else {
            self.links.push(MasterPanelLink { master_id, base_id, tail: [0; 5] });
        }
    }

    pub fn master_of(&self, base_id: u32) -> Option<u32> {
        self.links.iter().find(|l| l.base_id == base_id).map(|l| l.master_id)
    }
}

/// Crea un panel base vacío con `name` en `Base Panels` (o dentro de `folder`, creándola si falta), sin abrir Vijeo.
pub fn create_panel(cfb: &mut Cfb, target_index: usize, name: &str, folder: Option<&str>) -> Result<CreatedScreen, String> {
    let all = list_screens(cfb, target_index, false);
    let template = all.iter().find(|s| s.group == BASE).ok_or("el target no tiene ningún panel base de plantilla")?;
    let template_path = template.path();
    clone_panel(cfb, target_index, &template_path, name, folder, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLES: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples";
    const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\xml");

    fn streams_of(p: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
        let mut c = crate::swx::open_vdz(p).unwrap();
        crate::swx::all_streams(&mut c).into_iter().map(|(p, b)| (p.replace('\\', "/"), b)).collect()
    }

    /// Las pantallas de los cuatro ejemplos son las del XML que exporta Vijeo: grupo, ruta, nombre e id.
    #[test]
    fn matches_the_exported_xml() {
        for (name, xml) in [
            ("Compact_Modbus SL_M221_Book", "Compact_Modbus SL_M221 Book"),
            ("Compact_Hardwired_M221", "Compact_Hardwired_M221"),
            ("MaterialWork_Drill_HW_M221", "Material Working_Drill machine_H"),
            ("Packaging_TempCtrl_HW_M221", "Packaging_TempCtrl_HW_M221"),
        ] {
            let vdz = std::path::Path::new(EXAMPLES).join(format!("{name}.vdz"));
            let Ok(text) = std::fs::read(std::path::Path::new(CORPUS).join(format!("{xml}.vxml"))) else { return };
            if !vdz.is_file() {
                return;
            }
            let text = crate::reports::decode_text(&text);
            let doc = crate::vxml::parse(&text).unwrap();
            let mut expected: Vec<(String, String, String, String, String)> = crate::vxml::targets(&doc)
                .into_iter()
                .flat_map(crate::vxml::panel_ids)
                .map(|p| (p.group, p.path, p.name, p.id, p.window))
                .collect();
            let mut got: Vec<(String, String, String, String, String)> = screens(&streams_of(&vdz))
                .into_iter()
                .map(|s| (s.group.to_owned(), s.path(), s.name.clone(), format!("P{}", s.id), s.window.map(|w| w.0).unwrap_or_default()))
                .collect();
            expected.sort();
            got.sort();
            assert_eq!(got, expected, "{name}");
            assert!(got.len() > 5);
        }
    }

    /// Carpetas (y una carpeta dentro de otra) hechas con Vijeo en una copia del ejemplo Modbus (`live_probe_panel_folders`).
    #[test]
    fn reads_panel_folders() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let all = screens(&streams_of(&p));
        let inside: Vec<&ScreenFile> = all.iter().filter(|s| !s.folders.is_empty()).collect();
        assert_eq!(inside.len(), 1, "{all:#?}");
        assert_eq!((inside[0].path(), inside[0].label()), ("Folder1\\Panel5".to_owned(), "Folder «Folder1» › Panel «Panel5»".to_owned()));
        assert_eq!(all.iter().filter(|s| s.group == BASE).count(), 16);
    }

    #[test]
    fn reads_panel_objects_offline_across_base_popup_and_master_with_lang_texts() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // 1. Panel base (Start): lee objetos y resuelve textos en LangManagerData.
        let start = read_panel_objects(&mut cfb, 0, Some("base"), "Start").unwrap();
        assert_eq!(start.screen.name, "Start");
        assert!(start.count > 5, "esperaba objetos en Start: {}", start.count);
        let all_texts: Vec<String> = start
            .objects
            .iter()
            .flat_map(|o| o.strings.iter().chain(o.children.iter().flat_map(|c| c.strings.iter())))
            .cloned()
            .collect();
        assert!(!all_texts.is_empty(), "esperaba textos resueltos en LangManagerData en Start");

        // 2. Panel con SmartObjects (DateAndTime): detecta SmartObject y sus variables.
        let dt = read_panel_objects(&mut cfb, 0, Some("base"), "DateAndTime").unwrap();
        let smarts: Vec<&PanelObject> = dt.objects.iter().filter(|o| o.kind == "SmartObject").collect();
        assert!(!smarts.is_empty(), "esperaba smart objects en DateAndTime: {:#?}", dt.objects);
        assert!(smarts.iter().any(|s| s.smart_object.is_some()), "smart_object id ausente");

        // 3. Ventana emergente (ComErrorCodes): lectura offline (no disponible con panel_objects online).
        let pop = read_panel_objects(&mut cfb, 0, Some("popup"), "ComErrorCodes").unwrap();
        assert_eq!(pop.screen.group, POPUP);
        assert!(pop.count > 0, "esperaba objetos en el popup ComErrorCodes");

        // 4. Panel maestro (Standard): lectura offline.
        let master = read_panel_objects(&mut cfb, 0, Some("master"), "Standard").unwrap();
        assert_eq!(master.screen.group, MASTER);
        assert!(master.count > 0, "esperaba objetos en el panel maestro Standard");

        // 5. Panel vacío (Folder1\Panel5): sin GraphicalObject, devuelve lista vacía sin error.
        let empty = read_panel_objects(&mut cfb, 0, Some("base"), "Folder1\\Panel5").unwrap();
        assert_eq!(empty.count, 0);
        assert!(empty.objects.is_empty());
    }

    #[test]
    fn offline_panel_lifecycle_roundtrip() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // Verificar que NameServer hace roundtrip exacto byte a byte antes de editar.
        let ns_raw = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
        let ns_parsed = NsTree::parse(&ns_raw).unwrap();
        let ns_enc = ns_parsed.encode();
        assert_eq!(&ns_raw[..ns_enc.len()], ns_enc.as_slice());

        let before_count = list_screens(&mut cfb, 0, false).len();

        // 1. Crear carpeta anidada.
        let folder = create_folder(&mut cfb, 0, "Plant\\Motors").unwrap();
        assert_eq!(folder.path, "Plant\\Motors");
        assert_eq!(folder.name, "Motors");

        // 2. Crear panel vacío dentro de la carpeta.
        let created = create_panel(&mut cfb, 0, "MotorAux", Some("Plant\\Motors")).unwrap();
        assert_eq!(created.path, "Plant\\Motors\\MotorAux");
        assert!(created.id > 5);
        assert_eq!(list_screens(&mut cfb, 0, false).len(), before_count + 1);
        let read_new = read_panel_objects(&mut cfb, 0, Some("base"), "Plant\\Motors\\MotorAux").unwrap();
        assert_eq!(read_new.count, 0);

        // 3. Clonar panel existente (Energy) con sus objetos.
        let orig_energy = read_panel_objects(&mut cfb, 0, Some("base"), "Energy").unwrap();
        let cloned = clone_panel(&mut cfb, 0, "Energy", "EnergyCopy", None, false).unwrap();
        assert_eq!(cloned.name, "EnergyCopy");
        assert_eq!(cloned.id, created.id + 1);
        let cloned_objs = read_panel_objects(&mut cfb, 0, Some("base"), "EnergyCopy").unwrap();
        assert_eq!(cloned_objs.count, orig_energy.count);

        // 4. Renombrar panel base y ventana emergente.
        let ren_base = rename_panel(&mut cfb, 0, Some("base"), "EnergyCopy", "EnergyBackup").unwrap();
        assert_eq!(ren_base.id, cloned.id);
        assert_eq!(ren_base.name, "EnergyBackup");
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("base"), "EnergyBackup").is_ok());

        let ren_pop = rename_panel(&mut cfb, 0, Some("popup"), "ComErrorCodes", "ErroresCom").unwrap();
        assert_eq!(ren_pop.name, "ErroresCom");
        assert_eq!(ren_pop.id, 1);

        // 5. Detectar referencias en botones (Start/Energy son referenciados por botones ChangePanel).
        let energy_id = orig_energy.screen.id;
        let refs = panel_id_references(&mut cfb, 0, &[energy_id]);
        assert!(!refs.is_empty(), "Energy debería tener botones ChangePanel apuntándole");
        assert!(delete_panel(&mut cfb, 0, Some("base"), "Energy", false).is_err(), "debe negarse sin force");

        // 6. Borrar paneles creados sin referencias.
        let del1 = delete_panel(&mut cfb, 0, Some("base"), "EnergyBackup", false).unwrap();
        assert_eq!(del1.name, "EnergyBackup");
        assert!(del1.dangling_references.is_empty());
        let del2 = delete_panel(&mut cfb, 0, Some("base"), "Plant\\Motors\\MotorAux", false).unwrap();
        assert_eq!(del2.name, "MotorAux");

        // Reabrir el CFB entero desde bytes para comprobar integridad estructural.
        let bytes = crate::swx::into_bytes(cfb).unwrap();
        let mut reopened = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).unwrap();
        let final_screens = list_screens(&mut reopened, 0, true);
        assert_eq!(final_screens.len(), before_count);
        assert!(final_screens.iter().any(|s| s.group == POPUP && s.window.as_ref().is_some_and(|(w, _)| w == "ErroresCom")));
        // NameServer sigue siendo parseable por swx y tagdb.
        assert_eq!(crate::swx::target_names(&mut reopened).unwrap().len(), 1);
    }

    #[test]
    fn clones_master_and_popup_panels_and_roundtrips_master_manager() {
        let p = std::path::Path::new(CORPUS).join("../McpCarpetas.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(&p).unwrap();

        // Roundtrip MasterPanelManagerStream si existe.
        if let Ok((mpm_path, mut mpm)) = MasterPanelManager::load(&mut cfb, 0) {
            let orig_raw = crate::swx::stream(&mut cfb, &mpm_path).unwrap();
            assert_eq!(mpm.encode(), orig_raw);

            let cloned_m = clone_master_panel(&mut cfb, 0, "Standard", "StandardCopy", None).unwrap();
            assert_eq!(cloned_m.group, MASTER);
            assert_eq!(cloned_m.name, "StandardCopy");
            mpm.add_master_panel(cloned_m.id);
            mpm.save(&mut cfb, &mpm_path).unwrap();
            let (_, mpm2) = MasterPanelManager::load(&mut cfb, 0).unwrap();
            assert!(mpm2.nodes.iter().any(|n| matches!(n, MasterPanelNode::Master { id, .. } if *id == cloned_m.id)));
        }

        // Clonar panel dentro de popup ComErrorCodes.
        let pop_src = list_screens(&mut cfb, 0, false).into_iter().find(|s| s.group == POPUP).unwrap();
        let (win_name, _) = pop_src.window.clone().unwrap();
        let cloned_p = clone_popup_panel(&mut cfb, 0, &win_name, &pop_src.name, "PopupCopy", None).unwrap();
        assert_eq!(cloned_p.group, POPUP);
        assert_eq!(cloned_p.name, "PopupCopy");
        assert!(find_screen(&list_screens(&mut cfb, 0, false), Some("popup"), &format!("{win_name}\\PopupCopy")).is_ok());
    }
}
