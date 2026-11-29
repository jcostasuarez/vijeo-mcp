//! Edición de variables, carpetas, alarmas y grupos de alarmas sobre `TagDb`.

use serde::{Deserialize, Serialize};

use super::props::{encode_props, get, initial, set, set_text, Prop};
use super::{
    class_header, find_all, folder_path, has_alarm_props, is_numeric_type, prop, put_u32, splice,
    u32_at, utf16_bytes, Folder, NumericAlarmType, TagDb, Var, CLS_FOLDER, CLS_FOLDERS,
    CLS_GROUPS, CLS_VAR, MARK,
};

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

/// Alarma de una variable numérica (`INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`) al crearla o cambiarla.
/// `None` en un campo = no se toca. En los límites/desviaciones (`lolo`/`lo`/`hi`/`hihi`/`minor`/`major`):
/// `Some(Some(v))` activa el límite con valor `v`; `Some(None)` desactiva ese límite; `None` no lo toca.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NumericAlarmSettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Mensaje de alarma (`Some("")` = quitar mensaje).
    #[serde(default)]
    pub message: Option<String>,
    /// `"Limit Alarms"` (`"limit"`), `"Deviation (Percent)"` (`"deviation_percent"`), o `"Deviation (Fixed)"` (`"deviation_fixed"`).
    #[serde(default)]
    pub alarm_type: Option<String>,
    #[serde(default)]
    pub deadband: Option<f64>,
    #[serde(default)]
    pub lolo: Option<Option<f64>>,
    #[serde(default)]
    pub lo: Option<Option<f64>>,
    #[serde(default)]
    pub hi: Option<Option<f64>>,
    #[serde(default)]
    pub hihi: Option<Option<f64>>,
    #[serde(default)]
    pub target: Option<f64>,
    #[serde(default)]
    pub minor: Option<Option<f64>>,
    #[serde(default)]
    pub major: Option<Option<f64>>,
    /// Severidad 1..=999 (sin ella, 1).
    #[serde(default)]
    pub severity: Option<u32>,
    /// Grupo de alarmas; vacío o `"None"` = sin grupo.
    #[serde(default)]
    pub group: Option<String>,
}

/// Propiedades de la alarma de una variable (BOOL y numéricas).
const ALARM_PROPS: [u32; 21] = [
    prop::ALARM,
    prop::ALARM_MESSAGE,
    prop::ALARM_TRIGGER,
    prop::ALARM_SEVERITY,
    prop::ALARM_TYPE,
    prop::ALARM_DEADBAND,
    prop::ALARM_LOLO_ENABLED,
    prop::ALARM_LOLO,
    prop::ALARM_LO_ENABLED,
    prop::ALARM_LO,
    prop::ALARM_HI_ENABLED,
    prop::ALARM_HI,
    prop::ALARM_HIHI_ENABLED,
    prop::ALARM_HIHI,
    prop::ALARM_TARGET,
    prop::ALARM_MINOR_ENABLED,
    prop::ALARM_MINOR,
    prop::ALARM_MAJOR_ENABLED,
    prop::ALARM_MAJOR,
    prop::ALARM_FLAG,
    prop::ALARM_GROUP,
];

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

/// Propiedades que dicen qué es la variable o cómo se configura: al tomar otra variable del mismo tipo como plantilla,
/// sólo se copian las demás (formato, límites por defecto…).
const SETTING_PROPS: [u32; 41] = [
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
    prop::ALARM_TYPE,
    prop::ALARM_DEADBAND,
    prop::ALARM_LOLO_ENABLED,
    prop::ALARM_LOLO,
    prop::ALARM_LO_ENABLED,
    prop::ALARM_LO,
    prop::ALARM_HI_ENABLED,
    prop::ALARM_HI,
    prop::ALARM_HIHI_ENABLED,
    prop::ALARM_HIHI,
    prop::ALARM_TARGET,
    prop::ALARM_MINOR_ENABLED,
    prop::ALARM_MINOR,
    prop::ALARM_MAJOR_ENABLED,
    prop::ALARM_MAJOR,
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

fn group_label(kind: &str) -> &'static str {
    match kind {
        "scan" => "escaneo",
        "logging" => "registro",
        _ => "alarma",
    }
}

