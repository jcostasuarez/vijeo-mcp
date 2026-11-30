//! Navigator tree operations, target wizards, variable import, and panel editor automation.

use std::path::Path;
use std::time::{Duration, Instant};

use vijeo_core::{VijeoError, VijeoResult};
use vijeo_ui::clipboard;
use vijeo_ui::feedback::FeedbackReader;
use vijeo_ui::tree::{RemoteTree, TreeItem};
use vijeo_ui::ui::UiDialog;

use crate::objects;

use super::dialogs::{sorted_buttons, wait_items_update, Backoff};
use super::{
    NewTarget, UiProject, DIALOG_TIMEOUT, EDIT_COMMAND_WAIT, IDCANCEL, IDNO, IDOK, IDYES,
    NAVIGATOR_FILL, OPEN_PANEL_TIMEOUT,
};

impl UiProject {
    /// Fills out the target page of the wizard (New Project / New Target) and clicks Finish.
    pub(super) fn fill_target_page(&mut self, target: &NewTarget) -> VijeoResult<()> {
        let ui = self.profile;
        let page = |d: &UiDialog| d.has_control(ui.wiz_target_type) && d.has_control(ui.wiz_model);
        // All wizard pages exist from the start: the target page is the one whose combo box is populated.
        let d = self.wait_dialog("target wizard", |d| page(d) && !d.combo_items(ui.wiz_target_type).is_empty())?;
        let fail = |d: &UiDialog, why: String| {
            let _ = d.press(IDCANCEL);
            Err(VijeoError::invalid("model", why))
        };
        let types = d.combo_items(ui.wiz_target_type);
        let Some(ti) = find_family(&types, &target.family) else {
            return fail(&d, format!("Vijeo wizard does not offer family \"{}\" (available: {})", target.family, types.join(", ")));
        };
        let before_models = d.combo_items(ui.wiz_model);
        if !d.select(ui.wiz_target_type, ti) {
            return fail(&d, "failed to select family in wizard".into());
        }
        let models = wait_items_update(&before_models, Duration::from_millis(500), Duration::from_millis(120), || d.combo_items(ui.wiz_model));
        let Some(mi) = find_item(&models, &target.model) else {
            return fail(&d, format!("Vijeo wizard does not offer model \"{}\" under {} (available: {})", target.model, target.family, models.join(", ")));
        };
        if !d.select(ui.wiz_model, mi) {
            return fail(&d, "failed to select model in wizard".into());
        }
        if let Some(display) = &target.display {
            // Display unit for modular targets is another combo on the same page: wait for it to appear/update.
            let start = Instant::now();
            let mut backoff = Backoff::new();
            let found = loop {
                let hit = d
                    .controls
                    .iter()
                    .filter(|c| c.class.eq_ignore_ascii_case("ComboBox") && ![ui.wiz_target_type, ui.wiz_model].contains(&c.id))
                    .find_map(|c| d.combo_items(c.id).iter().position(|x| x.eq_ignore_ascii_case(display)).map(|i| (c.id, i)));
                if hit.is_some() || start.elapsed() >= Duration::from_millis(500) {
                    break hit;
                }
                backoff.sleep();
            };
            let Some((id, di)) = found else {
                return fail(&d, format!("Vijeo wizard does not offer display \"{display}\" for {}", target.model));
            };
            if !d.select(id, di) {
                return fail(&d, "failed to select display in wizard".into());
            }
        }
        if !d.enter_text(ui.wiz_target_name, &target.name) || !d.press(ui.wiz_finish) {
            return fail(&d, "failed to complete wizard".into());
        }
        self.wait_until("target wizard", self.t.call, |p| p.ui.dialogs().iter().all(|d| !page(d)).then_some(()))
    }

    /// Runs the New Target wizard. Vijeo may adjust the name; the caller verifies the result.
    pub fn add_target(&mut self, target: &NewTarget) -> VijeoResult<()> {
        self.command(self.profile.cmd_new_target)?;
        self.fill_target_page(target)?;
        self.save()
    }

