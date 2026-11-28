//! Proyecto abierto en una instancia normal de Vijeo-Frame, sin COM (inventario §12.10).
//!
//! Las instancias COM trabajan siempre en modo SoMachine (MSD, §12.9). Aquí Vijeo se lanza como
//! ejecutable y se maneja como lo haría el usuario: comandos de menú (`WM_COMMAND` al marco), los
//! diálogos de cada comando y el árbol del Navigator.
//!
//! El proyecto vive en `Vijeo-Manager\<nombre temporal>` (`MCP_TMP_*`): `/Import` desempaqueta ahí una
//! copia con ese nombre, y New Project lo crea ahí. `save` lo guarda en esa carpeta y `package`
//! empaqueta el `.vdz` con el nombre final (el nombre del proyecto es sólo el de la entrada `.SwxCF`).
//! La carpeta se borra al cerrar, pase lo que pase.

mod dialogs;
mod equipment;
mod navigator;

pub use equipment::NewEquipment;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use vijeo_ui::feedback::{feedback_lines, FeedbackReader};
use vijeo_ui::ui::{UiDialog, UiInstance};
use vijeo_core::{FeedbackLog, VijeoError, VijeoResult};

use crate::{feedback, vdz};
use dialogs::{mtime, sorted_buttons, Backoff};

/// Ids del recurso `MENU 1008` de `Main.ENU` (6.3.0.103).
const CMD_NEW_PROJECT: u16 = 0xC095;
const CMD_SAVE: u16 = 0xC098;
const CMD_CLOSE_PROJECT: u16 = 0xC09A;
const CMD_BUILD_ALL: u16 = 0xC09E;
const CMD_NEW_TARGET: u16 = 0xC418;
/// Variable › Import Variables… (también en el menú contextual del nodo Variables, `MENU 3550`).
const CMD_IMPORT_VARIABLES: u16 = 0xC419;
/// Export Project del menú Import/Export cuando `SupportsXMLImportExport` está activo (el `0xC0A7` del
/// recurso no abre nada).
const CMD_EXPORT_PROJECT: u16 = 0xC147;
/// Edición en el editor de paneles (`Main.ENU`, inventario §13.1). Los ids estándar de MFC no hacen nada.
const CMD_CUT: u16 = 0xC03C;
const CMD_COPY: u16 = 0xC03D;
const CMD_PASTE: u16 = 0xC03E;
const CMD_SELECT_ALL: u16 = 0xC043;
/// New Panel (recurso `Main.ENU`; `0xC066` hace lo mismo): con «Base Panels» seleccionado crea un panel base.
const CMD_NEW_PANEL: u16 = 0xC065;
/// «Insert» del Navigator (menús 4802/4803 de `Main.ENU`): New Driver con «IO Manager» seleccionado, New
/// Equipment con un driver seleccionado.
const CMD_INSERT: u16 = 0xC066;
/// Configuration… de un equipo (menú 4814).
const CMD_EQUIPMENT_CONFIG: u16 = 0xC424;
const IO_MANAGER_NODE: &str = "IO Manager";
/// Diálogo New Driver: combo de fabricantes, lista de drivers y lista de tipos de equipo (también en Equipment Selection).
const NEW_DRIVER_MANUFACTURER: i32 = 4817;
const NEW_DRIVER_LIST: i32 = 2584;
const EQUIPMENT_LIST: i32 = 4826;
/// Equipment Configuration de un equipo de red (Modbus TCP): IP (`SysIPAddress32`) y Unit ID.
const EQUIP_IP: i32 = 1000;
const EQUIP_UNIT_ID: i32 = 1002;
/// Lo que se espera a que termine un Copy/Cut/Paste antes de mirar si abrió un diálogo.
const EDIT_COMMAND_WAIT: Duration = Duration::from_secs(10);

/// Casilla «Do not show project conversion help topics» del aviso de actualizar de versión.
const CONVERSION_CHECKBOX: i32 = 10030;
/// Campo «Revision History Comment:» del diálogo que abre Save Project en los proyectos con historial de
/// revisiones (Edit 11216, Static 11217 y la pregunta «Do you wish to save the changes…?» en 11218; Yes/Cancel/No).
const REVISION_COMMENT: i32 = 11216;
const REVISION_LABEL: i32 = 11217;
/// Comentario que deja el MCP en el historial de revisiones al guardar.
const REVISION_TEXT: &str = "Guardado por Vijeo MCP";
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDYES: i32 = 6;
const IDNO: i32 = 7;

