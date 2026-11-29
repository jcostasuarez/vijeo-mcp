use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{default_true, ProjectId};

/// Acción del informe de Vijeo (global o de panel).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ActionInfo {
    pub target: String,
    /// Número de la acción en el informe.
    pub index: Option<u32>,
    /// Disparador tal como lo escribe el informe (`Conditional - On Data Change, Var`).
    pub trigger: String,
    pub description: Option<String>,
    /// Condición de enclavamiento.
    pub interlock: Option<String>,
    /// Tipo de cuerpo (`Script`, …).
    pub kind: Option<String>,
    /// Código del script u operaciones, en texto plano.
    pub body: Option<String>,
}

/// Panel según el informe de paneles.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelReport {
    pub target: String,
    /// Grupo del informe: `Base Panels`, `Master Panels`…
    pub group: String,
    pub name: String,
    /// Ruta dentro del grupo (`Carpeta\Panel`).
    pub path: String,
    /// Ruta de `vdz_panel_list` (`BP:\...`), sólo en paneles base.
    pub panel_ref: Option<String>,
    pub actions: Vec<ActionInfo>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelRef {
    /// Ruta tal como la devuelve Vijeo: `BP:\Start`, `BP:\Carpeta\Panel`.
    pub path: String,
}

/// Pantalla de un target leída del `.vdz` (`vdz_panel_list`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScreenInfo {
    pub target: String,
    /// `Base Panels`, `Master Panels` o `Popup Windows`.
    pub group: String,
    /// Ruta dentro del grupo: `Carpeta\Panel`; en las ventanas emergentes, `Ventana\Panel`.
    pub path: String,
    pub name: String,
    /// PanelID: el número del Navigator (`21` de `21: RFID_1`) y el de «cambiar de panel». Los paneles de las ventanas
    /// emergentes empiezan en 10001 y los maestros en 1000001.
    pub number: u32,
    /// Ruta para project_goto y las herramientas de pantallas (`BP:\Carpeta\Panel`), sólo en los paneles base.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_ref: Option<String>,
    /// Ventana emergente que lo contiene y su WindowID (`1` de `1: ComErrorCodes`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_number: Option<u32>,
    /// Objetos de primer nivel (un grupo cuenta como uno).
    pub objects: usize,
}

/// Panel base o ventana emergente recién creados con `panel_create`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CreatedPanel {
    /// Ruta como en vdz_panel_list (`BP:\Motores`); en una ventana emergente, su nombre.
    pub path: String,
    pub name: String,
    /// PanelID que le dio Vijeo (el siguiente libre): el número de «cambiar de panel» y del Navigator (`5: Motores`). En una
    /// ventana emergente, su WindowID (`2: Avisos`).
    pub panel_id: u32,
}

/// Qué clase de pantalla es: un panel base o una ventana emergente (popup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    #[default]
    Base,
    Popup,
}

/// Pantalla renombrada con `panel_rename`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RenamedPanel {
    pub target: String,
    pub kind: PanelKind,
    /// Ruta anterior (`BP:\Carpeta\Panel`; en los popups, `Carpeta\Ventana`).
    pub old_path: String,
    /// Ruta nueva, en el mismo formato.
    pub path: String,
    pub name: String,
    /// PanelID (paneles base) o WindowID (popups) del Navigator, que no cambia: las acciones que la abren siguen valiendo.
    pub id: u32,
    pub notes: Vec<String>,
}

/// Pantalla borrada con `panel_delete`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DeletedPanel {
    pub target: String,
    pub kind: PanelKind,
    pub path: String,
    /// Referencias a la pantalla que quedaron sin destino (acciones de cambiar de panel o abrir el popup, panel
    /// inicial, seguridad…): `project_build` da el error 2010 «invalid selection» en cada una. Vacío si no había ninguna.
    pub dangling_references: Vec<String>,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- objetos de los paneles

/// Objeto de un panel (o de una pieza de la Toolchest), leído de su serialización binaria.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelObject {
    /// Ruta para referirse a él en panel_edit: nombres de los grupos que lo contienen y el suyo, separados por `/`
    /// (`GroupObject03/CmdFwdYellow`). Un nombre suelto vale si no se repite en el panel.
    pub path: String,
    pub name: String,
    /// Tipo de objeto (clase COM de Vijeo): `Switch`, `Text`, `RoundRect` (rectángulo), `Group` (grupo o smart object)…
    pub kind: String,
    /// Posición y tamaño en píxeles, absolutos en el panel (el XML da los hijos de un grupo relativos al grupo).
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Textos de los datos propios del objeto (etiquetas, nombre del idioma, fuentes…), sin las referencias a variables.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strings: Vec<String>,
    /// Variables a las que se refiere (nombre completo con carpetas).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<String>,
    /// Smart object (pieza «inteligente» de la Toolchest: fecha, hora, login…): id de la pieza (`SOItem` del XML).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smart_object: Option<String>,
    /// Propiedades del smart object (las que se cambian con `set_properties` de panel_edit).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<SmartProperty>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PanelObject>,
}