    pub(super) fn tree(&self) -> VijeoResult<RemoteTree> {
        RemoteTree::find(self.pid(), self.profile.navigator_tree).ok_or_else(|| VijeoError::Internal("Vijeo Navigator tree was not found".into()))
    }

    /// Targets in Navigator order. Right after opening a project, the tree takes a moment to populate.
    pub fn target_items(&self) -> VijeoResult<Vec<(TreeItem, String)>> {
        let tree = self.tree()?;
        let start = Instant::now();
        let mut backoff = Backoff::new();
        let root = loop {
            if let Some(r) = tree.root() {
                break r;
            }
            if start.elapsed() >= NAVIGATOR_FILL {
                return Err(VijeoError::Internal("Vijeo Navigator is empty".into()));
            }
            backoff.sleep();
        };
        Ok(tree.children(root).into_iter().filter_map(|i| tree.text(i).map(|t| (i, t))).collect())
    }

    pub(super) fn target_item(&self, name: &str) -> VijeoResult<TreeItem> {
        self.target_items()?.into_iter().find(|(_, t)| t.eq_ignore_ascii_case(name)).map(|(i, _)| i).ok_or_else(|| VijeoError::TargetNotFound(name.to_owned()))
    }

    /// Indented Navigator labels under the target up to `depth` levels (for diagnosing `open_panel`).
    pub fn navigator_outline(&self, target: &str, depth: usize) -> VijeoResult<Vec<String>> {
        let mut out: Vec<String> = RemoteTree::describe_all(self.pid()).into_iter().map(|(id, visible, roots)| format!("tree {id} visible={visible}: {roots:?}")).collect();
        let tree = self.tree()?;
        let start = self.target_item(target).map_err(|e| VijeoError::Internal(format!("{e}; {}", out.join(" | "))))?;
        let mut stack = vec![(start, 0usize)];
        while let Some((item, level)) = stack.pop() {
            out.push(format!("{}{}", "  ".repeat(level), tree.text(item).unwrap_or_default()));
            if level < depth {
                tree.expand(item);
                stack.extend(tree.children(item).into_iter().rev().map(|c| (c, level + 1)));
            }
        }
        Ok(out)
    }