/// Diálogo de fichero (`Save As`/`Open`): nombre, tipo y botón principal.
const FILE_NAME: i32 = 1148;
const FILE_TYPE: i32 = 1136;
/// Controles propios del diálogo de fichero de Import Variables: delimitador (`, Comma` / `; Semicolon`) y
/// los radios «Do not overwrite existing variables» / «Overwrite existing variables».
const IMPORT_DELIMITER: i32 = 6092;
const IMPORT_KEEP_EXISTING: i32 = 6087;
const IMPORT_OVERWRITE: i32 = 6088;
/// Asistentes «Create New Project» / «Create New Target».
const WIZ_PROJECT_NAME: i32 = 7032;
const WIZ_TARGET_NAME: i32 = 7072;
const WIZ_TARGET_TYPE: i32 = 7061;
const WIZ_MODEL: i32 = 7062;
const WIZ_NEXT: i32 = 12324;
const WIZ_FINISH: i32 = 12325;
/// Árbol de la pestaña de proyecto del Navigator: raíz = proyecto, hijos = targets.
const NAVIGATOR_TREE: i32 = 2001;
/// Nodo de los paneles base bajo cada target (`<target>` › `Graphical Panels` › `Base Panels`).
const BASE_PANELS_NODE: [&str; 1] = ["Base Panels"];
/// Nodo del Navigator con las ventanas emergentes (`1: ComErrorCodes` › `10001: Panel1`).
const POPUP_WINDOWS_NODE: &str = "Popup Windows";
/// Lo que puede tardar el Navigator en llenarse tras abrir un proyecto.
const NAVIGATOR_FILL: Duration = Duration::from_secs(15);
/// Lo que puede tardar el editor en mostrar un panel tras abrirlo en el Navigator.
const OPEN_PANEL_TIMEOUT: Duration = Duration::from_secs(15);

/// La salida tiene que quedarse quieta este tiempo, con el resumen ya escrito, para dar la compilación por acabada.
const SETTLE: Duration = Duration::from_secs(2);
/// Lo mismo si el último resumen no se reconoce como el de la compilación (otro idioma, o el de validación).
const UNRECOGNIZED_SETTLE: Duration = Duration::from_secs(20);
/// Un fichero que Vijeo escribe (guardar, exportar) está acabado cuando lleva este tiempo sin cambiar.
const FILE_SETTLE: Duration = Duration::from_secs(2);
/// Save Project sin cambios que guardar: tiempo tras el que se da por hecho aunque Vijeo no reescriba el fichero.
const UNCHANGED_SAVE: Duration = Duration::from_secs(8);
/// Vijeo arrancado sin proyecto: tiempo que la ventana tiene que estar quieta antes de abrir New Project.
const STARTUP_SETTLE: Duration = Duration::from_secs(5);
/// Para cerrar el proyecto y salir de Vijeo.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(20);
const OTHER_DIALOG_GRACE: Duration = Duration::from_secs(30);
/// Lo que puede tardar un diálogo en aparecer tras su comando.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Export Project prepara el proyecto antes de abrir el diálogo de fichero: en los grandes tarda más.
const EXPORT_DIALOG_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Hasta que el proyecto queda abierto (incluye actualizar la versión de la copia).
    pub open: Duration,
    pub build: Duration,
    /// Guardar, exportar y los asistentes.
    pub call: Duration,
    /// Tiempo que un diálogo desconocido puede seguir abierto antes de abortar.
    pub dialog_grace: Duration,
}

pub struct UiProject {
    ui: UiInstance,
    temp: String,
    workspace: PathBuf,
    t: Timeouts,
    unknown_since: Option<Instant>,
    /// Lo que respondió el MCP en los diálogos conocidos, sin repetir.
    notes: Vec<String>,
}

impl UiProject {
    /// Abre una copia de `vdz` con el nombre temporal `temp` (que no debe existir en `workspace`).
    pub fn open(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts) -> VijeoResult<Self> {
        Self::open_inner(frame_dir, workspace, vdz, work, temp, t, true)
    }