/// Propiedad de un smart object.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SmartProperty {
    /// Id de la propiedad (el `Property ID` del XML), el que se usa en `properties`.
    pub name: String,
    /// `variable`, `color`, `combo`, `bool`, `int`, `double`, `char`, `string`, `text`, `font`… Sólo se cambian
    /// variables, colores, combos, números, booleanos, caracteres y cadenas.
    pub kind: String,
    /// Nombre visible en el editor, si es distinto del id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Valor: la variable (vacío si no tiene), el color `RRGGBB`, el valor del combo…
    pub value: String,
    /// Combos: opciones `valor «etiqueta»` (se indica el valor o la etiqueta).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelObjectsResult {
    pub target: String,
    /// Ruta de vdz_panel_list (`BP:\...`).
    pub panel: String,
    /// Objetos contando los de dentro de los grupos.
    pub count: usize,
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Una operación de panel_edit. `object` es una ruta de panel_objects (`Grupo/Objeto`) o un nombre que no se repita.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PanelEditOp {
    /// Cambia el nombre del objeto. Vijeo no admite nombres repetidos en un panel.
    Rename { object: String, new_name: String },
    /// Desplaza el objeto (y sus hijos, si es un grupo) `dx`, `dy` píxeles.
    Move { object: String, dx: i32, dy: i32 },
    /// Lleva la esquina superior izquierda del objeto a `x`, `y` (con sus hijos).
    MoveTo { object: String, x: i32, y: i32 },
    /// Cambia el tamaño manteniendo la esquina superior izquierda. No vale para grupos.
    Resize { object: String, width: i32, height: i32 },
    /// Sustituye un texto completo del objeto (una etiqueta, el texto de un Text) por otro. `old` tiene que ser
    /// exactamente uno de los `strings` de panel_objects; los saltos de línea son `\n`.
    SetText { object: String, old: String, new: String },
    /// Sustituye `old` por `new` dentro de todas las cadenas del objeto (o de todo el panel sin `object`), incluidas
    /// las referencias a variables: así se cambia la variable de un objeto (`xCmdFwd` → `xCmdRev`). Vijeo vuelve a
    /// enlazar las variables por nombre al pegar.
    Replace {
        #[serde(default)]
        object: Option<String>,
        old: String,
        new: String,
    },
    /// Borra el objeto (con sus hijos, si es un grupo). No puede dejar un grupo vacío.
    Delete { object: String },
    /// Añade animaciones al objeto o sustituye las que ya tenga de la misma clase.
    Animate { object: String, animations: Vec<AnimationSpec> },
    /// Quita animaciones del objeto: las de `kinds` o, sin `kinds`, todas.
    RemoveAnimations {
        object: String,
        #[serde(default)]
        kinds: Vec<AnimationKind>,
    },
    /// Sustituye las acciones de un botón (Switch). Las listas que no se indican no cambian.
    SetActions {
        object: String,
        #[serde(default)]
        on_touch: Option<Vec<SwitchAction>>,
        #[serde(default)]
        on_release: Option<Vec<SwitchAction>>,
        #[serde(default)]
        while_pressed: Option<Vec<SwitchAction>>,
    },
    /// Cambia los colores de un objeto (`RRGGBB`; `none` = transparente). Según el tipo: Rectangle y Circle
    /// (`fill`, `line`), Line (`line`), Text (`text`, `fill` = fondo, `line` = borde), Switch y Lamp (`on`, `off`,
    /// `text`), DataDisplay (`fill` = placa, `text`).
    SetColors {
        object: String,
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        line: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        on: Option<String>,
        #[serde(default)]
        off: Option<String>,
    },
    /// Cambia propiedades de un smart object ({id: valor}, ids y opciones en panel_objects): variables con su
    /// ruta (`Carpeta.Var`, vacía para quitarla; tienen que existir), colores `RRGGBB`, combos por valor o
    /// etiqueta, números, booleanos (`true`/`false`), caracteres y cadenas.
    SetProperties { object: String, properties: std::collections::BTreeMap<String, String> },
    /// Remapea los `PanelID` de las acciones `ChangePanel`, `PopupOpen`, `PopupOpenCentered` y `PopupClose`
    /// en todos los botones (`Switch`) del panel (incluidos los dentro de grupos). Útil tras clonar paneles.
    RemapPanelIds {
        #[serde(deserialize_with = "deserialize_u32_map")]
        mapping: std::collections::BTreeMap<u32, u32>,
    },
    /// Enlaza o desenlaza un panel base con un panel maestro en `MasterPanelManagerStream` (sólo offline;
    /// `master_panel_id: null` desenlaza el panel maestro actual).
    SetMasterPanel {
        #[serde(default)]
        master_panel_id: Option<u32>,
    },
}

