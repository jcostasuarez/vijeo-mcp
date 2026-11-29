use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ProjectId;

/// Distingue campo omitido (`None`) de `null` explícito (`Some(None)`) y valor (`Some(Some(v))`).
fn double_option<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Deserialize::deserialize(d).map(Some)
}

/// Texto que en el JSON puede venir como cadena o como número (`"initial_value": 5`).
fn string_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s),
        Some(serde_json::Value::Bool(b)) => Some(if b { "1" } else { "0" }.to_owned()),
        Some(v) => Some(v.to_string()),
    })
}

/// Rango de entrada (`0x14` activo, `0x15` min f64, `0x16` max f64) de una variable numérica.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InputRangeSpec {
    pub enabled: bool,
    pub min: f64,
    pub max: f64,
}

/// Escalado de datos (`0x36` activo, `0x37`..`0x3A` f64) de una variable numérica externa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DataScalingSpec {
    pub enabled: bool,
    pub raw_min: f64,
    pub raw_max: f64,
    pub scaled_min: f64,
    pub scaled_max: f64,
}

/// Miembro de un tipo de datos estructurado (UDT) en `vdz_variable_edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DataTypeMemberSpec {
    pub name: String,
    pub data_type: String,
    /// Bytes de un miembro `STRING` (por defecto 20).
    #[serde(default)]
    pub string_bytes: Option<u32>,
}

/// Ajustes de una variable en `vdz_variable_edit`. Lo que falta no se toca; un texto vacío lo quita.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct VariableSettings {
    /// `Internal` o `External`.
    #[serde(default)]
    pub source: Option<String>,
    /// Grupo de escaneo (variables External; si el proyecto tiene uno solo, ése).
    #[serde(default)]
    pub scan_group: Option<String>,
    /// Dirección del equipo (`%MW10`, `%M3`…; variables External y elementos de estructura).
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Valor inicial (variables Internal): número, `0`/`1` en BOOL, texto en STRING.
    #[serde(default, deserialize_with = "string_or_number")]
    #[schemars(with = "Option<String>")]
    pub initial_value: Option<String>,
    /// Grupo de registro (data logging).
    #[serde(default)]
    pub logging_group: Option<String>,
    /// Bytes de una STRING (por defecto 20 al crearla).
    #[serde(default)]
    pub string_bytes: Option<u32>,
    /// Alarma de la variable (BOOL o numérica `INT`/`UINT`/`DINT`/`UDINT`/`Integer`/`REAL`): la crea o cambia lo que
    /// se indique. Se quita con `delete_alarm`.
    #[serde(default)]
    pub alarm: Option<AlarmSettings>,
    /// Compartir la variable: `"None"` o `"Read Only"`.
    #[serde(default)]
    pub sharing: Option<String>,
    /// Retentiva (sólo variables Internal).
    #[serde(default)]
    pub retentive: Option<bool>,
    /// Rango de entrada (sólo variables numéricas).
    #[serde(default)]
    pub input_range: Option<InputRangeSpec>,
    /// Escalado de datos (sólo variables numéricas External).
    #[serde(default)]
    pub data_scaling: Option<DataScalingSpec>,
}

