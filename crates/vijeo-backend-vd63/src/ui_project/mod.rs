//! Project open in a normal Vijeo-Frame instance, without COM (inventory §12.10).
//!
//! COM instances always run in SoMachine mode (MSD, §12.9). Here Vijeo is launched as a normal
//! executable and driven as a user would: menu commands (`WM_COMMAND` to the main frame), each
//! command's dialogs, and the Navigator tree.
//!
//! The project lives in `Vijeo-Manager\<temp_name>` (`MCP_TMP_*`): `/Import` unpacks a copy there
//! under that name, and New Project creates it there. `save` writes to that folder and `package`
//! packs the `.vdz` with the final name (the project name is only the `.SwxCF` entry name).
//! The folder is deleted on close no matter what.

mod dialogs;
mod equipment;
mod navigator;

pub use equipment::NewEquipment;
pub use navigator::{PanelGroup, PanelTarget};

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use vijeo_ui::feedback::{feedback_lines, FeedbackReader};
use vijeo_ui::ui::{UiDialog, UiInstance};
use vijeo_core::{FeedbackLog, VijeoError, VijeoResult};

use crate::profile::UiProfile;
use crate::{feedback, vdz};
use dialogs::{mtime, sorted_buttons, Backoff};

/// How long to wait for a Copy/Cut/Paste command to finish before checking if it opened a dialog.
const EDIT_COMMAND_WAIT: Duration = Duration::from_secs(10);

/// Comment recorded by the MCP in revision history on save.
const REVISION_TEXT: &str = "Saved by Vijeo MCP";
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDYES: i32 = 6;
const IDNO: i32 = 7;

/// How long the Navigator may take to populate after opening a project.
const NAVIGATOR_FILL: Duration = Duration::from_secs(15);
/// How long the editor may take to display a panel after opening it in the Navigator.
const OPEN_PANEL_TIMEOUT: Duration = Duration::from_secs(15);

/// How long output must remain quiet after the summary line to consider the build finished.
const SETTLE: Duration = Duration::from_secs(2);
/// Same when the last summary is not recognized as the build summary (other UI language, or validation summary).
const UNRECOGNIZED_SETTLE: Duration = Duration::from_secs(20);
/// A file written by Vijeo (save, export) is considered finished once it stops changing for this long.
const FILE_SETTLE: Duration = Duration::from_secs(2);
/// Save Project with nothing dirty: timeout after which it is assumed done even if Vijeo does not rewrite the file.
const UNCHANGED_SAVE: Duration = Duration::from_secs(8);
/// Vijeo launched without a project: how long the window must stay quiet before invoking New Project.
const STARTUP_SETTLE: Duration = Duration::from_secs(5);
/// Timeout to close the project and exit Vijeo.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(20);
const OTHER_DIALOG_GRACE: Duration = Duration::from_secs(30);
/// How long a dialog may take to appear after its command is sent.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(30);
/// Export Project prepares the project before opening the file dialog: takes longer on large projects.
const EXPORT_DIALOG_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Until the project is open (includes version upgrade of the working copy).
    pub open: Duration,
    pub build: Duration,
    /// Save, export, and wizards.
    pub call: Duration,
    /// How long an unknown dialog may stay open before aborting.
    pub dialog_grace: Duration,
}

pub struct UiProject {
    ui: UiInstance,
    profile: &'static UiProfile,
    temp: String,
    workspace: PathBuf,
    t: Timeouts,
    unknown_since: Option<Instant>,
    /// Deduplicated notes for known dialogs answered by the MCP.
    notes: Vec<String>,
    /// Last panel opened via Navigator, used to avoid skipping `Enter` when two panels share a leaf name.
    active_panel: Option<navigator::OpenPanelKey>,
}