fn deserialize_u32_map<'de, D>(deserializer: D) -> Result<std::collections::BTreeMap<u32, u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: std::collections::BTreeMap<String, u32> = Deserialize::deserialize(deserializer)?;
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in raw {
        let s = k.trim();
        let digits = s.strip_prefix('P').or_else(|| s.strip_prefix('p')).unwrap_or(s);
        let id = digits
            .parse::<u32>()
            .map_err(|_| serde::de::Error::custom(format!("clave de PanelID inválida: «{k}»")))?;
        out.insert(id, v);
    }
    Ok(out)
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelEditRequest {
    pub project: ProjectId,
    pub target: String,
    /// Panel base: ruta de vdz_panel_list (`BP:\Carpeta\Panel`), ruta sin `BP:\` o sólo el nombre si no se repite.
    pub panel: String,
    /// Operaciones, en orden.
    pub operations: Vec<PanelEditOp>,
    /// Sólo comprobar: copia los objetos, aplica las operaciones y devuelve el resultado sin tocar el panel.
    #[serde(default)]
    pub dry_run: bool,
    /// Si es `true`, omite el `Ctrl+S` inmediato en Vijeo para encadenar varias ediciones sin pausas (recuerda guardar al final).
    #[serde(default)]
    pub defer_save: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta para ahorrar tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

/// Sustitución dentro de las cadenas de un objeto insertado (etiquetas, textos, variables).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TextReplace {
    pub old: String,
    pub new: String,
}

/// Acción de un botón. Las variables van con su ruta completa (`Carpeta.Variable`) y tienen que existir en el
/// proyecto: Vijeo las enlaza por nombre al pegar.
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SwitchAction {
    /// Pone a 1 una variable booleana.
    Set { variable: String },
    /// Pone a 0 una variable booleana.
    Reset { variable: String },
    /// Invierte una variable booleana.
    Toggle { variable: String },
    /// 1 mientras se pulsa, 0 al soltar.
    MomentaryOn { variable: String },
    /// 0 mientras se pulsa, 1 al soltar.
    MomentaryOff { variable: String },
    /// Escribe `value` (un número o el nombre de otra variable) en una variable numérica.
    WordSet { variable: String, value: String },
    /// Suma `value` a una variable numérica.
    WordAdd { variable: String, value: String },
    /// Resta `value` a una variable numérica.
    WordSubtract { variable: String, value: String },
    /// Cambia al panel base `panel` (como en project_goto).
    ChangePanel { panel: String },
    /// Vuelve al panel anterior.
    PreviousPanel,
    /// Abre la ventana emergente `popup` (su nombre o su ruta en Popup Windows). Con `x` e `y` (las dos), en esa
    /// posición en píxeles; sin ellas, centrada.
    OpenPopup {
        popup: String,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    /// Cierra la ventana emergente `popup` (su nombre o su ruta en Popup Windows).
    ClosePopup { popup: String },
    /// Ejecuta un script de acción en Java con la API de scripts de Vijeo: variables (`Carpeta.Var.getIntValue()`,
    /// `.getFloatValue()`, `.getStringValue()`, `.write(…)`, `.X(n)`…), `Sys.…` (`setTime`, `beep`, `logout`…), `Math`,
    /// variables locales, `if`, `for`… Se compila con el compilador de Vijeo al aplicarlo: un error se devuelve con su
    /// línea y columna y no se cambia nada. Otros objetos (sonido, recetas, alarmas, ventanas…) no se admiten todavía.
    Script { script: String },
}

/// Fuente de un texto o una etiqueta: las fuentes de mapa de bits de Vijeo (GP).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FontSize {
    /// GPFontModern6x10.
    #[default]
    Small,
    /// GPFontModern8x13.
    Medium,
    /// GPFontModern13x23.
    Large,
}

/// Alineación horizontal de un texto o una etiqueta.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HAlign {
    Left,
    Center,
    Right,
}