/// Alarma de una variable (BOOL o numérica) en `vdz_variable_edit`. Lo que falta no se toca.
/// En BOOL: al crearla, activa, `When High`, severidad 1 y sin grupo (`message` obligatorio).
/// En numéricas (`INT`/`UINT`/`DINT`/`UDINT`/`Integer`/`REAL`): soporta límites (`lolo`/`lo`/`hi`/`hihi`) o desviación
/// (`target`/`minor`/`major`) con `deadband`; pasar `null` en un límite lo desactiva.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct AlarmSettings {
    /// Activa o desactivada (desactivada conserva el mensaje y lo demás, como en Vijeo).
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Mensaje (una línea, como mucho 160 caracteres). Obligatorio al crearla en BOOL; opcional en numéricas.
    #[serde(default)]
    pub message: Option<String>,
    /// Sólo BOOL: `when high` o `when low`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Severidad, de 1 (máxima) a 999.
    #[serde(default)]
    pub severity: Option<u32>,
    /// Grupo de alarmas del target (`None` o vacío = sin grupo).
    #[serde(default)]
    pub group: Option<String>,
    /// Sólo numéricas: `"Limit Alarms"` (`"limit"`), `"Deviation (Percent)"` (`"deviation_percent"`) o `"Deviation (Fixed)"` (`"deviation_fixed"`).
    #[serde(default)]
    pub alarm_type: Option<String>,
    /// Sólo numéricas: banda muerta (>= 0).
    #[serde(default)]
    pub deadband: Option<f64>,
    /// Sólo numéricas (Limit): umbral LoLo (`null` desactiva el límite).
    #[serde(default, deserialize_with = "double_option")]
    pub lolo: Option<Option<f64>>,
    /// Sólo numéricas (Limit): umbral Lo (`null` desactiva el límite).
    #[serde(default, deserialize_with = "double_option")]
    pub lo: Option<Option<f64>>,
    /// Sólo numéricas (Limit): umbral Hi (`null` desactiva el límite).
    #[serde(default, deserialize_with = "double_option")]
    pub hi: Option<Option<f64>>,
    /// Sólo numéricas (Limit): umbral HiHi (`null` desactiva el límite).
    #[serde(default, deserialize_with = "double_option")]
    pub hihi: Option<Option<f64>>,
    /// Sólo numéricas (Deviation): valor objetivo.
    #[serde(default)]
    pub target: Option<f64>,
    /// Sólo numéricas (Deviation): desviación menor (`null` desactiva).
    #[serde(default, deserialize_with = "double_option")]
    pub minor: Option<Option<f64>>,
    /// Sólo numéricas (Deviation): desviación mayor (`null` desactiva).
    #[serde(default, deserialize_with = "double_option")]
    pub major: Option<Option<f64>>,
}

/// Una operación de `vdz_variable_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum VariableEdit {
    /// Crea una variable `Carpeta.Nombre` (las carpetas que falten se crean). Tipos: BOOL, INT, UINT, DINT, UDINT,
    /// Integer, REAL, STRING.
    Add {
        name: String,
        data_type: String,
        #[serde(flatten)]
        settings: VariableSettings,
    },
    /// Cambia los ajustes de una variable o de un elemento de estructura (`Instancia.Miembro`: address, description,
    /// initial_value).
    Set {
        name: String,
        #[serde(flatten)]
        settings: VariableSettings,
    },
    /// Borra una variable (una instancia de estructura, con sus elementos). Se niega si pantallas, scripts u otras
    /// partes del proyecto la nombran, salvo con `force`.
    Delete {
        name: String,
        #[serde(default)]
        force: bool,
    },
    /// Cambia el nombre de una variable (`Carpeta.Viejo`) dentro de su carpeta (`new_name`: sólo el nombre) y lo cambia
    /// también donde se usa: pantallas, acciones, alarmas, scripts. Se niega si no puede dejar todos los usos con el
    /// nombre nuevo (p. ej. si es el parámetro de una referencia indirecta).
    Rename { name: String, new_name: String },
    /// Cambia el nombre de una carpeta (`A.Vieja`) dentro de su carpeta padre (`new_name`: sólo el nombre) y el de todo lo
    /// que contiene, también donde se usa, con las mismas comprobaciones que `rename`.
    RenameFolder { path: String, new_name: String },
    /// Mueve una variable (`A.Var`) a la carpeta `to` (`B.C`; vacío = la raíz; las que falten se crean), con el mismo
    /// nombre, y la cambia también donde se usa, con las mismas comprobaciones que `rename`.
    Move { name: String, to: String },
    /// Mueve una carpeta (`A.Sub`), con todo lo que contiene, dentro de la carpeta `to` (vacío = la raíz; las que falten se
    /// crean), con el mismo nombre, y lo cambia también donde se usa, con las mismas comprobaciones que `rename_folder`.
    MoveFolder { path: String, to: String },
    /// Quita la alarma de una variable BOOL o numérica (y su mensaje de la tabla de textos si no está compartido).
    DeleteAlarm { name: String },
    /// Crea una carpeta (`A.B`, con las que falten).
    AddFolder { path: String },
    /// Borra una carpeta vacía.
    DeleteFolder { path: String },
    /// Crea un tipo de datos estructurado (UDT) con sus miembros.
    AddDataType { name: String, members: Vec<DataTypeMemberSpec> },
    /// Crea una instancia de un tipo de datos estructurado existente.
    AddStructureVariable {
        name: String,
        data_type: String,
        #[serde(flatten)]
        settings: VariableSettings,
        #[serde(default)]
        member_settings: std::collections::BTreeMap<String, VariableSettings>,
    },
    /// Crea una variable indirecta (plantilla con `%s` y variable parámetro).
    AddIndirect {
        name: String,
        data_type: String,
        template: String,
        param_var: String,
        #[serde(default)]
        description: Option<String>,
    },
    /// Cambia la plantilla (`%s`) de una variable indirecta existente.
    SetIndirectTemplate { name: String, template: String },
    /// Renombra un grupo de alarmas existente.
    RenameAlarmGroup { old_name: String, new_name: String },
    /// Crea un grupo de alarmas nuevo en `TagDatabase`, `NameServer`, `LangManagerData`,
    /// `Alarms/AlarmUnitManager` y `Alarms/AlarmUnits`.
    AddAlarmGroup { name: String },
    /// Clona una variable simple existente (`source`) con nombre `name` (creando carpetas si hacen falta),
    /// preservando todas sus propiedades y sustituyendo opcionalmente `scan_group`, `alarm_group`, `description`
    /// y/o `alarm_message`.
    Clone {
        source: String,
        name: String,
        #[serde(default)]
        scan_group: Option<String>,
        #[serde(default)]
        alarm_group: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        alarm_message: Option<String>,
    },
}