    fn open_inner(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts, save_after_open: bool) -> VijeoResult<Self> {
        let copy = work.join(format!("{temp}.vdz"));
        vdz::copy_with_project_name(vdz, &copy, temp)?;
        let ui = UiInstance::launch(&frame_dir.join("Vijeo-Frame.exe"), [std::ffi::OsStr::new("/Import"), copy.as_os_str()])?;
        let mut p = Self::new(ui, workspace, temp, t);
        p.wait_open()?;
        if save_after_open {
            // La carpeta tiene ya el proyecto (convertido si hacía falta): se guarda para leer de ahí.
            p.save()?;
        }
        let _ = std::fs::remove_file(&copy);
        Ok(p)
    }

    /// Proyecto nuevo `temp` con un target (asistente New Project).
    pub fn create(frame_dir: &Path, workspace: &Path, temp: &str, target: &NewTarget, t: Timeouts) -> VijeoResult<Self> {
        let ui = UiInstance::launch(&frame_dir.join("Vijeo-Frame.exe"), std::iter::empty::<&str>())?;
        let mut p = Self::new(ui, workspace, temp, t);
        // Con el asistente abierto nada más aparecer la ventana, Finish no hace nada (verificado): Vijeo
        // sigue arrancando. Se espera a que la ventana lleve un rato quieta y sin diálogos.
        let mut since: Option<Instant> = None;
        p.wait_until("arrancar Vijeo", t.open, |p| {
            if p.ui.title().is_none() || !p.ui.dialogs().is_empty() {
                since = None;
                return None;
            }
            (since.get_or_insert_with(Instant::now).elapsed() >= STARTUP_SETTLE).then_some(())
        })?;
        p.command(CMD_NEW_PROJECT)?;
        let d = p.wait_dialog("New Project", |d| d.has_control(WIZ_PROJECT_NAME))?;
        if !d.enter_text(WIZ_PROJECT_NAME, temp) || !d.press(WIZ_NEXT) {
            return Err(VijeoError::Internal("no se pudo rellenar el nombre en el asistente New Project".into()));
        }
        p.fill_target_page(target)?;
        p.wait_open()?;
        p.save()?;
        Ok(p)
    }

    fn new(ui: UiInstance, workspace: &Path, temp: &str, t: Timeouts) -> Self {
        Self { ui, temp: temp.to_owned(), workspace: workspace.to_path_buf(), t, unknown_since: None, notes: Vec::new() }
    }

    pub fn pid(&self) -> u32 {
        self.ui.pid()
    }

    pub fn is_alive(&mut self) -> bool {
        self.ui.is_alive()
    }

    /// Notas de los diálogos que se respondieron (actualizar la versión, convertir un modelo…).
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Nombre del proyecto dentro de Vijeo (`MCP_TMP_*`).
    pub fn temp_name(&self) -> &str {
        &self.temp
    }

    pub fn folder(&self) -> PathBuf {
        self.workspace.join(&self.temp)
    }

    /// `.SwxCF` del proyecto tal como quedó en el último `save`.
    pub fn swx(&self) -> PathBuf {
        self.folder().join(format!("{}.SwxCF", self.temp))
    }

    fn command(&self, id: u16) -> VijeoResult<()> {
        if self.ui.command(id) {
            Ok(())
        } else {
            Err(VijeoError::Internal("no se encontró la ventana principal de Vijeo".into()))
        }
    }

    /// Save Project: Vijeo reescribe `<temp>.SwxCF` en la carpeta del proyecto. Termina cuando el fichero
    /// lleva [`FILE_SETTLE`] sin cambiar y no hay diálogos; si no había nada que guardar puede que Vijeo no
    /// lo reescriba, y basta con que pase [`UNCHANGED_SAVE`]. El `*` del título no sirve para saberlo: con
    /// Compact_Hardwired aparece justo después de guardar y con el ejemplo Modbus desaparece (verificado).
    pub fn save(&mut self) -> VijeoResult<()> {
        let f = self.swx();
        let before = mtime(&f);
        let start = Instant::now();
        self.command(CMD_SAVE)?;
        let mut last: Option<(Option<SystemTime>, Instant)> = None;
        self.wait_until("guardar el proyecto", self.t.call, |p| {
            let now = mtime(&f);
            match last {
                Some((m, since)) if m == now => {
                    let written = now.is_some() && (now != before || start.elapsed() >= UNCHANGED_SAVE);
                    (written && since.elapsed() >= FILE_SETTLE && p.ui.dialogs().is_empty()).then_some(())
                }
                _ => {
                    last = Some((now, Instant::now()));
                    None
                }
            }
        })
    }