/// Objeto nuevo que crea panel_insert desde cero. Los colores son `RRGGBB` en hexadecimal (`00FF00`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewObject {
    /// Botón (Switch). Tamaño por defecto 58×18.
    Switch {
        /// Texto del botón (`\n` para partir en varias líneas).
        label: String,
        /// Acciones al tocar, en orden.
        #[serde(default)]
        on_touch: Vec<SwitchAction>,
        /// Acciones al soltar.
        #[serde(default)]
        on_release: Vec<SwitchAction>,
        /// Acciones que se repiten mientras está pulsado.
        #[serde(default)]
        while_pressed: Vec<SwitchAction>,
        /// Variable booleana que enciende la lámpara del botón (color `on_color`).
        #[serde(default)]
        lamp: Option<String>,
        /// Variable booleana que tiene que estar a 1 para que el botón responda (enclavamiento).
        #[serde(default)]
        interlock: Option<String>,
        /// Color del botón encendido (lámpara a 1); por defecto `00FF00`.
        #[serde(default)]
        on_color: Option<String>,
        /// Color del botón apagado; por defecto `C0C0C0`.
        #[serde(default)]
        off_color: Option<String>,
        /// Color del texto; por defecto `626469`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Estilo de dibujo de Vijeo (fichero de `NativeStyles\Primitive`, p.ej. `Square03`, `Round01`).
        #[serde(default)]
        style: Option<String>,
        /// Pitido al tocar.
        #[serde(default)]
        buzzer: bool,
    },
    /// Lámpara (Lamp) de una variable booleana: `on_color` con 1, `off_color` con 0. Tamaño por defecto 40×20.
    Lamp {
        variable: String,
        /// Texto fijo sobre la lámpara; o bien `on_label`/`off_label`, uno por estado.
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        on_label: Option<String>,
        #[serde(default)]
        off_label: Option<String>,
        /// Por defecto `00FF00`.
        #[serde(default)]
        on_color: Option<String>,
        /// Por defecto `C0C0C0`.
        #[serde(default)]
        off_color: Option<String>,
        /// Color del texto; por defecto `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Forma: `blank_area` (rectángulo, por defecto), `square` o `round` (piloto redondo, sin texto).
        #[serde(default)]
        shape: LampShape,
    },
    /// Display numérico (NumericDisplay) de una variable entera o real, con entrada por teclado opcional.
    /// Tamaño por defecto 60×20.
    NumericDisplay {
        variable: String,
        /// Variable real (Float): formato fijo con `decimals` decimales. Si no, entero.
        #[serde(default)]
        float: bool,
        /// Cifras enteras (por defecto 5).
        #[serde(default)]
        digits: Option<u16>,
        /// Decimales (por defecto 0; 2 si `float`).
        #[serde(default)]
        decimals: Option<u16>,
        /// El operador puede escribir el valor (teclado emergente).
        #[serde(default)]
        input: bool,
        /// Con `input`: límites (un número o el nombre de una variable).
        #[serde(default)]
        min: Option<String>,
        #[serde(default)]
        max: Option<String>,
        /// Color de la placa; por defecto `B0B0B0`.
        #[serde(default)]
        plate_color: Option<String>,
        /// Color del texto; por defecto `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Por defecto `center`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// Display de texto (StringDisplay) de una variable de tipo string. Tamaño por defecto 100×20.
    StringDisplay {
        variable: String,
        /// Caracteres que muestra (por defecto 10).
        #[serde(default)]
        length: Option<u16>,
        #[serde(default)]
        input: bool,
        /// Color de la placa; por defecto `B0B0B0`.
        #[serde(default)]
        plate_color: Option<String>,
        /// Color del texto; por defecto `000000`.
        #[serde(default)]
        text_color: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Por defecto `center`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// Texto fijo (Text). Tamaño por defecto: el del texto con su fuente.
    Text {
        /// `\n` para partir en varias líneas.
        text: String,
        /// Por defecto `000000`.
        #[serde(default)]
        color: Option<String>,
        /// Fondo; sin él, transparente.
        #[serde(default)]
        background: Option<String>,
        /// Borde; sin él, sin borde.
        #[serde(default)]
        border: Option<String>,
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
        /// Por defecto `left`.
        #[serde(default)]
        align: Option<HAlign>,
    },
    /// Rectángulo. Tamaño por defecto 60×40.
    Rectangle {
        /// Relleno; `none` = transparente. Por defecto `9FA0A4`.
        #[serde(default)]
        fill: Option<String>,
        /// Borde; `none` = sin borde. Por defecto `009530`.
        #[serde(default)]
        line: Option<String>,
        /// Ancho del borde en px (por defecto 2).
        #[serde(default)]
        line_width: Option<u16>,
        /// Radio de las esquinas en px (0 = esquinas rectas; por defecto 3).
        #[serde(default)]
        corner: Option<u16>,
    },
    /// Elipse (círculo si `width` = `height`). Tamaño por defecto 30×30.
    Ellipse {
        /// Relleno; `none` = transparente. Por defecto `FF8000`.
        #[serde(default)]
        fill: Option<String>,
        /// Borde; `none` = sin borde. Por defecto `FFFFFF`.
        #[serde(default)]
        line: Option<String>,
        #[serde(default)]
        line_width: Option<u16>,
    },
    /// Línea de (`x`, `y`) a (`end_x`, `end_y`), en coordenadas del panel (sin `width`/`height`).
    Line {
        end_x: i32,
        end_y: i32,
        /// Por defecto `009431`.
        #[serde(default)]
        color: Option<String>,
        /// Por defecto 2.
        #[serde(default)]
        width: Option<u16>,
        /// Flechas: `none` (por defecto), `start`, `end` o `both`.
        #[serde(default)]
        arrows: Option<Arrows>,
    },
    /// Gráfico de barras (BarGraph) de una variable analógica. Tamaño por defecto 60×160 (vertical) o 200×60 (horizontal).
    BarGraph {
        /// Variable analógica mostrada (ruta completa `Carpeta.Variable`).
        variable: String,
        /// Variable real (Float); si es `false` (por defecto), entera.
        #[serde(default)]
        float: bool,
        /// Valor mínimo de la escala (número o nombre de variable; por defecto `"0"`).
        #[serde(default)]
        min: Option<String>,
        /// Valor máximo de la escala (número o nombre de variable; por defecto `"100"`).
        #[serde(default)]
        max: Option<String>,
        /// Dirección de crecimiento de la barra: `up` (por defecto), `down`, `left` o `right`.
        #[serde(default)]
        direction: BarDirection,
        /// Color de la barra; por defecto `0000FF`.
        #[serde(default)]
        fill_color: Option<String>,
        /// Color de la placa/fondo; por defecto `FFFFFF`.
        #[serde(default)]
        back_color: Option<String>,
        /// Color del marco/línea; por defecto `707070`.
        #[serde(default)]
        line_color: Option<String>,
        /// Color de la escala; por defecto `000000`.
        #[serde(default)]
        scale_color: Option<String>,
        /// Divisiones principales de la escala (por defecto 10).
        #[serde(default)]
        major_divisions: Option<u16>,
        /// Divisiones secundarias de la escala (por defecto 1).
        #[serde(default)]
        minor_divisions: Option<u16>,
        /// Porcentaje de anchura de la barra (por defecto 70).
        #[serde(default)]
        bar_width_pct: Option<u16>,
        /// Umbral inferior porcentual de alarma (por defecto 50).
        #[serde(default)]
        alarm_low: Option<u16>,
        /// Umbral superior porcentual de alarma (por defecto 50).
        #[serde(default)]
        alarm_high: Option<u16>,
        /// Nombre del estilo nativo (por defecto `BarGraph_0001`).
        #[serde(default)]
        style_name: Option<String>,
    },
    /// Medidor de aguja (Meter) de una variable analógica. Tamaño por defecto 160×160.
    Meter {
        /// Variable analógica mostrada (ruta completa `Carpeta.Variable`).
        variable: String,
        /// Variable real (Float); si es `false` (por defecto), entera.
        #[serde(default)]
        float: bool,
        /// Valor mínimo de la escala (número o nombre de variable; por defecto `"0"`).
        #[serde(default)]
        min: Option<String>,
        /// Valor máximo de la escala (número o nombre de variable; por defecto `"100"`).
        #[serde(default)]
        max: Option<String>,
        /// Ángulo inicial del dial en grados (por defecto 225).
        #[serde(default)]
        start_angle: Option<u16>,
        /// Ángulo final del dial en grados (por defecto 315).
        #[serde(default)]
        end_angle: Option<u16>,
        /// Divisiones principales de la escala (por defecto 10).
        #[serde(default)]
        major_divisions: Option<u8>,
        /// Divisiones secundarias de la escala (por defecto 30).
        #[serde(default)]
        minor_divisions: Option<u8>,
        /// Color de la aguja; por defecto `0000FF`.
        #[serde(default)]
        needle_color: Option<String>,
        /// Color de la escala; por defecto `000000`.
        #[serde(default)]
        scale_color: Option<String>,
        /// Color de la placa/fondo; por defecto `FFFFFF`.
        #[serde(default)]
        back_color: Option<String>,
        /// Color del marco; por defecto `707070`.
        #[serde(default)]
        frame_color: Option<String>,
        /// Nombre del estilo nativo (por defecto `Meter_0002`).
        #[serde(default)]
        style_name: Option<String>,
    },
    /// Arco elíptico (Arc). Tamaño por defecto 80×80.
    Arc {
        /// Ángulo de inicio en grados (por defecto 0.0).
        #[serde(default)]
        start_angle: Option<f64>,
        /// Ángulo final en grados (por defecto 180.0).
        #[serde(default)]
        end_angle: Option<f64>,
        /// Color de la línea; por defecto `FFFFFF`.
        #[serde(default)]
        line_color: Option<String>,
        /// Color de fondo del patrón de línea; por defecto `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Ancho de línea en px (por defecto 1.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Estilo de línea (0 = continua, por defecto).
        #[serde(default)]
        line_style: Option<u32>,
    },
    /// Polilínea (Polyline) definida por vértices en coordenadas absolutas del panel (sin `width`/`height`).
    Polyline {
        /// Vértices `(x, y)` en coordenadas del panel (mínimo 2).
        points: Vec<(f64, f64)>,
        /// Color de la línea; por defecto `009431`.
        #[serde(default)]
        line_color: Option<String>,
        /// Color de fondo del patrón de línea; por defecto `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Ancho de línea en px (por defecto 2.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Estilo de línea (0 = continua, por defecto).
        #[serde(default)]
        line_style: Option<u32>,
        /// Flechas: `none` (por defecto), `start`, `end` o `both`.
        #[serde(default)]
        arrows: Option<Arrows>,
    },
    /// Polígono cerrado (Polygon) definido por vértices en coordenadas absolutas del panel (sin `width`/`height`).
    Polygon {
        /// Vértices `(x, y)` en coordenadas del panel (mínimo 3).
        points: Vec<(f64, f64)>,
        /// Color de relleno; `none` = transparente. Por defecto `9FA0A4`.
        #[serde(default)]
        fill_color: Option<String>,
        /// Color del borde; `none` = sin borde. Por defecto `009530`.
        #[serde(default)]
        line_color: Option<String>,
        /// Color de fondo del patrón; por defecto `000000`.
        #[serde(default)]
        back_color: Option<String>,
        /// Ancho del borde en px (por defecto 2.0).
        #[serde(default)]
        line_width: Option<f64>,
        /// Estilo de línea (0 = continua, por defecto).
        #[serde(default)]
        line_style: Option<u32>,
        /// Patrón de relleno (1 = sólido, por defecto).
        #[serde(default)]
        pattern: Option<u16>,
    },
    /// Gráfico de tendencias (`TrendGraph`) de 1 a 8 canales de variables. Tamaño por defecto 400×240.
    /// Nota Vijeo 6.3: `TrendGraph` siempre lee valores registrados (Data Logging), por lo que cada variable
    /// de canal debe tener asignado un `logging_group` (p.ej. `LoggingGroup1`) o `project_build` dará `Error 1392`.
    TrendGraph {
        /// Canales activos (1 a 8 variables).
        channels: Vec<TrendChannelSpec>,
        /// Valor mínimo del eje de datos (por defecto `0.0`).
        #[serde(default)]
        min: Option<f64>,
        /// Valor máximo del eje de datos (por defecto `100.0`).
        #[serde(default)]
        max: Option<f64>,
        /// Número de muestras visibles en el eje temporal (por defecto 480).
        #[serde(default)]
        num_samples: Option<u16>,
        /// Paso de desplazamiento en muestras (por defecto 10).
        #[serde(default)]
        scroll: Option<u16>,
        /// Color de fondo de la placa (`RRGGBB`; por defecto `000000`).
        #[serde(default)]
        plate_color: Option<String>,
        /// Color del borde (`RRGGBB`; por defecto `FFFFFF`).
        #[serde(default)]
        border_color: Option<String>,
        /// Descripción opcional del gráfico.
        #[serde(default)]
        description: Option<String>,
    },
    /// Visor de alarmas (`AlarmSummary`). Tamaño por defecto 400×200.
    AlarmSummary {
        /// Grupo de alarmas al que enlaza (p.ej. `AlarmGroup1`; si se omite en modo offline, usa el primer grupo del target).
        #[serde(default)]
        alarm_group: Option<String>,
        /// Mostrar botones de reconocimiento/navegación (`true` por defecto).
        #[serde(default = "default_true")]
        show_buttons: bool,
        /// Mostrar fila de títulos de columna (`true` por defecto).
        #[serde(default = "default_true")]
        show_column_titles: bool,
        /// Modo de fila: `false` = línea simple (por defecto), `true` = doble línea.
        #[serde(default)]
        double_line: bool,
        /// Color de fondo del área de alarmas (`RRGGBB`; por defecto `FFFFFF`).
        #[serde(default)]
        back_color: Option<String>,
        /// Color del texto de los títulos de columna (`RRGGBB`; por defecto `FFFFFF`).
        #[serde(default)]
        title_text_color: Option<String>,
        /// Color de fondo de los títulos de columna (`RRGGBB`; por defecto `000000`).
        #[serde(default)]
        title_back_color: Option<String>,
        /// Color de fondo de alarmas activas (`RRGGBB`; por defecto `C0C0C0`).
        #[serde(default)]
        active_back_color: Option<String>,
        /// Color de fondo de alarmas no reconocidas (`RRGGBB`; por defecto `01FF01`).
        #[serde(default)]
        unack_back_color: Option<String>,
        /// Fuente de títulos y mensajes.
        #[serde(default)]
        font: FontSize,
        #[serde(default)]
        bold: bool,
    },
}

/// Especificación de un canal de `TrendGraph` (1..=8 canales).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrendChannelSpec {
    /// Variable mostrada en el canal (ruta completa `Carpeta.Variable`).
    pub variable: String,
    /// Color de la línea (`RRGGBB`; por defecto paleta estándar por índice de canal).
    #[serde(default)]
    pub color: Option<String>,
    /// Valor mínimo propio del canal (por defecto el `min` del gráfico o `0.0`).
    #[serde(default)]
    pub min: Option<f64>,
    /// Valor máximo propio del canal (por defecto el `max` del gráfico o `100.0`).
    #[serde(default)]
    pub max: Option<f64>,
    /// Grosor de línea en píxeles (por defecto `1.0`).
    #[serde(default)]
    pub line_width: Option<f64>,
}