/// Petición de `vdz_variable_edit`: variables y carpetas cambiadas directamente en un `.vdz`, sin Vijeo.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariablesEditRequest {
    /// `.vdz` de origen.
    pub path: PathBuf,
    /// Target cuyas variables se cambian (cada target tiene las suyas); hace falta si el proyecto tiene varios.
    #[serde(default)]
    pub target: Option<String>,
    /// Dónde escribir el resultado (por defecto, sobre `path`).
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    /// Reemplazar `save_as` si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    /// Sólo comprobar y decir qué cambiaría.
    #[serde(default)]
    pub dry_run: bool,
    /// Si es `true`, valida offline antes y después de escribir y devuelve `validation_diff`.
    #[serde(default)]
    pub validate: Option<bool>,
    /// Se aplican en orden; si una falla no se escribe nada.
    pub edits: Vec<VariableEdit>,
}

/// Resultado de `vdz_variable_edit`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariablesEditResult {
    pub path: PathBuf,
    pub written: bool,
    /// Qué se hizo, una línea por operación.
    pub changes: Vec<String>,
    /// Las variables creadas o cambiadas como quedan (releídas del fichero escrito).
    pub variables: Vec<VariableInfo>,
    /// Delta de diagnósticos offline (`before` vs `after`) cuando `validate: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_diff: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Dónde se usa una variable.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CrossReference {
    pub target: String,
    pub variable: String,
    /// Sitios donde aparece: `Panel «Start» › Switch «Switch1»`, `Window «Pop» › Panel «Panel1» › DataDisplay «D1»`,
    /// `Actions`, `Alarms`, `Variables › Variable «V» › Parameter` (referencia indirecta), `… › Alarm (n)`.
    pub references: Vec<String>,
}

/// Enlace a una variable (`{T,2:1.<id>,Nombre}`) cuyo id ya no está en la base de variables.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BrokenLink {
    pub target: String,
    pub location: String,
    /// Nombre que guarda el enlace (el que tenía la variable).
    pub name: String,
    pub id: u32,
}

/// Uso de las variables de un proyecto, leído del `.vdz`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableUsage {
    /// Todas las variables, también las que no se usan (con `references` vacío).
    pub references: Vec<CrossReference>,
    pub broken: Vec<BrokenLink>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableInfo {
    pub target: String,
    pub name: String,
    pub data_type: String,
    /// `Internal` / `External`.
    pub source: String,
    pub address: Option<String>,
    pub description: Option<String>,
    /// Columnas adicionales del informe que no tienen campo propio.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extra: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableLookup {
    pub name: String,
    pub exists: bool,
    pub data_type: Option<String>,
}

/// Codificación del CSV de variables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CsvEncoding {
    /// Página de códigos OEM del sistema, como el «ANSI CSV» que exporta Vijeo (437 o 850 en Windows en español).
    #[default]
    Oem,
    /// UTF-16 LE con BOM («Unicode CSV»).
    Unicode,
}