impl TagDb {
    /// Reemplaza las propiedades de una variable de primer nivel y actualiza sus offsets en memoria.
    pub(super) fn replace_var_props(&mut self, var_id: u32, props: Vec<Prop>) -> Result<(), String> {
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

    fn var_hint(&self, name: &str) -> String {
        vijeo_core::format_suggestions(name, self.vars.iter().filter(|v| !v.system).map(|v| v.name.as_str()))
    }

    fn folder_hint(&self, path: &str) -> String {
        vijeo_core::format_suggestions(path, self.folders.iter().map(|f| f.path.as_str()))
    }

    pub(super) fn group_id(&self, kind: &str, name: &str) -> Result<u32, String> {
        let all = self.groups.get(kind).cloned().unwrap_or_default();
        all.iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(id, _)| *id)
            .ok_or_else(|| {
                let hint = vijeo_core::format_suggestions(name, all.values().map(String::as_str));
                format!("no hay grupo de {} «{name}» (hay: {}){hint}", group_label(kind), all.values().cloned().collect::<Vec<_>>().join(", "))
            })
    }

    /// Crea la carpeta `path` (`A.B`) y las que falten por encima. `false` si ya existía.
    pub fn add_folder(&mut self, path: &str) -> Result<bool, String> {
        let path = path.trim();
        if self.find_folder(path).is_some() {
            return Ok(false);
        }
        vijeo_core::validate::vijeo_var_name(path).map_err(|e| e.to_string())?;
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
        let f = self.find_folder(path.trim()).cloned().ok_or_else(|| format!("no hay carpeta «{path}»{}", self.folder_hint(path)))?;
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
    pub(super) fn template(&self, code: u32, external: bool) -> Vec<Prop> {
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
        let external = s.source.as_deref().is_some_and(|x| x.eq_ignore_ascii_case("External"));
        if ty_name == "UDINT" && !external {
            return Err("UDINT sólo se admite como variable External (en Vijeo 6.3 una UDINT interna falla con Error 1110)".into());
        }
        vijeo_core::validate::vijeo_var_name(name).map_err(|e| e.to_string())?;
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
        let (inst, member) = name.rsplit_once('.').ok_or_else(|| format!("no hay ninguna variable «{name}»{}", self.var_hint(name)))?;
        let v = self.find_var(inst).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}»{}", self.var_hint(name)))?;
        let ty = get(&v.props, prop::TYPE).and_then(Prop::int).and_then(|c| self.data_type(c)).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}»{}", self.var_hint(name)))?;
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
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}» (los elementos de una estructura no se renombran){}", self.var_hint(name)))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name es sólo el nombre, sin carpetas: la variable se queda en su carpeta".into());
        }
        vijeo_core::validate::vijeo_var_name(new_leaf).map_err(|e| e.to_string())?;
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
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no hay ninguna carpeta «{}»{}", path.trim(), self.folder_hint(path)))?;
        let new_leaf = new_leaf.trim();
        if new_leaf.contains('.') {
            return Err("new_name es sólo el nombre, sin carpetas: la carpeta se queda donde está".into());
        }
        vijeo_core::validate::vijeo_var_name(new_leaf).map_err(|e| e.to_string())?;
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
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}» (los elementos de una estructura no se mueven){}", name.trim(), self.var_hint(name)))?;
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
        let f = self.find_folder(path.trim().trim_matches('.')).cloned().ok_or_else(|| format!("no hay ninguna carpeta «{}»{}", path.trim(), self.folder_hint(path)))?;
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
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}» (las alarmas de elementos de estructura no se cambian sin Vijeo){}", name.trim(), self.var_hint(name)))?;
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

    /// Crea o cambia la alarma de una variable numérica (`INT`, `UINT`, `DINT`, `UDINT`, `Integer`, `REAL`).
    /// Verificado contra `analogicalarm.SwxCF` y plantilla `4004` de Vijeo 6.3:
    /// `0x0A` activa, `0x0B` mensaje (`LangTable`), `0x10` severidad, `0x17` tipo (`0`=Limit, `1`=Deviation%, `2`=DeviationFixed),
    /// `0x18` deadband, `0x19`/`0x1A` LoLo, `0x1B`/`0x1C` Lo, `0x1D`/`0x1E` Hi, `0x1F`/`0x20` HiHi,
    /// `0x21` Target, `0x22`/`0x23` Minor, `0x24`/`0x25` Major, `0x4D` grupo.
    /// Los valores numéricos se codifican como `f64` (`ty = 5`) en `REAL` y como entero de 32 bits (`ty = 3`) en tipos enteros.
    pub fn set_numeric_alarm(&mut self, name: &str, a: &NumericAlarmSettings, lang: &mut crate::langdb::LangTable) -> Result<String, String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»{}", name.trim(), self.var_hint(name)))?;
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if !is_numeric_type(&ty) {
            return Err(format!("«{}» es {ty}: set_numeric_alarm sólo aplica a variables numéricas (INT, UINT, DINT, UDINT, Integer, REAL)", v.name));
        }
        if get(&v.props, prop::INDIRECT).is_some_and(|p| p.int() != Some(0)) {
            return Err(format!("«{}» es una referencia indirecta: no se edita sin Vijeo", v.name));
        }
        let check_num = |field: &str, val: f64| -> Result<(), String> {
            if !val.is_finite() {
                return Err(format!("alarm.{field}: debe ser un número finito"));
            }
            if ty != "REAL" {
                if val.fract() != 0.0 {
                    return Err(format!("alarm.{field} ({val}): debe ser un entero para {ty}"));
                }
                let (lo, hi) = match ty.as_str() {
                    "INT" => (i16::MIN as f64, i16::MAX as f64),
                    "UINT" => (0.0, u16::MAX as f64),
                    "UDINT" => (0.0, u32::MAX as f64),
                    _ => (i32::MIN as f64, i32::MAX as f64),
                };
                if !(lo..=hi).contains(&val) {
                    return Err(format!("alarm.{field} ({val}) fuera de rango para {ty} ({lo}..{hi})"));
                }
            }
            Ok(())
        };
        // Validar todo antes de mutar props o lang.
        let message = match &a.message {
            Some(m) => {
                let m = m.trim();
                if m.chars().count() > 160 || m.chars().any(char::is_control) {
                    return Err("el mensaje de alarma tiene como mucho 160 caracteres y va en una línea".into());
                }
                Some(m.to_owned())
            }
            None => None,
        };
        let alarm_type = match a.alarm_type.as_deref() {
            None => None,
            Some(t) => Some(NumericAlarmType::parse_str(t).ok_or_else(|| format!("alarm.alarm_type «{t}»: usa Limit Alarms, Deviation (Percent) o Deviation (Fixed)"))?),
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
        if let Some(d) = a.deadband {
            check_num("deadband", d)?;
            if d < 0.0 {
                return Err("alarm.deadband debe ser >= 0".into());
            }
        }
        if let Some(t) = a.target {
            check_num("target", t)?;
        }
        for (field, opt, non_neg) in [
            ("lolo", a.lolo, false),
            ("lo", a.lo, false),
            ("hi", a.hi, false),
            ("hihi", a.hihi, false),
            ("minor", a.minor, true),
            ("major", a.major, true),
        ] {
            if let Some(Some(val)) = opt {
                check_num(field, val)?;
                if non_neg && val < 0.0 {
                    return Err(format!("alarm.{field} debe ser >= 0"));
                }
            }
        }
        let existing_num = self.alarm_info(&v).and_then(|i| i.numeric);
        let eff = |opt: Option<Option<f64>>, cur: Option<f64>| match opt {
            Some(v) => v,
            None => cur,
        };
        let eff_lolo = eff(a.lolo, existing_num.as_ref().and_then(|n| n.lolo));
        let eff_lo = eff(a.lo, existing_num.as_ref().and_then(|n| n.lo));
        let eff_hi = eff(a.hi, existing_num.as_ref().and_then(|n| n.hi));
        let eff_hihi = eff(a.hihi, existing_num.as_ref().and_then(|n| n.hihi));
        let ordered: Vec<(&str, f64)> = [("lolo", eff_lolo), ("lo", eff_lo), ("hi", eff_hi), ("hihi", eff_hihi)]
            .into_iter()
            .filter_map(|(k, v)| v.map(|x| (k, x)))
            .collect();
        for w in ordered.windows(2) {
            if w[0].1 >= w[1].1 {
                return Err(format!(
                    "límites de alarma desordenados (se requiere lolo < lo < hi < hihi): {} ({}) >= {} ({})",
                    w[0].0, w[0].1, w[1].0, w[1].1
                ));
            }
        }
        let eff_minor = eff(a.minor, existing_num.as_ref().and_then(|n| n.minor));
        let eff_major = eff(a.major, existing_num.as_ref().and_then(|n| n.major));
        if let (Some(mn), Some(mj)) = (eff_minor, eff_major) {
            if mn > mj {
                return Err(format!("desviaciones de alarma desordenadas: minor ({mn}) > major ({mj})"));
            }
        }

        let mut props = v.props.clone();
        let creating = !has_alarm_props(&props);
        let old_msg = get(&props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id));
        let is_real = ty == "REAL";
        let enc_num = |id: u32, val: f64| -> Prop {
            if is_real {
                Prop::double_value(id, val)
            } else {
                Prop::u32_value(id, 3, (val as i64) as u32)
            }
        };
        let mut done = Vec::new();
        match (old_msg, &message) {
            (Some(id), Some(m)) if m.is_empty() => {
                props.retain(|p| p.id != prop::ALARM_MESSAGE);
                if !self.text_shared(id, v.id) {
                    lang.remove(id)?;
                }
                done.push("mensaje quitado".into());
            }
            (Some(id), Some(m)) if lang.text(id) != Some(m.as_str()) => {
                if self.text_shared(id, v.id) {
                    let new = lang.add(m)?;
                    set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, new));
                } else {
                    lang.set(id, m)?;
                }
                done.push(format!("mensaje «{m}»"));
            }
            (None, Some(m)) if !m.is_empty() => {
                let id = lang.add(m)?;
                set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, id));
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
                done.push("desactivada".into());
            }
            props.retain(|p| p.id != prop::ALARM);
        }
        if let Some(at) = alarm_type {
            if at == NumericAlarmType::Limit {
                props.retain(|p| p.id != prop::ALARM_TYPE);
            } else {
                set(&mut props, Prop::u32_value(prop::ALARM_TYPE, 0x0A, at.code()));
            }
            done.push(format!("tipo {}", at.as_vijeo_str()));
        }
        if let Some(d) = a.deadband {
            if is_real || d != 0.0 {
                set(&mut props, enc_num(prop::ALARM_DEADBAND, d));
            } else {
                props.retain(|p| p.id != prop::ALARM_DEADBAND);
            }
            done.push(format!("deadband {d}"));
        }
        if let Some(t) = a.target {
            if is_real || t != 0.0 {
                set(&mut props, enc_num(prop::ALARM_TARGET, t));
            } else {
                props.retain(|p| p.id != prop::ALARM_TARGET);
            }
            done.push(format!("target {t}"));
        }
        for (label, opt, flag_id, val_id) in [
            ("LoLo", a.lolo, prop::ALARM_LOLO_ENABLED, prop::ALARM_LOLO),
            ("Lo", a.lo, prop::ALARM_LO_ENABLED, prop::ALARM_LO),
            ("Hi", a.hi, prop::ALARM_HI_ENABLED, prop::ALARM_HI),
            ("HiHi", a.hihi, prop::ALARM_HIHI_ENABLED, prop::ALARM_HIHI),
            ("Minor", a.minor, prop::ALARM_MINOR_ENABLED, prop::ALARM_MINOR),
            ("Major", a.major, prop::ALARM_MAJOR_ENABLED, prop::ALARM_MAJOR),
        ] {
            match opt {
                Some(Some(val)) => {
                    set(&mut props, Prop::byte_value(flag_id, 1));
                    set(&mut props, enc_num(val_id, val));
                    done.push(format!("{label}={val}"));
                }
                Some(None) => {
                    props.retain(|p| p.id != flag_id);
                    if is_real {
                        set(&mut props, Prop::double_value(val_id, 0.0));
                    } else {
                        props.retain(|p| p.id != val_id);
                    }
                    done.push(format!("{label} desactivado"));
                }
                None => {}
            }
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

    /// Quita la alarma de una variable BOOL o numérica (y su mensaje de la tabla de textos, si nadie más lo usa).
    pub fn delete_alarm(&mut self, name: &str, lang: &mut crate::langdb::LangTable) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»{}", name.trim(), self.var_hint(name)))?;
        if !has_alarm_props(&v.props) {
            return Err(format!("«{}» no tiene alarma", v.name));
        }
        let ty = self.data_type_name(get(&v.props, prop::TYPE).and_then(Prop::int));
        if ty != "BOOL" && !is_numeric_type(&ty) {
            return Err(format!("«{}» es {ty}: no admite alarmas", v.name));
        }
        let text = get(&v.props, prop::ALARM_MESSAGE).and_then(Prop::int).filter(|&id| id != u32::MAX && lang.has(id) && !self.text_shared(id, v.id));
        let mut props = v.props.clone();
        props.retain(|p| !ALARM_PROPS.contains(&p.id));
        if let Some(id) = text {
            lang.remove(id)?;
        }
        self.messages = lang.texts();
        self.replace_var_props(v.id, props)?;
        self.reindex()
    }

    /// Borra una variable de primer nivel (con sus elementos, si es una instancia de estructura).
    pub fn delete_variable(&mut self, name: &str) -> Result<(), String> {
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{name}» (los elementos se borran con su instancia){}", self.var_hint(name)))?;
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
        let v = self.find_var(name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»{}", name.trim(), self.var_hint(name)))?;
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

    /// Registra un grupo de alarmas nuevo en `NameServer` (en el nodo con `group == ns_group_id`,
    /// leído de `Alarms/AlarmUnitManager` en offset `0x04`) y en `TagDatabase` bloque `4010`
    /// sección `0x4D`. Devuelve `(tagdb_group_id, ns_name_id)`.
    ///
    /// Para crear un grupo de alarmas completo en un `.vdz`/`.SwxCF` (actualizando también
    /// `LangManagerData`, `AlarmUnitManager` y `AlarmUnits`), usar [`super::add_alarm_group`] o
    /// [`super::add_alarm_group_on_db`].
    pub fn add_alarm_group_entry(&mut self, ns_group_id: u32, name: &str) -> Result<(u32, u32), String> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("None") || name.chars().any(char::is_control) {
            return Err(format!("nombre de grupo de alarmas no válido: «{name}»"));
        }
        if self.groups.get("alarm").is_some_and(|m| m.values().any(|n| n.eq_ignore_ascii_case(name))) {
            return Err(format!("ya existe un grupo de alarmas «{name}»"));
        }
        let ns_node = self
            .names
            .node_of_group(ns_group_id)
            .ok_or_else(|| format!("no se encontró el nodo de grupos de alarmas (group={ns_group_id}) en NameServer"))?;
        if self.taken(ns_node, name) {
            return Err(format!("ya existe «{name}» en el nodo de alarmas de NameServer"));
        }
        self.batch(|db| {
            let k = db.active;
            let g0 = *find_all(&db.b, &class_header(CLS_GROUPS)).get(k).ok_or("no se encontró el bloque 4010")?;
            let g1 = *find_all(&db.b, &class_header(CLS_FOLDERS)).get(k).ok_or("no se encontró el bloque 4011")?;
            if g1 <= g0 + 16 {
                return Err("bloque 4010/4011 inválido".into());
            }
            let next_id_stored = u32_at(&db.b, g0 + 8).ok_or("cabecera 4010 truncada")?;
            let n_sections = u32_at(&db.b, g0 + 12).ok_or("cabecera 4010 truncada")?;
            let mut p = g0 + 16;
            let mut max_id = next_id_stored;
            let mut target_sec: Option<(usize, u32, usize)> = None;
            for _ in 0..n_sections {
                let kind = u32_at(&db.b, p).ok_or("sección 4010 truncada")?;
                let count = u32_at(&db.b, p + 4).ok_or("sección 4010 truncada")?;
                let count_at = p + 4;
                p += 8;
                for _ in 0..count {
                    let id = u32_at(&db.b, p).ok_or("entrada 4010 truncada")?;
                    max_id = max_id.max(id);
                    let chars = u32_at(&db.b, p + 8).ok_or("entrada 4010 truncada")? as usize;
                    p += 12 + 2 * chars;
                    if p > g1 {
                        return Err("entrada 4010 fuera de límites".into());
                    }
                }
                if kind == prop::ALARM_GROUP {
                    target_sec = Some((count_at, count, p));
                }
            }
            let (count_at, count, insert_at) = target_sec.ok_or("no se encontró la sección de grupos de alarmas (0x4D) en 4010")?;
            let new_group_id = max_id + 1;
            let new_name_id = db.new_name_id();
            let mut entry = Vec::with_capacity(12 + name.len() * 2);
            entry.extend_from_slice(&new_group_id.to_le_bytes());
            entry.extend_from_slice(&new_name_id.to_le_bytes());
            entry.extend_from_slice(&(name.encode_utf16().count() as u32).to_le_bytes());
            entry.extend_from_slice(&utf16_bytes(name));
            let delta = entry.len() as isize;
            splice(&mut db.b, insert_at, insert_at, &entry);
            put_u32(&mut db.b, count_at, count + 1);
            put_u32(&mut db.b, g0 + 8, new_group_id);
            db.shift_b(insert_at, delta);
            db.ns_add_entry(ns_node, new_name_id, name)?;
            db.groups.entry("alarm").or_default().insert(new_group_id, name.to_owned());
            db.reindex()?;
            Ok((new_group_id, new_name_id))
        })
    }

    /// Añade un grupo de escaneo al bloque `4010` (sección `0x4F`) del target activo, enlazado al
    /// `ns_scan_group_id` ya registrado en `NameServer` (p. ej. por `swx::add_equipment_offline`).
    /// Devuelve el `id` asignado en `TagDatabase`.
    pub fn add_scan_group(&mut self, ns_scan_group_id: u32, name: &str) -> Result<u32, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(format!("nombre de grupo de escaneo no válido: «{name}»"));
        }
        if self.groups.get("scan").is_some_and(|m| m.values().any(|n| n.eq_ignore_ascii_case(name))) {
            return Err(format!("ya existe un grupo de escaneo «{name}»"));
        }
        let k = self.active;
        let g0 = *find_all(&self.b, &class_header(CLS_GROUPS)).get(k).ok_or("no se encontró el bloque 4010")?;
        let g1 = *find_all(&self.b, &class_header(CLS_FOLDERS)).get(k).ok_or("no se encontró el bloque 4011")?;
        if g1 <= g0 + 16 {
            return Err("bloque 4010/4011 inválido".into());
        }
        let next_id_stored = u32_at(&self.b, g0 + 8).ok_or("cabecera 4010 truncada")?;
        let n_sections = u32_at(&self.b, g0 + 12).ok_or("cabecera 4010 truncada")?;
        let mut p = g0 + 16;
        let mut max_id = next_id_stored;
        let mut target_sec: Option<(usize, u32, usize)> = None;
        for _ in 0..n_sections {
            let kind = u32_at(&self.b, p).ok_or("sección 4010 truncada")?;
            let count = u32_at(&self.b, p + 4).ok_or("sección 4010 truncada")?;
            let count_at = p + 4;
            p += 8;
            for _ in 0..count {
                let id = u32_at(&self.b, p).ok_or("entrada 4010 truncada")?;
                max_id = max_id.max(id);
                let chars = u32_at(&self.b, p + 8).ok_or("entrada 4010 truncada")? as usize;
                p += 12 + 2 * chars;
                if p > g1 {
                    return Err("entrada 4010 fuera de límites".into());
                }
            }
            if kind == prop::SCAN_GROUP {
                target_sec = Some((count_at, count, p));
            }
        }
        let (count_at, count, insert_at) = target_sec.ok_or("no se encontró la sección de grupos de escaneo (0x4F) en 4010")?;
        let new_id = max_id + 1;
        let mut entry = Vec::with_capacity(12 + name.len() * 2);
        entry.extend_from_slice(&new_id.to_le_bytes());
        entry.extend_from_slice(&ns_scan_group_id.to_le_bytes());
        entry.extend_from_slice(&(name.encode_utf16().count() as u32).to_le_bytes());
        entry.extend_from_slice(&utf16_bytes(name));
        let delta = entry.len() as isize;
        splice(&mut self.b, insert_at, insert_at, &entry);
        put_u32(&mut self.b, count_at, count + 1);
        put_u32(&mut self.b, g0 + 8, new_id);
        self.shift_b(insert_at, delta);
        self.groups.entry("scan").or_default().insert(new_id, name.to_owned());
        self.reindex()?;
        Ok(new_id)
    }

    /// Clona una variable simple existente (`src_name`) con nombre `new_name` (creando carpetas si hacen falta),
    /// preservando todas sus propiedades (tipo, dirección, sharing, escalado, alarma, etc.) y sustituyendo
    /// opcionalmente el grupo de escaneo, el grupo de alarma y/o el mensaje de alarma en `LangTable`.
    /// Devuelve el nuevo OID (`var.id`) asignado en `TagDatabase`.
    pub fn clone_variable(
        &mut self,
        src_name: &str,
        new_name: &str,
        scan_group: Option<&str>,
        alarm_group: Option<&str>,
        alarm_message: Option<&str>,
        lang: Option<&mut crate::langdb::LangTable>,
    ) -> Result<u32, String> {
        let new_name = new_name.trim();
        let src = self.find_var(src_name.trim()).cloned().ok_or_else(|| format!("no hay ninguna variable «{}»{}", src_name.trim(), self.var_hint(src_name)))?;
        if src.system {
            return Err(format!("«{}» es una variable del sistema", src.name));
        }
        if !self.elements(&src).is_empty() || get(&src.props, prop::INDIRECT).is_some() {
            return Err(format!("«{}» es una estructura o referencia indirecta: no se clona con clone_variable", src.name));
        }
        if self.find_var(new_name).is_some() || self.find_folder(new_name).is_some() {
            return Err(format!("ya existe «{new_name}»"));
        }
        let (folder_path, short) = match new_name.rsplit_once('.') {
            Some((p, s)) => (Some(p), s),
            None => (None, new_name),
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
            return Err(format!("ya existe «{new_name}»"));
        }
        let mut props = src.props.clone();
        let name_id = self.new_name_id();
        set(&mut props, Prop::u32_value(prop::NAME, 0x10, name_id));
        if folder != 0 {
            set(&mut props, Prop::u32_value(prop::PARENT, 0x15, folder));
        } else {
            props.retain(|p| p.id != prop::PARENT);
        }
        if let Some(sg) = scan_group {
            let sg_id = self.group_id("scan", sg)?;
            set(&mut props, Prop::u32_value(prop::SCAN_GROUP, 0x14, sg_id));
        }
        if let Some(ag) = alarm_group {
            if ag.trim().is_empty() || ag.eq_ignore_ascii_case("None") {
                props.retain(|p| p.id != prop::ALARM_GROUP);
            } else {
                let ag_id = self.group_id("alarm", ag)?;
                set(&mut props, Prop::u32_value(prop::ALARM_GROUP, 0x14, ag_id));
            }
        }
        if let Some(msg) = alarm_message {
            let lt = lang.ok_or("se indicó alarm_message pero no LangTable")?;
            let msg_id = lt.add(msg)?;
            set(&mut props, Prop::u32_value(prop::ALARM_MESSAGE, 6, msg_id));
            self.messages.insert(msg_id, msg.to_owned());
        }
        let id = u32_at(&self.b, self.next_id_at).unwrap_or_default();
        let enc_props = encode_props(&props);
        let mut rec = id.to_le_bytes().to_vec();
        rec.extend(class_header(CLS_VAR));
        let props_len = enc_props.len();
        rec.extend(enc_props);
        rec.extend([0u8; 8]);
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
        self.reindex()?;
        Ok(id)
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use crate::swx;
    use std::path::Path;

    fn corpus_vdz(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus")
            .join(name)
    }

    fn load_db_and_lang() -> Option<(TagDb, crate::langdb::LangTable)> {
        let p = corpus_vdz("McpAlarmas.vdz");
        if !p.is_file() {
            return None;
        }
        let mut cfb = swx::open_vdz(&p).ok()?;
        let t = swx::stream(&mut cfb, "/Services/TagDatabase")?;
        let ns = swx::stream(&mut cfb, "/Services/NameServer")?;
        let db = TagDb::parse(t, ns).ok()?;
        let lang_path = swx::all_streams(&mut cfb)
            .into_iter()
            .find(|(k, _)| k.ends_with("LangManagerData"))
            .map(|(_, b)| b)?;
        let lang = crate::langdb::LangTable::parse(lang_path).ok()?;
        Some((db, lang))
    }

    #[test]
    fn add_and_rename_reject_reserved_words_and_invalid_names() {
        let Some((mut db, _)) = load_db_and_lang() else { return };
        let s = Settings::default();
        assert!(db.add_variable("while", "INT", &s).is_err());
        assert!(db.add_variable("Area.HMI", "INT", &s).is_err());
        assert!(db.add_variable("123Bad", "INT", &s).is_err());
        assert!(db.add_folder("int").is_err());
        assert!(db.add_folder("Bad-Folder").is_err());

        db.add_variable("GuardOk_01", "INT", &s).unwrap();
        assert!(db.rename_variable("GuardOk_01", "class").is_err());
        assert!(db.rename_variable("GuardOk_01", "9Bad").is_err());
        assert!(db.rename_variable("GuardOk_01", "GuardOk_02").is_ok());

        db.add_folder("GuardFolderA").unwrap();
        assert!(db.rename_folder("GuardFolderA", "void").is_err());
        assert!(db.rename_folder("GuardFolderA", "GuardFolderB").is_ok());
    }

    #[test]
    fn numeric_alarm_enforces_strict_lolo_lo_hi_hihi_ordering() {
        let Some((mut db, mut lang)) = load_db_and_lang() else { return };
        let s = Settings::default();
        db.add_variable("AlarmLimTest", "INT", &s).unwrap();

        // Equal limits (lo == hi) must be rejected
        let eq_alarm = NumericAlarmSettings {
            lo: Some(Some(50.0)),
            hi: Some(Some(50.0)),
            ..Default::default()
        };
        let err = db.set_numeric_alarm("AlarmLimTest", &eq_alarm, &mut lang).unwrap_err();
        assert!(err.contains("lolo < lo < hi < hihi"), "unexpected error: {err}");

        // Inverted limits (lolo > lo) must be rejected
        let inv_alarm = NumericAlarmSettings {
            lolo: Some(Some(20.0)),
            lo: Some(Some(10.0)),
            ..Default::default()
        };
        assert!(db.set_numeric_alarm("AlarmLimTest", &inv_alarm, &mut lang).is_err());

        // Strictly ordered limits must succeed
        let ok_alarm = NumericAlarmSettings {
            lolo: Some(Some(10.0)),
            lo: Some(Some(20.0)),
            hi: Some(Some(80.0)),
            hihi: Some(Some(90.0)),
            ..Default::default()
        };
        assert!(db.set_numeric_alarm("AlarmLimTest", &ok_alarm, &mut lang).is_ok());
    }
}