    /// Empaqueta lo guardado como `dest`, con el proyecto llamado `name`, sin dejar un `.vdz` a medias.
    pub fn package(&self, dest: &Path, name: &str) -> VijeoResult<()> {
        let dir = dest.parent().ok_or_else(|| VijeoError::invalid("save_as", "ruta sin carpeta"))?;
        let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("project");
        let tmp = dir.join(format!("{stem}.mcp-tmp-{}.vdz", std::process::id()));
        let r = vdz::package_vdz(&self.folder(), &self.temp, name, &tmp).and_then(|_| std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e)));
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    /// Build All. Devuelve las líneas de la Feedback Zone tal cual (con los marcadores de tipo).
    pub fn build(&mut self) -> VijeoResult<Vec<String>> {
        let mut reader = FeedbackReader::new(self.pid());
        let before = reader.poll().map(|s| s.to_vec()).unwrap_or_default();
        self.command(CMD_BUILD_ALL)?;
        let mut last: Option<(Vec<String>, Instant)> = None;
        // Vijeo vacía la salida al empezar: recompilar sin cambios acaba con las mismas líneas que antes.
        let mut started = false;
        self.wait_until("Build All", self.t.build, |p| {
            let lines = reader.poll().unwrap_or(&[]);
            started |= lines != before.as_slice();
            let busy = !p.ui.dialogs().is_empty();
            // Tras el resumen de validación sigue la generación de código, que puede pasar un rato sin escribir.
            let settle = match feedback::summary(lines) {
                Some(s) if s.build => Some(SETTLE),
                Some(_) => Some(UNRECOGNIZED_SETTLE),
                None => None,
            };
            match &last {
                Some((prev, since)) if prev.as_slice() == lines => (started && !busy && settle.is_some_and(|s| since.elapsed() >= s)).then(|| lines.to_vec()),
                _ => {
                    last = Some((lines.to_vec(), Instant::now()));
                    None
                }
            }
        })
    }

    pub fn feedback(&self) -> VijeoResult<FeedbackLog> {
        let pid = self.pid();
        let lines = feedback_lines(pid).ok_or_else(|| VijeoError::Internal(format!("no se pudo leer la ventana de salida (Feedback Zone) de Vijeo-Frame (PID {pid})")))?;
        Ok(feedback::parse(&lines))
    }

    /// Export Project a `out` (`.vxml`, XML público). Vijeo deja al lado una carpeta `<nombre>` con las
    /// imágenes. Necesita `SupportsXMLImportExport` en el registro: sin él sólo ofrece `.zdat`.
    pub fn export_xml(&mut self, out: &Path) -> VijeoResult<()> {
        if out.exists() {
            std::fs::remove_file(out).map_err(|e| VijeoError::io(out, e))?;
        }
        self.command(CMD_EXPORT_PROJECT)?;
        let is_save = |d: &UiDialog| d.has_control(FILE_TYPE) && d.has_control(FILE_NAME);
        let t0 = Instant::now();
        let d = self.wait_dialog_for("Export Project", EXPORT_DIALOG_TIMEOUT, is_save)?;
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "diálogo de Export Project abierto");
        let types = d.combo_items(FILE_TYPE);
        let Some(i) = types.iter().position(|t| t.to_ascii_lowercase().contains("*.vxml")) else {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Unsupported {
                capability: vijeo_core::Capability::Reports,
                version: "6.3".into(),
                reason: format!(
                    "Export Project sólo ofrece {types:?}: activa HKLM\\SOFTWARE\\WOW6432Node\\Schneider Electric\\Vijeo-Designer63\\Vijeo-Frame\\Options\\SupportsXMLImportExport = 1"
                ),
            });
        };
        // El tipo cuenta: Vijeo escribe `.vxml` sólo si el filtro elegido es el primero (FUN_004ae510).
        if !d.select(FILE_TYPE, i) || !d.set_text(FILE_NAME, "Edit", &out.to_string_lossy()) || !d.press(IDOK) {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Internal("no se pudo rellenar el diálogo Export Project".into()));
        }
        let mut last: Option<(Option<SystemTime>, Instant)> = None;
        self.wait_until("Export Project", self.t.build, |p| {
            let now = mtime(out);
            match last {
                Some((m, since)) if m == now => (now.is_some() && since.elapsed() >= FILE_SETTLE && p.ui.dialogs().is_empty()).then_some(()),
                _ => {
                    last = Some((now, Instant::now()));
                    None
                }
            }
        })
    }

    /// Cierra el proyecto sin guardar y sale. Si algo no sale como se espera, se termina el proceso.
    fn shutdown(&mut self) {
        let name = self.temp.clone();
        if self.ui.is_alive() && self.ui.command(CMD_CLOSE_PROJECT) {
            let start = Instant::now();
            let mut backoff = Backoff::new();
            while self.ui.is_alive() && start.elapsed() < CLOSE_TIMEOUT {
                // «Do you wish to save the changes you made to <proyecto>?» (Yes/No/Cancel): No. Con historial de
                // revisiones es el diálogo del comentario, que no es un MessageBox.
                let ask = |d: &UiDialog| (d.info.message_box || d.has_control(REVISION_COMMENT)) && sorted_buttons(d) == [IDCANCEL, IDYES, IDNO] && d.info.text.contains(&name);
                if let Some(d) = self.ui.dialogs().into_iter().find(ask) {
                    d.click(IDNO);
                }
                if self.ui.title().is_some_and(|s| !s.contains(&name)) && self.ui.dialogs().is_empty() {
                    break;
                }
                backoff.sleep();
            }
        }
        let closed_project = self.ui.title().is_some_and(|s| !s.contains(&name));
        if !(closed_project && self.ui.dialogs().is_empty() && self.ui.close(CLOSE_TIMEOUT)) {
            self.ui.kill();
        }
    }

    /// Cierra Vijeo y borra la carpeta temporal. Devuelve un aviso si no se pudo borrar.
    pub fn close(mut self) -> Option<String> {
        self.shutdown();
        self.remove_folder()
    }

    fn remove_folder(&mut self) -> Option<String> {
        let r = vdz::remove_temp_project(&self.workspace, &self.temp).err().map(|e| format!("no se pudo borrar la carpeta temporal Vijeo-Manager\\{}: {e}", self.temp));
        // Ya borrada: que `Drop` no lo repita.
        self.temp.clear();
        r
    }
}