    /// Selects `node` (direct child of the target) in the Navigator: Variable menu commands
    /// act on the selected target.
    fn select_target_node(&self, target: &str, node: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        tree.expand(titem);
        let item = tree
            .children(titem)
            .into_iter()
            .find(|&c| tree.text(c).is_some_and(|t| t.eq_ignore_ascii_case(node)))
            .ok_or_else(|| VijeoError::Internal(format!("node \"{node}\" not found under \"{target}\" in the Navigator")))?;
        if !tree.focus(item) {
            return Err(VijeoError::Internal(format!("failed to select \"{target} › {node}\" in the Navigator")));
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    }

    /// Import Variables (`0xC419`) from a comma-delimited CSV into the target and save. Returns what
    /// Vijeo wrote to the output window (`14 variables were imported.`, `Import complete.`).
    pub fn import_variables(&mut self, target: &str, csv: &Path, overwrite: bool) -> VijeoResult<String> {
        let ui = self.profile;
        self.select_target_node(target, "Variables")?;
        self.command(ui.cmd_import_variables)?;
        let is_import = |d: &UiDialog| d.has_control(ui.file_name) && d.has_control(ui.import_delimiter);
        let d = self.wait_dialog("Import Variables", is_import)?;
        let types = d.combo_items(ui.file_type);
        let csv_type = types.iter().position(|t| t.to_ascii_lowercase().contains("*.csv"));
        let delimiter = d.combo_items(ui.import_delimiter).iter().position(|t| t.contains("Comma"));
        let ok = match (csv_type, delimiter) {
            (Some(t), Some(c)) => {
                d.select(ui.file_type, t)
                    && d.select(ui.import_delimiter, c)
                    && d.click(if overwrite { ui.import_overwrite } else { ui.import_keep_existing })
                    && d.set_text(ui.file_name, "Edit", &csv.to_string_lossy())
            }
            _ => false,
        };
        if !ok || !d.press(IDOK) {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Internal(format!("failed to fill Import Variables dialog (types: {types:?})")));
        }
        // The help mentions a final popup, but 6.3 only writes to the output window: `Importing variables
        // from <csv>...`, `<n> variables were imported.`, and `Import complete.`, or `Import operation halted. …`
        // (in which case nothing is imported).
        let mut reader = FeedbackReader::new(self.pid());
        let file = csv.to_string_lossy().to_lowercase();
        let mut report = move || -> Option<Vec<String>> {
            let lines = reader.poll()?;
            let start = lines.iter().rposition(|l| l.to_lowercase().contains("importing variables from") && l.to_lowercase().contains(&file))?;
            let tail: Vec<String> = lines[start..].iter().map(|l| l.trim().to_owned()).collect();
            tail.iter().any(|l| l.contains("Import complete") || l.contains("halted")).then_some(tail)
        };
        let lines = self.wait_until("Import Variables", self.t.call, |_| report())?;
        self.wait_until("Import Variables", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()))?;
        if let Some(why) = lines.iter().find(|l| l.contains("halted")) {
            return Err(VijeoError::invalid("csv", format!("Vijeo imported nothing: {why}")));
        }
        self.save()?;
        Ok(lines.join("\n"))
    }

    /// Diagnostic helper: selects `node` (direct child of the target) in the Navigator, sends menu command
    /// `cmd`, and returns the controls of every dialog that opens (id, class, text, and combo box items).
    /// Closes the dialogs with Cancel.
    pub fn probe_command(&mut self, target: &str, node: &str, cmd: u16) -> VijeoResult<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        self.select_target_node(target, node)?;
        self.command(cmd)?;
        let start = Instant::now();
        let mut backoff = Backoff::new();
        while self.ui.dialogs().is_empty() && start.elapsed() < DIALOG_TIMEOUT {
            backoff.sleep();
        }
        std::thread::sleep(Duration::from_millis(800));
        for d in self.ui.dialogs() {
            out.push(format!("dialog \"{}\" message_box={} text={:?}", d.info.title, d.info.message_box, d.info.text));
            for c in &d.controls {
                let items = if c.class.eq_ignore_ascii_case("ComboBox") { format!(" {:?}", d.combo_items(c.id)) } else { String::new() };
                out.push(format!("  {} {} {:?}{items}", c.id, c.class, c.text));
            }
            let _ = d.click(IDCANCEL);
        }
        // Let the cancelled dialog finish closing before continuing.
        let _ = self.wait_until("close dialog", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
        Ok(out)
    }

    /// Creates a base panel in the target: New Panel (`0xC065`) with "Base Panels" selected in the Navigator.
    /// Vijeo creates it immediately, with no dialog, as `<n>: Panel<n>` (n = next free PanelID) and opens it in the
    /// editor (verified live). If `name` is given, renames it by editing its label; if Vijeo rejects the name, the
    /// newly created panel is deleted and Vijeo's error text is returned. Returns `(PanelID, final_name)`.
    ///
    /// With `popup`, creates a popup window: "Insert" (`0xC066`, New Popup Window) with "Popup Windows" selected
    /// similarly creates `<n>: Window<n>` (n = WindowID) containing `<10000+n>: Panel<…>` (verified live,
    /// Modbus example: `2: Window1` with `10002: Panel2`); renames the window and returns `(WindowID, name)`.
    pub fn new_panel(&mut self, target: &str, name: Option<&str>, popup: bool) -> VijeoResult<(u32, String)> {
        let ui = self.profile;
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let group = if popup { ui.popup_windows_node } else { ui.base_panels_node };
        let bp = self.group_item(&tree, titem, group).ok_or_else(|| VijeoError::Internal(format!("\"{group}\" not found under \"{target}\" in the Navigator")))?;
        tree.expand(bp);
        let before: Vec<TreeItem> = tree.children(bp);
        if !tree.focus(bp) {
            return Err(VijeoError::Internal(format!("failed to select \"{target} › {group}\" in the Navigator")));
        }
        std::thread::sleep(Duration::from_millis(100));
        self.sync_command("create panel", if popup { ui.cmd_insert } else { ui.cmd_new_panel })?;
        let (item, label) = self
            .wait_until("create panel", self.t.call, |p| {
                let tree = p.tree().ok()?;
                tree.expand(bp);
                tree.children(bp).into_iter().find(|c| !before.contains(c)).and_then(|c| tree.text(c).map(|t| (c, t)))
            })?;
        let (id, created) = parse_panel_label(&label).ok_or_else(|| VijeoError::Internal(format!("unrecognized panel label in Navigator: \"{label}\"")))?;
        let mut got = created.clone();
        if let Some(want) = name.filter(|n| *n != created) {
            let tree = self.tree()?;
            let renamed = tree.rename(item, want);
            let refused = self.wait_after_rename(&tree, item, |l| parse_panel_label(l).is_some_and(|(_, n)| n == want));
            let why = match refused {
                Some(d) => {
                    let text = d.info.text.clone();
                    let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                    Some(format!("Vijeo rejected \"{want}\": {text}"))
                }
                None if !renamed => Some(format!("failed to edit label of \"{created}\" in the Navigator")),
                None => None,
            };
            got = tree.text(item).and_then(|l| parse_panel_label(&l)).map(|(_, n)| n).unwrap_or_default();
            if let Some(why) = why.or_else(|| (got != want).then(|| format!("Vijeo kept the name \"{got}\" instead of \"{want}\""))) {
                let undone = self.delete_panel_item(item, &got);
                let tail = match undone {
                    Ok(()) => format!("; deleted newly created panel \"{created}\""),
                    Err(e) => format!("; panel remained created as \"{got}\" and could not be deleted: {e}"),
                };
                self.save()?;
                return Err(VijeoError::invalid("name", format!("{why}{tail}")));
            }
        }
        self.save()?;
        Ok((id, got))
    }

    /// Navigator node for a screen: "Base Panels" or "Popup Windows" › folders › `<n>: <name>`.
    fn screen_item(&self, target: &str, popup: bool, path: &str) -> VijeoResult<TreeItem> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let group = if popup { self.profile.popup_windows_node } else { self.profile.base_panels_node };
        let mut item = self.group_item(&tree, titem, group).ok_or_else(|| VijeoError::Internal(format!("\"{group}\" not found under \"{target}\" in the Navigator")))?;
        for seg in path.split('\\') {
            tree.expand(item);
            item = tree
                .children(item)
                .into_iter()
                .find(|&c| tree.text(c).is_some_and(|t| navigator_label_is(&t, seg)))
                .ok_or_else(|| VijeoError::Internal(format!("\"{seg}\" of \"{path}\" was not found in the Navigator")))?;
        }
        Ok(item)
    }

    /// Renames a base panel or popup window by editing its label in the Navigator (F2, like
    /// [`Self::new_panel`]); a Vijeo alert becomes an error with its text. The numeric prefix (`21: `) does not change. Saves.
    pub fn rename_screen(&mut self, target: &str, popup: bool, path: &str, new: &str) -> VijeoResult<String> {
        let item = self.screen_item(target, popup, path)?;
        let tree = self.tree()?;
        let ok = tree.rename(item, new);
        if let Some(d) = self.wait_after_rename(&tree, item, |l| parse_panel_label(l).is_some_and(|(_, n)| n == new)) {
            let text = d.info.text.clone();
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid("new_name", format!("Vijeo rejected \"{new}\": {text}")));
        }
        let got = tree.text(item).and_then(|l| parse_panel_label(&l)).map(|(_, n)| n).unwrap_or_default();
        if !ok || got != new {
            return Err(VijeoError::Internal(format!("Vijeo kept the name \"{got}\" instead of \"{new}\"")));
        }
        self.save()?;
        Ok(got)
    }

    /// Deletes a base panel or popup window (and its panels): Delete key in the Navigator and Yes in
    /// "Delete Panel" / "Delete Popup Window" (`You are about to delete [21 : RFID_1]`). Saves.
    pub fn delete_screen(&mut self, target: &str, popup: bool, path: &str) -> VijeoResult<()> {
        let item = self.screen_item(target, popup, path)?;
        let name = path.rsplit('\\').next().unwrap_or(path).to_owned();
        self.delete_panel_item(item, &name)?;
        self.save()
    }

    /// Deletes a panel from the Navigator: Delete key and Yes on the confirmation naming the panel.
    fn delete_panel_item(&mut self, item: TreeItem, name: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        if !tree.press_delete(item) {
            return Err(VijeoError::Internal(format!("failed to select \"{name}\" in the Navigator")));
        }
        let lower = name.to_lowercase();
        let confirm = move |d: &UiDialog| sorted_buttons(d) == [IDYES, IDNO] && d.info.text.to_lowercase().contains(&lower);
        let d = self.wait_dialog("delete panel", confirm)?;
        d.click(IDYES);
        // An alert after Yes (Vijeo refused to delete it) becomes an error with its text.
        let r = self.wait_until("delete panel", self.t.call, |p| {
            let warning = p.ui.dialogs().into_iter().find(|d| d.info.message_box && !d.info.text.contains("You are about to delete"));
            if let Some(d) = warning {
                let text = d.info.text.clone();
                let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                return Some(Err(text));
            }
            p.tree().ok().filter(|t| t.text(item).is_none()).map(|_| Ok(()))
        })?;
        r.map_err(|text| VijeoError::invalid("panel", format!("Vijeo did not delete \"{name}\": {text}")))
    }

    /// Diagnostic helper: selects `path` under the target (each label starts with the segment to ignore
    /// ` [ 172.20.10.167 ]`), sends `cmd`, and describes all opened dialogs (including combos and lists); cancels them.
    pub fn probe_node_command(&mut self, target: &str, path: &[&str], cmd: u16) -> VijeoResult<Vec<String>> {
        let tree = self.tree()?;
        let mut item = self.target_item(target)?;
        for seg in path {
            tree.expand(item);
            let s = seg.to_lowercase();
            item = tree.children(item).into_iter().find(|&c| tree.text(c).is_some_and(|t| t.to_lowercase().starts_with(&s))).ok_or_else(|| VijeoError::Internal(format!("\"{seg}\" not found in {path:?}")))?;
        }
        let mut out = vec![format!("selected {:?} focus={}", tree.text(item), tree.focus(item))];
        std::thread::sleep(Duration::from_millis(500));
        self.command(cmd)?;
        let start = Instant::now();
        let mut backoff = Backoff::new();
        while self.ui.dialogs().is_empty() && start.elapsed() < Duration::from_secs(8) {
            backoff.sleep();
        }
        std::thread::sleep(Duration::from_millis(800));
        for d in self.ui.dialogs() {
            out.push(format!("dialog \"{}\" message_box={} text={:?}", d.info.title, d.info.message_box, d.info.text));
            for c in &d.controls {
                let items = if c.class.eq_ignore_ascii_case("ComboBox") {
                    format!(" {:?}", d.combo_items(c.id))
                } else if c.class.eq_ignore_ascii_case("ListBox") {
                    format!(" {:?}", d.list_items(c.id))
                } else if c.class.eq_ignore_ascii_case("Edit") {
                    format!(" = {:?}", d.text_of(c.id, "Edit"))
                } else {
                    String::new()
                };
                out.push(format!("  {} {} {:?}{items}", c.id, c.class, c.text));
            }
            let _ = d.click(IDCANCEL);
        }
        let _ = self.wait_until("close dialog", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
        Ok(out)
    }

    /// Renames a Navigator node (driver or equipment) by editing its label; a Vijeo alert is an error.
    pub(super) fn rename_node(&mut self, item: TreeItem, want: &str, field: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let ok = tree.rename(item, want);
        if let Some(d) = self.wait_after_rename(&tree, item, |t| node_name(t) == want) {
            let text = d.info.text.clone();
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid(field, format!("Vijeo rejected \"{want}\": {text}")));
        }
        let got = tree.text(item).map(|t| node_name(&t)).unwrap_or_default();
        if !ok || got != want {
            return Err(VijeoError::invalid(field, format!("Vijeo kept the name \"{got}\" instead of \"{want}\"")));
        }
        Ok(())
    }

    /// Deletes a Navigator node (driver or equipment): Delete key and Yes on confirmation.
    pub(super) fn delete_node(&mut self, item: TreeItem) -> VijeoResult<()> {
        let tree = self.tree()?;
        if !tree.press_delete(item) {
            return Err(VijeoError::Internal("failed to select node in the Navigator".into()));
        }
        let d = self.wait_dialog("delete", |d| sorted_buttons(d) == [IDYES, IDNO])?;
        d.click(IDYES);
        self.wait_until("delete", self.t.call, |p| p.tree().ok().filter(|t| t.text(item).is_none()).map(|_| ()))
    }

    /// Navigator node grouping the target's base panels.
    fn base_panels_item(&self, tree: &RemoteTree, target: TreeItem) -> Option<TreeItem> {
        self.group_item(tree, target, self.profile.base_panels_node)
    }

    /// Navigator `group` node (`Base Panels`, `Popup Windows`) within the first three levels under the target.
    fn group_item(&self, tree: &RemoteTree, target: TreeItem, group: &str) -> Option<TreeItem> {
        let mut level = vec![target];
        for _ in 0..3 {
            let mut next = Vec::new();
            for item in level {
                tree.expand(item);
                for c in tree.children(item) {
                    if tree.text(c).is_some_and(|t| t.eq_ignore_ascii_case(group)) {
                        return Some(c);
                    }
                    next.push(c);
                }
            }
            level = next;
        }
        None
    }

    /// Opens base panel `path` (`Folder\Panel`) of the target via Enter in the Navigator (equivalent to double-click).
    /// Finishes when the frame title shows the active panel (`… - [<target> - <panel> - <language>]`).
    pub fn open_panel(&mut self, target: &str, path: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let mut item = self.base_panels_item(&tree, titem).ok_or_else(|| VijeoError::Internal(format!("base panels node not found under \"{target}\" in the Navigator")))?;
        for seg in path.split('\\') {
            tree.expand(item);
            item = tree
                .children(item)
                .into_iter()
                .find(|&c| tree.text(c).is_some_and(|t| navigator_label_is(&t, seg)))
                .ok_or_else(|| VijeoError::Internal(format!("\"{seg}\" of \"{path}\" was not found in the Navigator")))?;
        }
        let panel = path.rsplit('\\').next().unwrap_or(path);
        let active = format!("[{target} - {panel}").to_lowercase();
        let shown = |p: &Self| {
            p.ui.title().is_some_and(|t| {
                let t = t.to_lowercase();
                t.contains(&format!("{active} - ")) || t.contains(&format!("{active}]"))
            })
        };
        if shown(self) {
            return Ok(());
        }
        if !tree.press_enter(item) {
            return Err(VijeoError::Internal(format!("failed to select \"{path}\" in the Navigator")));
        }
        let r = self.wait_until("open panel", OPEN_PANEL_TIMEOUT, |p| shown(p).then_some(()));
        r.map_err(|e| match e {
            VijeoError::Timeout { .. } => VijeoError::Internal(format!("Vijeo did not open \"{path}\" (window title: {:?})", self.ui.title().unwrap_or_default())),
            e => e,
        })
    }

    /// Sends a menu command and waits for Vijeo to finish it. If it does not return within [`EDIT_COMMAND_WAIT`]
    /// (a modal dialog, or a large paste), answers known dialogs and waits until Vijeo becomes responsive again.
    fn sync_command(&mut self, op: &str, id: u16) -> VijeoResult<()> {
        if self.ui.command_sync(id, EDIT_COMMAND_WAIT) {
            return self.handle_dialogs(&|_| false);
        }
        self.wait_until(op, self.t.call, |p| (p.ui.dialogs().is_empty() && p.ui.responsive()).then_some(()))
    }

    /// Gives focus to the open panel editor: Copy/Cut/Paste apply to whatever has focus.
    fn focus_document(&mut self) -> VijeoResult<()> {
        if self.ui.focus_active_document() {
            std::thread::sleep(Duration::from_millis(50));
            Ok(())
        } else {
            Err(VijeoError::Internal("no panel is open in the Vijeo editor".into()))
        }
    }

    /// Opens the panel and copies (or cuts, if `cut` is true) all of its objects: Select All + Copy/Cut with
    /// focus in the editor. Returns the object clipboard payload, or `None` if the panel has no objects.
    /// Leaves the clipboard holding that payload; the caller saves and restores the user's clipboard.
    pub fn copy_objects(&mut self, target: &str, path: &str, cut: bool) -> VijeoResult<Option<Vec<u8>>> {
        self.open_panel(target, path)?;
        self.focus_document()?;
        let fmt = clipboard::format(objects::CLIPBOARD_FORMAT);
        clipboard::clear().map_err(VijeoError::Internal)?;
        let ui = self.profile;
        self.sync_command("select objects", ui.cmd_select_all)?;
        let (op, cmd) = if cut { ("cut objects", ui.cmd_cut) } else { ("copy objects", ui.cmd_copy) };
        self.sync_command(op, cmd)?;
        if clipboard::has_format(clipboard::format(objects::PANEL_CLIPBOARD_FORMAT)) {
            return Err(VijeoError::Internal("Vijeo copied the entire panel instead of its objects (focus was in the Navigator)".into()));
        }
        if !clipboard::has_format(fmt) {
            return Ok(None);
        }
        let bytes = clipboard::get_ole(fmt).map_err(VijeoError::Internal)?;
        bytes.map(Some).ok_or_else(|| VijeoError::Internal(format!("Vijeo advertised {} but did not provide data", objects::CLIPBOARD_FORMAT)))
    }

    /// Pastes `cfb` (object clipboard payload) into the currently open panel in the editor.
    pub fn paste_objects(&mut self, cfb: &[u8]) -> VijeoResult<()> {
        self.focus_document()?;
        clipboard::set(clipboard::format(objects::CLIPBOARD_FORMAT), cfb).map_err(VijeoError::Internal)?;
        self.sync_command("paste objects", self.profile.cmd_paste)
    }

    /// Renames the target by editing its label in the Navigator. Returns the resulting name.
    pub fn rename_target(&mut self, old: &str, new: &str) -> VijeoResult<String> {
        let item = self.target_item(old)?;
        let tree = self.tree()?;
        if !tree.rename(item, new) {
            return Err(VijeoError::Internal(format!("failed to edit name of \"{old}\" in the Navigator")));
        }
        // An invalid name opens an alert: dismiss it and report its message.
        if let Some(d) = self.wait_after_rename(&tree, item, |t| t == new) {
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid("new_name", format!("Vijeo rejected \"{new}\": {}", d.info.text)));
        }
        self.handle_dialogs(&|_| false)?;
        let got = tree.text(item).unwrap_or_default();
        self.save()?;
        Ok(got)
    }

    /// Deletes the target: Delete key in the Navigator and Yes on "Delete Target".
    pub fn delete_target(&mut self, name: &str) -> VijeoResult<()> {
        let item = self.target_item(name)?;
        if !self.tree()?.press_delete(item) {
            return Err(VijeoError::Internal(format!("failed to select \"{name}\" in the Navigator")));
        }
        let lower = name.to_lowercase();
        let confirm = move |d: &UiDialog| sorted_buttons(d) == [IDYES, IDNO] && d.info.text.to_lowercase().contains(&lower);
        let d = self.wait_dialog("Delete Target", confirm)?;
        d.click(IDYES);
        self.wait_until("delete target", self.t.call, |p| p.target_items().ok().filter(|ts| !ts.iter().any(|(_, t)| t.eq_ignore_ascii_case(name))).map(|_| ()))?;
        self.save()
    }
}