/// Una variable del CSV de `variables_generate_csv`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableSpec {
    /// Nombre completo; las carpetas van con puntos (`Carpeta.Sub.Variable`). Letras, dígitos y `_`.
    pub name: String,
    /// BOOL, INT, UINT, DINT, UDINT, Integer, REAL o STRING.
    pub data_type: String,
    /// Internal o External. Por defecto External si hay `address`, si no Internal.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Valor inicial (sólo Internal): número, On/Off en BOOL o texto en STRING.
    #[serde(default)]
    pub initial_value: Option<String>,
    /// Bytes de un STRING: par, de 2 a 100 (por defecto 20).
    #[serde(default)]
    pub string_length: Option<u32>,
    /// Grupo de escaneo del equipo (si el equipo no tiene grupos, el nombre del equipo). Sólo External.
    #[serde(default)]
    pub scan_group: Option<String>,
    /// Dirección en el equipo (`%MW610`). Sólo External.
    #[serde(default)]
    pub address: Option<String>,
    /// Bit dentro de la palabra (`X3`), para BOOL sobre una palabra.
    #[serde(default)]
    pub bit: Option<String>,
    /// Con signo (2sComplement) o sin signo (Unsigned). Por defecto INT y DINT con signo; UINT, UDINT e Integer sin signo.
    #[serde(default)]
    pub signed: Option<bool>,
    /// 16 o 32 bits. Por defecto 16 en INT, UINT e Integer y 32 en DINT y UDINT.
    #[serde(default)]
    pub data_length: Option<u32>,
    /// Compartir la variable: None (por defecto) o Read Only.
    #[serde(default)]
    pub sharing: Option<String>,
    /// Conservar el valor al apagar (sólo Internal).
    #[serde(default)]
    pub retentive: bool,
    /// Alarma de la variable (sólo BOOL).
    #[serde(default)]
    pub alarm: Option<VariableAlarmSpec>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableAlarmSpec {
    /// Mensaje (como mucho 160 caracteres).
    pub message: String,
    /// `when high` (por defecto) o `when low`.
    #[serde(default)]
    pub trigger: Option<String>,
    /// Grupo de alarmas (por defecto None).
    #[serde(default)]
    pub group: Option<String>,
    /// Prioridad de 1 (máxima) a 999. Por defecto 1.
    #[serde(default)]
    pub severity: Option<u32>,
}