impl UiProject {
    /// Opens a copy of `vdz` under temporary name `temp` (which must not exist in `workspace`).
    pub fn open(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts, profile: &'static UiProfile) -> VijeoResult<Self> {
        Self::open_inner(frame_dir, workspace, vdz, work, temp, t, profile, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_inner(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts, profile: &'static UiProfile, save_after_open: bool) -> VijeoResult<Self> {
        let copy = work.join(format!("{temp}.vdz"));
        vdz::copy_with_project_name(vdz, &copy, temp)?;
        let ui = UiInstance::launch(&frame_dir.join("Vijeo-Frame.exe"), [std::ffi::OsStr::new("/Import"), copy.as_os_str()])?;
        let mut p = Self::new(ui, profile, workspace, temp, t);
        p.wait_open()?;
        if save_after_open {
            // The folder now holds the project (upgraded if needed): save so we can read from it.
            p.save()?;
        }
        let _ = std::fs::remove_file(&copy);
        Ok(p)
    }

    /// Creates a new project `temp` with one target (New Project wizard).
    pub fn create(frame_dir: &Path, workspace: &Path, temp: &str, target: &NewTarget, t: Timeouts, profile: &'static UiProfile) -> VijeoResult<Self> {
        let ui = UiInstance::launch(&frame_dir.join("Vijeo-Frame.exe"), std::iter::empty::<&str>())?;
        let mut p = Self::new(ui, profile, workspace, temp, t);
        // Opening the wizard immediately after the window appears causes Finish to do nothing (verified):
        // Vijeo is still initializing. Wait until the window has been quiet with no dialogs for a while.
        let mut since: Option<Instant> = None;
        p.wait_until("start Vijeo", t.open, |p| {
            if p.ui.title().is_none() || !p.ui.dialogs().is_empty() {
                since = None;
                return None;
            }
            (since.get_or_insert_with(Instant::now).elapsed() >= STARTUP_SETTLE).then_some(())
        })?;
        let wiz_name = p.profile.wiz_project_name;
        let wiz_next = p.profile.wiz_next;
        p.command(p.profile.cmd_new_project)?;
        let d = p.wait_dialog("New Project", |d| d.has_control(wiz_name))?;
        if !d.enter_text(wiz_name, temp) || !d.press(wiz_next) {
            return Err(VijeoError::Internal("failed to enter project name in New Project wizard".into()));
        }
        p.fill_target_page(target)?;
        p.wait_open()?;
        p.save()?;
        Ok(p)
    }

    fn new(ui: UiInstance, profile: &'static UiProfile, workspace: &Path, temp: &str, t: Timeouts) -> Self {
        Self { ui, profile, temp: temp.to_owned(), workspace: workspace.to_path_buf(), t, unknown_since: None, notes: Vec::new(), active_panel: None }
    }

    pub fn pid(&self) -> u32 {
        self.ui.pid()
    }

    pub fn is_alive(&mut self) -> bool {
        self.ui.is_alive()
    }

    /// Notes from known dialogs that were answered (version upgrade, model conversion, etc.).
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Project name inside Vijeo (`MCP_TMP_*`).
    pub fn temp_name(&self) -> &str {
        &self.temp
    }

    pub fn folder(&self) -> PathBuf {
        self.workspace.join(&self.temp)
    }

    /// Project `.SwxCF` as written by the last `save`.
    pub fn swx(&self) -> PathBuf {
        self.folder().join(format!("{}.SwxCF", self.temp))
    }

    fn command(&self, id: u16) -> VijeoResult<()> {
        if self.ui.command(id) {
            Ok(())
        } else {
            Err(VijeoError::Internal("Vijeo main window was not found".into()))
        }
    }

    /// Save Project: Vijeo rewrites `<temp>.SwxCF` in the project folder. Finishes when the file has
    /// remained unchanged for [`FILE_SETTLE`] and no dialogs are open; if nothing was dirty Vijeo may
    /// skip rewriting it, in which case [`UNCHANGED_SAVE`] suffices. The `*` in the title is unreliable:
    /// on Compact_Hardwired it appears right after saving, whereas on the Modbus example it disappears (verified).
    pub fn save(&mut self) -> VijeoResult<()> {
        let f = self.swx();
        let before = mtime(&f);
        let start = Instant::now();
        self.command(self.profile.cmd_save)?;
        let mut last: Option<(Option<SystemTime>, Instant)> = None;
        self.wait_until("save project", self.t.call, |p| {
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

    /// Packages the saved project to `dest` under project name `name`, atomically so no partial `.vdz` is left behind.
    pub fn package(&self, dest: &Path, name: &str) -> VijeoResult<()> {
        let dir = dest.parent().ok_or_else(|| VijeoError::invalid("save_as", "path has no parent directory"))?;
        let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("project");
        let tmp = dir.join(format!("{stem}.mcp-tmp-{}.vdz", std::process::id()));
        let r = vdz::package_vdz(&self.folder(), &self.temp, name, &tmp).and_then(|_| std::fs::rename(&tmp, dest).map_err(|e| VijeoError::io(dest, e)));
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    /// Build All. Returns raw Feedback Zone lines (including type markers).
    pub fn build(&mut self) -> VijeoResult<Vec<String>> {
        let mut reader = FeedbackReader::new(self.pid());
        let before = reader.poll().map(|s| s.to_vec()).unwrap_or_default();
        self.command(self.profile.cmd_build_all)?;
        let mut last: Option<(Vec<String>, Instant)> = None;
        // Vijeo clears the output at the start: rebuilding without changes ends with the same lines as before.
        let mut started = false;
        self.wait_until("Build All", self.t.build, |p| {
            let lines = reader.poll().unwrap_or(&[]);
            started |= lines != before.as_slice();
            let busy = !p.ui.dialogs().is_empty();
            // After the validation summary comes code generation, which may run silently for a while.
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
        let lines = feedback_lines(pid).ok_or_else(|| VijeoError::Internal(format!("failed to read Vijeo-Frame output window (Feedback Zone) (PID {pid})")))?;
        Ok(feedback::parse(&lines))
    }

    /// Export Project to `out` (`.vxml`, public XML). Vijeo creates a sibling `<name>` folder with images.
    /// Requires `SupportsXMLImportExport` in the registry; without it only `.zdat` is offered.
    pub fn export_xml(&mut self, out: &Path) -> VijeoResult<()> {
        if out.exists() {
            std::fs::remove_file(out).map_err(|e| VijeoError::io(out, e))?;
        }
        let file_type = self.profile.file_type;
        let file_name = self.profile.file_name;
        self.command(self.profile.cmd_export_project)?;
        let is_save = |d: &UiDialog| d.has_control(file_type) && d.has_control(file_name);
        let t0 = Instant::now();
        let d = self.wait_dialog_for("Export Project", EXPORT_DIALOG_TIMEOUT, is_save)?;
        tracing::info!(ms = t0.elapsed().as_millis() as u64, "Export Project dialog opened");
        let types = d.combo_items(file_type);
        let Some(i) = types.iter().position(|t| t.to_ascii_lowercase().contains("*.vxml")) else {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Unsupported {
                capability: vijeo_core::Capability::Reports,
                version: self.profile.version_label.into(),
                reason: format!(
                    "Export Project only offers {types:?}: enable HKLM\\SOFTWARE\\WOW6432Node\\Schneider Electric\\{}\\Vijeo-Frame\\Options\\SupportsXMLImportExport = 1",
                    self.profile.registry_product_key
                ),
            });
        };
        // The file type matters: Vijeo writes `.vxml` only if the selected filter is the first one (FUN_004ae510).
        if !d.select(file_type, i) || !d.set_text(file_name, "Edit", &out.to_string_lossy()) || !d.press(IDOK) {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Internal("failed to fill Export Project dialog".into()));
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

    /// Closes the project without saving and exits. Kills the process if anything goes wrong.
    fn shutdown(&mut self) {
        let name = self.temp.clone();
        let rev_comment = self.profile.revision_comment;
        if self.ui.is_alive() && self.ui.command(self.profile.cmd_close_project) {
            let start = Instant::now();
            let mut backoff = Backoff::new();
            while self.ui.is_alive() && start.elapsed() < CLOSE_TIMEOUT {
                // "Do you wish to save the changes you made to <project>?" (Yes/No/Cancel): click No.
                // With revision history enabled, this is the comment dialog rather than a MessageBox.
                let ask = |d: &UiDialog| (d.info.message_box || d.has_control(rev_comment)) && sorted_buttons(d) == [IDCANCEL, IDYES, IDNO] && d.info.text.contains(&name);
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

    /// Closes Vijeo and deletes the temporary folder. Returns a warning if deletion fails.
    pub fn close(mut self) -> Option<String> {
        self.shutdown();
        self.remove_folder()
    }

    fn remove_folder(&mut self) -> Option<String> {
        let r = vdz::remove_temp_project(&self.workspace, &self.temp).err().map(|e| format!("failed to delete temporary folder Vijeo-Manager\\{}: {e}", self.temp));
        // Already removed: prevent `Drop` from repeating it.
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

/// Target parameters for wizards, using Vijeo's displayed names (the catalog's commercial names).
#[derive(Debug, Clone)]
pub struct NewTarget {
    pub name: String,
    /// Family (`HMIGTO Series`).
    pub family: String,
    /// Model (`HMIGTO1300 (320x240)`).
    pub model: String,
    /// Display unit for modular targets (`HMIDT351 (800x480)`).
    pub display: Option<String>,
}

pub struct UiBuild {
    /// Raw lines (including type markers).
    pub lines: Vec<String>,
    pub notes: Vec<String>,
}

/// Builds a copy of `vdz` under temporary name `temp` and closes it without saving.
pub fn build_copy(frame_dir: &Path, workspace: &Path, vdz: &Path, work: &Path, temp: &str, t: Timeouts, profile: &'static UiProfile) -> VijeoResult<UiBuild> {
    let mut p = UiProject::open_inner(frame_dir, workspace, vdz, work, temp, t, profile, false)?;
    let lines = p.build();
    let mut notes = p.notes().to_vec();
    notes.extend(p.close());
    Ok(UiBuild { lines: lines?, notes })
}

#[cfg(test)]
mod tests {
    use super::dialogs::{classify, Answer};
    use super::navigator::{
        find_family, navigator_label_is, node_name, parse_panel_id_only, parse_panel_label, pick, pick_navigator_child,
        title_matches_panel,
    };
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
        assert!(pick(&drivers, "modbus").unwrap_err().contains("ambiguous"));
        assert!(pick(&drivers, "Profibus").unwrap_err().contains("is not in"));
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
        assert_eq!(parse_panel_id_only("3: "), Some(3));
        assert_eq!(parse_panel_id_only("3: Modo"), Some(3));
        assert_eq!(parse_panel_id_only("Base Panels"), None);
        assert_eq!(parse_panel_id_only("A: Start"), None);
    }

    #[test]
    fn finds_families_by_prefix_only_if_unique() {
        let items: Vec<String> = ["iPC Series", "HMIGTU Series", "HMIGTUX Series", "Tablets and Smartphones"].map(String::from).to_vec();
        assert_eq!(find_family(&items, "Tablet"), Some(3));
        assert_eq!(find_family(&items, "HMIGTU Series"), Some(1), "exact before prefix");
        assert_eq!(find_family(&items, "HMIGTU"), None, "ambiguous prefix");
        assert_eq!(find_family(&items, "HMISCU Series"), None);
    }

    #[test]
    fn known_dialogs() {
        let p = &crate::profile::VD63_UI_PROFILE;
        let conversion = dialog("Opening the project will update it…", false, &[(11553, "Static"), (p.conversion_checkbox, "Button"), (6, "Button"), (7, "Button"), (9, "Button")]);
        assert!(matches!(classify(p, &conversion), Answer::Click(IDYES, _)));
        let target = dialog("The project was created with a Target Type that is not supported in this version", true, &[(6, "Button"), (7, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(p, &target), Answer::Click(IDNO, _)));
        assert_eq!(classify(p, &dialog("", false, &[(100, "msctls_progress32")])), Answer::Wait);
        assert_eq!(classify(p, &dialog("Progress", false, &[(IDCANCEL, "Button"), (100, "msctls_progress32")])), Answer::Wait, "Building All");
        let wizard = dialog("Project Name", true, &[(0xFFFF, "Static"), (p.wiz_next, "Button"), (p.wiz_finish, "Button"), (IDCANCEL, "Button")]);
        assert_eq!(classify(p, &wizard), Answer::Wait);
        let many = dialog("You already have 3 instance(s) of Vijeo-Frame running.  You may experience slower performance", true, &[(1, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(p, &many), Answer::Click(IDOK, _)));
        let many_cancel = dialog("You already have 4 instance(s) of Vijeo-Frame running.", true, &[(IDCANCEL, "Button"), (0xFFFF, "Static")]);
        assert!(matches!(classify(p, &many_cancel), Answer::Click(IDCANCEL, _)));
        // Save Project on a project with revision history enabled (PROYC): comment and Yes.
        let revision = dialog(
            "Revision History Comment: Do you wish to save the changes you made to MCP_TMP_1_2?",
            false,
            &[(6, "Button"), (2, "Button"), (7, "Button"), (p.revision_comment, "Edit"), (p.revision_label, "Static"), (11218, "Static")],
        );
        assert!(matches!(classify(p, &revision), Answer::Fill(id, REVISION_TEXT, IDYES, _) if id == p.revision_comment));
        // Arbitrary Yes/No dialogs are not answered automatically.
        assert_eq!(classify(p, &dialog("Delete everything?", true, &[(6, "Button"), (7, "Button"), (0xFFFF, "Static")])), Answer::Unknown);
    }

    #[test]
    fn panel_group_parsing_and_localized_navigator_nodes() {
        let p = &crate::profile::VD63_UI_PROFILE;
        assert_eq!(PanelGroup::parse("base"), Some(PanelGroup::Base));
        assert_eq!(PanelGroup::parse("Base Panels"), Some(PanelGroup::Base));
        assert_eq!(PanelGroup::parse("Paneles base"), Some(PanelGroup::Base));
        assert_eq!(PanelGroup::parse("popup"), Some(PanelGroup::Popup));
        assert_eq!(PanelGroup::parse("Popup Windows"), Some(PanelGroup::Popup));
        assert_eq!(PanelGroup::parse("Ventanas emergentes"), Some(PanelGroup::Popup));
        assert_eq!(PanelGroup::parse("master"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("Master Panels"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("model"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("Model Panels"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("template"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("Template Panels"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("Paneles principales"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("modelos"), Some(PanelGroup::Master));
        assert_eq!(PanelGroup::parse("unknown"), None);

        let base_nodes = PanelGroup::Base.navigator_nodes(p);
        assert_eq!(base_nodes[0], "Base Panels");
        assert!(base_nodes.contains(&"Paneles base"));

        let master_nodes = PanelGroup::Master.navigator_nodes(p);
        assert_eq!(master_nodes[0], "Master Panels");
        assert!(master_nodes.contains(&"Paneles principales"));
        assert!(master_nodes.contains(&"Ecrans modèles"));

        let popup_nodes = PanelGroup::Popup.navigator_nodes(p);
        assert_eq!(popup_nodes[0], "Popup Windows");
        assert!(popup_nodes.contains(&"Ventanas emergentes"));
        assert!(popup_nodes.contains(&"Ventana emergente"));
    }

    #[test]
    fn panel_target_navigator_segments_and_display_paths() {
        let base = PanelTarget {
            group: PanelGroup::Base,
            window: None,
            folders: vec!["SET5".into(), "MT".into()],
            name: "Unifilar_SET5".into(),
            panel_id: Some(42),
        };
        assert_eq!(
            base.navigator_segments(),
            vec![("SET5".into(), None), ("MT".into(), None), ("Unifilar_SET5".into(), Some(42))]
        );
        assert_eq!(base.display_path(), r"BP:\SET5\MT\Unifilar_SET5");

        let master = PanelTarget {
            group: PanelGroup::Master,
            window: None,
            folders: vec!["Banners".into()],
            name: "Modelo_Gral_SET5".into(),
            panel_id: Some(1_000_005),
        };
        assert_eq!(
            master.navigator_segments(),
            vec![("Banners".into(), None), ("Modelo_Gral_SET5".into(), Some(1_000_005))]
        );
        assert_eq!(master.display_path(), r"Banners\Modelo_Gral_SET5");

        let popup = PanelTarget {
            group: PanelGroup::Popup,
            window: Some(("Consola_SET5".into(), 4)),
            folders: vec!["Modo".into()],
            name: "Panel1".into(),
            panel_id: Some(10_004),
        };
        assert_eq!(
            popup.navigator_segments(),
            vec![("Consola_SET5".into(), Some(4)), ("Modo".into(), None), ("Panel1".into(), Some(10_004))]
        );
        assert_eq!(popup.display_path(), r"Consola_SET5\Modo\Panel1");
    }

    #[test]
    fn navigator_child_matching_prefers_exact_id() {
        let children = vec![
            (10isize, "10001: Panel1".to_owned()),
            (20isize, "10002: Panel1".to_owned()),
            (30isize, "1000001 : Modelo_Gral".to_owned()),
            (40isize, "Standard".to_owned()),
            (50isize, "3: ".to_owned()),
        ];
        assert_eq!(pick_navigator_child(&children, "Panel1", Some(10_002)), Some(20));
        assert_eq!(pick_navigator_child(&children, "Panel1", Some(10_001)), Some(10));
        assert_eq!(pick_navigator_child(&children, "Modelo_Gral", Some(1_000_001)), Some(30));
        assert_eq!(pick_navigator_child(&children, "Standard", Some(1_000_002)), Some(40));
        assert_eq!(pick_navigator_child(&children, "", Some(3)), Some(50));
        assert_eq!(parse_panel_label("1000001 : Modelo_Gral"), Some((1_000_001, "Modelo_Gral".into())));
    }

    #[test]
    fn mdi_title_matching_across_base_master_and_popup_panels() {
        // Base panels
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Start - Language1]", "Target1", PanelGroup::Base, None, "Start", Some(1)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Start]", "Target1", PanelGroup::Base, None, "Start", Some(1)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Start - Language1 *]", "Target1", PanelGroup::Base, None, "Start", Some(1)));
        assert!(!title_matches_panel("Proj - Vijeo-Frame - [Target1 - Start1 - Language1]", "Target1", PanelGroup::Base, None, "Start", Some(1)));
        assert!(!title_matches_panel("Proj - Vijeo-Frame - [Target2 - Start - Language1]", "Target1", PanelGroup::Base, None, "Start", Some(1)));

        // Master / Model panels
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Modelo_Gral_SET5 - Spanish]", "Target1", PanelGroup::Master, None, "Modelo_Gral_SET5", Some(1_000_005)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - 1000005: Modelo_Gral_SET5 - Spanish]", "Target1", PanelGroup::Master, None, "Modelo_Gral_SET5", Some(1_000_005)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Master Panels - Modelo_Gral_SET5 - Spanish]", "Target1", PanelGroup::Master, None, "Modelo_Gral_SET5", Some(1_000_005)));

        // Popup window panels (all possible Vijeo title formats)
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Popup Windows - Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Ventanas emergentes - Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Consola1 - Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Consola1:Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(title_matches_panel("Proj - Vijeo-Frame - [Target1 - Consola1\\Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        // Reject another popup window with the same leaf panel name when window appears in title
        assert!(!title_matches_panel("Proj - Vijeo-Frame - [Target1 - Consola2 - Panel1 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
        assert!(!title_matches_panel("Proj - Vijeo-Frame - [Target1 - Panel10 - Spanish]", "Target1", PanelGroup::Popup, Some("Consola1"), "Panel1", Some(10_001)));
    }
}