/// Picks an item from a Vijeo list: exact case-insensitive match, or otherwise the unique substring match.
pub(super) fn pick(items: &[String], want: &str) -> Result<usize, String> {
    let w = want.trim().to_lowercase();
    if let Some(i) = items.iter().position(|x| x.trim().to_lowercase() == w) {
        return Ok(i);
    }
    let hits: Vec<usize> = items.iter().enumerate().filter(|(_, x)| !w.is_empty() && x.to_lowercase().contains(&w)).map(|(i, _)| i).collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        [] => Err(format!("\"{want}\" is not in {items:?}")),
        _ => Err(format!("\"{want}\" is ambiguous: {:?}", hits.iter().map(|&i| &items[i]).collect::<Vec<_>>())),
    }
}

/// Name of a driver or equipment in the Navigator, without Vijeo's trailing address suffix (`M221 [ 172.20.10.167 ]`).
pub(super) fn node_name(label: &str) -> String {
    label.split(" [").next().unwrap_or(label).trim().to_owned()
}

/// PanelID and name from a base panel label in the Navigator (`5: Panel5` → `(5, "Panel5")`).
pub(super) fn parse_panel_label(label: &str) -> Option<(u32, String)> {
    let (id, name) = label.split_once(": ")?;
    Some((id.trim().parse().ok()?, name.trim().to_owned())).filter(|(_, n)| !n.is_empty())
}