impl Drop for UiProject {
    fn drop(&mut self) {
        if !self.temp.is_empty() {
            self.shutdown();
            if let Some(w) = self.remove_folder() {
                tracing::warn!("{w}");
            }
        }
    }
}

/// Target para los asistentes, con los nombres que muestra Vijeo (los comerciales del catálogo).
#[derive(Debug, Clone)]
pub struct NewTarget {
    pub name: String,
    /// Familia (`HMIGTO Series`).
    pub family: String,
    /// Modelo (`HMIGTO1300 (320x240)`).
    pub model: String,
    /// Pantalla de los modulares (`HMIDT351 (800x480)`).
    pub display: Option<String>,
}

pub struct UiBuild {
    /// Líneas tal cual (con los marcadores de tipo).
    pub lines: Vec<String>,
    pub notes: Vec<String>,
}

/// Compila una copia de `vdz` con el nombre temporal `temp` y la cierra sin guardar.
pub fn build_copy(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts) -> VijeoResult<UiBuild> {
    let mut p = UiProject::open_inner(frame_dir, workspace, vdz, work, temp, t, false)?;
    let lines = p.build();
    let mut notes = p.notes().to_vec();
    notes.extend(p.close());
    Ok(UiBuild { lines: lines?, notes })
}

#[cfg(test)]
mod tests {
    use super::dialogs::{classify, Answer};
    use super::navigator::{find_family, navigator_label_is, node_name, parse_panel_label, pick};
    use super::*;
    use vijeo_ui::dialog::DialogInfo;
    use vijeo_ui::ui::UiControl;

    fn dialog(text: &str, message_box: bool, controls: &[(i32, &str)]) -> UiDialog {
        UiDialog::for_test(
            DialogInfo { title: "Vijeo".into(), text: text.into(), buttons: controls.iter().filter(|c| c.1 == "Button").map(|c| c.0.to_string()).collect(), message_box },
            controls.iter().map(|&(id, class)| UiControl { id, class: class.into(), text: String::new() }).collect(),
        )
    }

    #[test]
    fn navigator_labels() {
        assert!(navigator_label_is("1: Start", "start"));
        assert!(navigator_label_is("61: iEM_Energy", "iEM_Energy"));
        assert!(navigator_label_is("Carpeta", "carpeta"));
        assert!(!navigator_label_is("1: Start", "1"));
        assert!(!navigator_label_is("A: Start", "Start"));
    }