/// Dirección de crecimiento de un `BarGraph`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BarDirection {
    Left,
    Right,
    #[default]
    Up,
    Down,
}

/// Forma de una lámpara (estilo de dibujo de Vijeo).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LampShape {
    /// Rectángulo con texto («BlankArea»).
    #[default]
    BlankArea,
    /// Cuadrado con relieve y texto («Square70»).
    Square,
    /// Piloto redondo, sin texto («Round04»).
    Round,
}

/// Flechas de una línea.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Arrows {
    None,
    Start,
    End,
    Both,
}

/// Qué color cambia una animación de color.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorPart {
    /// Relleno (en un Text, el color del texto).
    #[default]
    Fill,
    /// Borde o línea.
    Line,
    /// Fondo (el del patrón; en un Text, el del cuadro).
    Background,
}

/// Animación de un objeto (las de la pestaña Animación de Vijeo). Las variables van con su ruta completa
/// (`Carpeta.Variable`). Un objeto tiene como mucho una animación de cada clase: `visibility` y `blink`
/// comparten la de visibilidad.
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnimationSpec {
    /// Visible mientras la variable booleana valga 1 (o 0 con `invert`).
    Visibility {
        variable: String,
        #[serde(default)]
        invert: bool,
    },
    /// Parpadea mientras la variable booleana valga 1.
    Blink {
        variable: String,
        #[serde(default)]
        fast: bool,
    },
    /// Cambia un color según una variable booleana: `on_color` con 1, `off_color` con 0 (`RRGGBB`; `none` =
    /// transparente).
    Color {
        variable: String,
        on_color: String,
        off_color: String,
        #[serde(default)]
        part: ColorPart,
    },
    /// Rellena el objeto según el valor de una variable: `min` vacío, `max` lleno.
    Fill {
        variable: String,
        min: f64,
        max: f64,
        /// `up` (desde abajo, por defecto) o `right` (desde la izquierda).
        #[serde(default)]
        direction: FillDirection,
    },
    /// Desplaza el objeto según el valor de una variable: con `min` está en su sitio y con `max`, `dx`, `dy`
    /// píxeles más allá.
    Position {
        variable: String,
        min: f64,
        max: f64,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FillDirection {
    #[default]
    Up,
    Right,
}

/// Clase de animación (para quitarlas con panel_edit).
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnimationKind {
    Visibility,
    Color,
    Fill,
    Position,
    Size,
    Rotate,
    Value,
}

/// Objeto que inserta panel_insert: una pieza de la Toolchest, un objeto de otro panel base del mismo target o
/// un objeto nuevo (`create`).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelInsertItem {
    /// Objeto nuevo, creado desde cero.
    #[serde(default)]
    pub create: Option<NewObject>,
    /// Con `create`: tamaño (por defecto, el propio de cada tipo).
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    /// Variable booleana que muestra el objeto (oculto con 0). En los botones va en el propio botón; en el resto,
    /// como animación de visibilidad.
    #[serde(default)]
    pub visibility: Option<String>,
    /// Animaciones del objeto insertado (sustituyen a las que traiga de la misma clase).
    #[serde(default)]
    pub animations: Vec<AnimationSpec>,
    /// Pieza de la Toolchest: `id` de toolchest_list (`Biblioteca\PartNNN`) o `Biblioteca\<nombre del objeto>`.
    #[serde(default)]
    pub toolchest: Option<String>,
    /// O bien un panel base del mismo target (como en project_goto) del que se copia `object`.
    #[serde(default)]
    pub from_panel: Option<String>,
    /// Con `from_panel`: ruta del objeto en ese panel (panel_objects).
    #[serde(default)]
    pub object: Option<String>,
    /// Esquina superior izquierda en el panel de destino.
    pub x: i32,
    pub y: i32,
    /// Nombre del objeto insertado (si ya existe en el panel, Vijeo le pone otro).
    #[serde(default)]
    pub name: Option<String>,
    /// Sustituciones en sus cadenas (como `replace` de panel_edit), p.ej. para cambiar la variable de un Switch.
    #[serde(default)]
    pub replace: Vec<TextReplace>,
    /// Con `toolchest`, si la pieza es un smart object: sus propiedades {id: valor}, como `set_properties` de
    /// panel_edit (sin ellas llega con las variables vacías y project_build da el error 4336).
    #[serde(default)]
    pub properties: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PanelInsertRequest {
    pub project: ProjectId,
    pub target: String,
    /// Panel base de destino (como en project_goto).
    pub panel: String,
    pub items: Vec<PanelInsertItem>,
    /// Si es `true`, omite el `Ctrl+S` inmediato en Vijeo para encadenar varias inserciones sin pausas.
    #[serde(default)]
    pub defer_save: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta para ahorrar tokens.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PanelChangeResult {
    pub target: String,
    pub panel: String,
    /// Se aplicó (false con `dry_run`).
    pub applied: bool,
    /// Lo que se hizo, en orden.
    pub changes: Vec<String>,
    /// Objetos del panel después (con `dry_run`, como quedarían).
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Pieza de la Toolchest de la instalación.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestPart {
    /// Para panel_insert: `Biblioteca\PartNNN`.
    pub id: String,
    /// Carpeta de la biblioteca dentro de `Toolchest` (`Graph\BarGraph\Vertical`).
    pub library: String,
    /// Nombre de los objetos de nivel superior de la pieza.
    pub name: String,
    /// Tipos de objeto que contiene (sin repetir).
    pub kinds: Vec<String>,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestLibrary {
    pub library: String,
    pub parts: usize,
}

#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
pub struct ToolchestFilter {
    /// Sólo las bibliotecas cuya carpeta contiene este texto (sin distinguir mayúsculas). Sin `library` ni `text`
    /// se listan las bibliotecas, no las piezas.
    #[serde(default)]
    pub library: Option<String>,
    /// Sólo las piezas cuyo nombre, tipo o biblioteca contiene este texto.
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ToolchestResult {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<ToolchestLibrary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ToolchestPart>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- ciclo de vida offline de paneles (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelCreateRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelCloneRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// Grupo de paneles: `"Base Panels"` (por defecto), `"Popup Windows"` o `"Master Panels"`.
    #[serde(default)]
    pub group: Option<String>,
    pub source_panel: String,
    pub new_name: String,
    #[serde(default)]
    pub dest_folder: Option<String>,
    #[serde(default)]
    pub empty: bool,
    /// `PanelID` explícito para el panel clonado (si se omite, asigna el siguiente libre).
    #[serde(default)]
    pub panel_id: Option<u32>,
    /// Con paneles base: `PanelID` del panel maestro a enlazar en `MasterPanelManagerStream`.
    #[serde(default)]
    pub master_panel_id: Option<u32>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelRenameRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `Base Panels`, `Master Panels` o `Popup Windows` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    pub new_name: String,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelDeleteRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelFolderCreateRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    pub folder: String,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelCreateResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelRenameResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub old_path: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelDeleteResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel_path: String,
    pub name: String,
    pub id: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dangling_references: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelFolderResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub folder: String,
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------- edición e inserción offline de objetos en paneles (.vdz)

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelEditRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `Base Panels`, `Master Panels` o `Popup Windows` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    /// Operaciones de edición, en orden.
    #[serde(alias = "ops")]
    pub operations: Vec<PanelEditOp>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelEditResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel: String,
    pub applied: bool,
    pub changes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct VdzPanelInsertRequest {
    pub path: PathBuf,
    #[serde(default)]
    pub target: Option<String>,
    /// `Base Panels`, `Master Panels` o `Popup Windows` (opcional).
    #[serde(default)]
    pub group: Option<String>,
    pub panel: String,
    pub items: Vec<PanelInsertItem>,
    #[serde(default)]
    pub save_as: Option<PathBuf>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// Si es `false`, omite la lista completa de objetos del panel en la respuesta.
    #[serde(default = "default_true")]
    pub return_objects: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct VdzPanelInsertResult {
    pub path: PathBuf,
    pub written: bool,
    pub target: String,
    pub group: String,
    pub panel: String,
    pub applied: bool,
    pub changes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<PanelObject>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}