/// Checks whether a Navigator node label matches `name`: base panels are prefixed with their number (`1: Start`).
pub(super) fn navigator_label_is(label: &str, name: &str) -> bool {
    let bare = match label.split_once(": ") {
        Some((id, rest)) if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => label,
    };
    bare.trim().eq_ignore_ascii_case(name.trim())
}

/// Finds an item in a wizard combo: exact match, or otherwise the unique `want (…)` prefix match
/// (the wizard may append resolution to the commercial name: `HMIGTO1300 (320x240)`).
pub(super) fn find_item(items: &[String], want: &str) -> Option<usize> {
    if let Some(i) = items.iter().position(|x| x.trim().eq_ignore_ascii_case(want.trim())) {
        return Some(i);
    }
    let prefix = format!("{} (", want.trim().to_ascii_lowercase());
    let hits: Vec<usize> = items.iter().enumerate().filter(|(_, x)| x.trim().to_ascii_lowercase().starts_with(&prefix)).map(|(i, _)| i).collect();
    match hits.as_slice() {
        [i] => Some(*i),
        _ => None,
    }
}

/// Finds a family in the wizard combo: like [`find_item`], or otherwise the unique item starting with
/// the catalog name (`Tablet` appears as "Tablets and Smartphones" in the wizard, verified with --probe-models).
pub(super) fn find_family(items: &[String], want: &str) -> Option<usize> {
    find_item(items, want).or_else(|| {
        let w = want.trim().to_ascii_lowercase();
        let hits: Vec<usize> = items.iter().enumerate().filter(|(_, x)| !w.is_empty() && x.trim().to_ascii_lowercase().starts_with(&w)).map(|(i, _)| i).collect();
        match hits.as_slice() {
            [i] => Some(*i),
            _ => None,
        }
    })
}