    #[test]
    fn device_lists() {
        let drivers: Vec<String> = ["Jbus (RTU)", "Modbus (RTU)", "Modbus Slave", "Modbus TCP/IP", "XWAY TCP/IP"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pick(&drivers, "modbus (rtu)"), Ok(1));
        assert_eq!(pick(&drivers, "Modbus TCP"), Ok(3));
        assert_eq!(pick(&drivers, "xway"), Ok(4));
        assert!(pick(&drivers, "modbus").unwrap_err().contains("ambiguo"));
        assert!(pick(&drivers, "Profibus").unwrap_err().contains("no está"));
        assert_eq!(node_name("M221_Controller [ 172.20.10.167 ]"), "M221_Controller");
        assert_eq!(node_name("ModbusRTU01 [ COM1 ]"), "ModbusRTU01");
        assert_eq!(node_name("ModbusTCP"), "ModbusTCP");
    }

    #[test]
    fn panel_labels() {
        assert_eq!(parse_panel_label("5: Panel5"), Some((5, "Panel5".to_owned())));
        assert_eq!(parse_panel_label("61: iEM_Energy"), Some((61, "iEM_Energy".to_owned())));
        assert_eq!(parse_panel_label("12: Mot ores"), Some((12, "Mot ores".to_owned())));
        assert_eq!(parse_panel_label("Base Panels"), None);
        assert_eq!(parse_panel_label("A: Start"), None);
        assert_eq!(parse_panel_label("7: "), None);
    }

    #[test]
    fn finds_families_by_prefix_only_if_unique() {
        let items: Vec<String> = ["iPC Series", "HMIGTU Series", "HMIGTUX Series", "Tablets and Smartphones"].map(String::from).to_vec();
        assert_eq!(find_family(&items, "Tablet"), Some(3));
        assert_eq!(find_family(&items, "HMIGTU Series"), Some(1), "exacto antes que prefijo");
        assert_eq!(find_family(&items, "HMIGTU"), None, "prefijo ambiguo");
        assert_eq!(find_family(&items, "HMISCU Series"), None);
    }

    #[test]
    fn known_dialogs() {
        let conversion = dialog("Opening the project will update it…", false, &[(11553, "Static"), (CONVERSION_CHECKBOX, "Button"), (6, "Button"), (7, "Button"), (9, "Button")]);
        assert!(matches!(classify(&conversion), Answer::Click(IDYES, _)));
        let target = dialog("The project was created with a Target Type that is not supported in this version", true, &[(6, "Button"), (7, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(&target), Answer::Click(IDNO, _)));
        assert_eq!(classify(&dialog("", false, &[(100, "msctls_progress32")])), Answer::Wait);
        assert_eq!(classify(&dialog("Progress", false, &[(IDCANCEL, "Button"), (100, "msctls_progress32")])), Answer::Wait, "Building All");
        let wizard = dialog("Project Name", true, &[(0xFFFF, "Static"), (WIZ_NEXT, "Button"), (WIZ_FINISH, "Button"), (IDCANCEL, "Button")]);
        assert_eq!(classify(&wizard), Answer::Wait);
        let many = dialog("You already have 3 instance(s) of Vijeo-Frame running.  You may experience slower performance", true, &[(1, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(&many), Answer::Click(IDOK, _)));
        let many_cancel = dialog("You already have 4 instance(s) of Vijeo-Frame running.", true, &[(IDCANCEL, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(&many_cancel), Answer::Click(IDCANCEL, _)));
        // Save Project en un proyecto con historial de revisiones (PROYC): comentario y Yes.
        let revision = dialog(
            "Revision History Comment: Do you wish to save the changes you made to MCP_TMP_1_2?",
            false,
            &[(6, "Button"), (2, "Button"), (7, "Button"), (REVISION_COMMENT, "Edit"), (REVISION_LABEL, "Static"), (11218, "Static")],
        );
        assert!(matches!(classify(&revision), Answer::Fill(REVISION_COMMENT, REVISION_TEXT, IDYES, _)));
        // Un Yes/No cualquiera no se contesta.
        assert_eq!(classify(&dialog("Delete everything?", true, &[(6, "Button"), (7, "Button"), (0xFFFF, "Static")])), Answer::Unknown);
    }
}