/// Petición de `variables_generate_csv`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableCsvRequest {
    /// Ruta absoluta del `.csv` que se escribe.
    pub path: PathBuf,
    /// Reemplazar el fichero si ya existe.
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub encoding: CsvEncoding,
    /// Idioma de los mensajes de alarma (columna `<idioma> ID`): el nombre del primer idioma del proyecto
    /// (`Español`). Con `project` se toma del proyecto; si no, `Idioma1`.
    #[serde(default)]
    pub language: Option<String>,
    /// Proyecto abierto contra el que se comprueban los nombres, los grupos de escaneo y el idioma.
    #[serde(default)]
    pub project: Option<ProjectId>,
    /// Target del proyecto (puede faltar si sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    pub variables: Vec<VariableSpec>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableCsvResult {
    pub path: PathBuf,
    pub variables: usize,
    pub folders: usize,
    pub encoding: CsvEncoding,
    pub language: String,
    /// Lo que conviene revisar antes de importar (variables que ya existen, grupos de escaneo desconocidos…).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Petición de `variables_import`: un CSV ya escrito (`csv`) o las variables para generarlo (`variables`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VariableImportRequest {
    /// Proyecto abierto.
    pub project: ProjectId,
    /// Target (puede faltar si el proyecto sólo tiene uno).
    #[serde(default)]
    pub target: Option<String>,
    /// Ruta absoluta de un CSV de variables (Export Variables de Vijeo o variables_generate_csv), delimitado por comas.
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// Variables a importar (como en variables_generate_csv): se genera el CSV y se importa. Excluye `csv`.
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    /// Con `variables`: idioma de los mensajes de alarma (por defecto, el primero del proyecto).
    #[serde(default)]
    pub language: Option<String>,
    /// Reemplazar las variables que ya existen («Overwrite existing variables»). Si no, se conservan las del proyecto.
    #[serde(default)]
    pub replace_existing: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VariableImportResult {
    pub target: String,
    /// CSV importado (con `variables`, el generado en la carpeta de trabajo, que se borra al cerrar el proyecto).
    pub csv: PathBuf,
    /// Variables que Vijeo dice haber importado (`N variables were imported.`).
    pub imported: Option<usize>,
    /// Lo que escribió Vijeo en la ventana de salida.
    pub feedback: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Conversión de `DataConverter.exe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataConvertMode {
    /// Recetas (`.rcp`) y registros de datos (`.dat`) a `.csv` (o `.txt` con otro delimitador).
    ToCsv,
    /// `.rcp` a CSV simplificado (`-csr`).
    RcpToSimpleCsv,
    /// `.rcp` al CSV común del runtime (`-crf`).
    RcpToRuntimeCsv,
    /// CSV/TXT simplificado a `.rcp`, validado contra las recetas de `recipe_dir` (`-ccr`).
    CsvToRcp,
    /// CSV común del runtime a `.rcp` (`-cfr`).
    RuntimeCsvToRcp,
}

/// Formato de fecha de las marcas de tiempo de los `.dat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataDateFormat {
    /// MM/DD/YY (`-ct`).
    MmDdYy,
    /// YY/MM/DD (`-ct0`).
    YyMmDd,
    /// DD/MM/YY (`-ct1`).
    DdMmYy,
    /// YYYY/MM/DD (`-ct3`).
    YyyyMmDd,
    /// DD/MM/YYYY (`-ct4`).
    DdMmYyyy,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DataConvertRequest {
    /// Fichero o carpeta de entrada (ruta absoluta).
    pub input: PathBuf,
    /// Carpeta de salida (ruta absoluta; se crea si no existe). El nombre de cada fichero es el de su origen.
    pub output: PathBuf,
    pub mode: DataConvertMode,
    /// Carpeta con las recetas `.rcp` descargadas del HMI contra las que se valida el CSV (`-rp`); obligatoria
    /// en `csv_to_rcp` y distinta de `output`.
    #[serde(default)]
    pub recipe_dir: Option<PathBuf>,
    /// Incluir subcarpetas de `input` (`-s`).
    #[serde(default)]
    pub subfolders: bool,
    /// Con `subfolders`, repetir la estructura de carpetas en la salida (`-b`).
    #[serde(default)]
    pub keep_structure: bool,
    /// Sobrescribir los ficheros que ya existan en la salida (`-cw`).
    #[serde(default)]
    pub overwrite: bool,
    /// Añadir cabeceras (Time stamp, Data, Quality) a los `.dat` convertidos (`-ch`).
    #[serde(default)]
    pub headers: bool,
    /// Convertir las marcas de tiempo de los `.dat` a fecha.
    #[serde(default)]
    pub date_format: Option<DataDateFormat>,
    /// Delimitador de campos: un carácter (no `|`) o `tab`. Con uno distinto de la coma la salida es `.txt`.
    #[serde(default)]
    pub delimiter: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DataConvertResult {
    /// `DataConverter` terminó con 0 y no se quejó de ningún fichero (con un fichero no válido también
    /// devuelve 0 y deja un CSV vacío).
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// Líneas de la salida que dicen que un fichero no se pudo convertir (`<fichero>:  Not a valid DAT file`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// Ficheros de la carpeta de salida nuevos o modificados.
    pub output_files: Vec<PathBuf>,
    /// Lo que escribió DataConverter (con `-v`, el progreso).
    pub log: Vec<String>,
    pub duration_ms: u64,
}

// ---------------------------------------------------------------- importación CSV offline de variables (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzVariablesImportRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// Ruta absoluta de un CSV de variables de Vijeo.
    #[serde(default)]
    pub csv: Option<PathBuf>,
    /// Contenido CSV en texto plano (alternativa a `csv` y `variables`).
    #[serde(default)]
    pub csv_text: Option<String>,
    /// Variables estructuradas (alternativa a `csv` y `csv_text`).
    #[serde(default)]
    pub variables: Option<Vec<VariableSpec>>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub replace_existing: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzVariablesImportResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub added: usize,
    pub updated: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    pub folders_created: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
