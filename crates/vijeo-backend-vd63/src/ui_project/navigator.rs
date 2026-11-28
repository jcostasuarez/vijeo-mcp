//! Operaciones sobre el árbol del Navigator, asistentes de targets, importación de variables y editor de paneles.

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
    NewTarget, UiProject, BASE_PANELS_NODE, CMD_COPY, CMD_CUT, CMD_IMPORT_VARIABLES, CMD_INSERT,
    CMD_NEW_PANEL, CMD_NEW_TARGET, CMD_PASTE, CMD_SELECT_ALL, DIALOG_TIMEOUT, EDIT_COMMAND_WAIT,
    FILE_NAME, FILE_TYPE, IDCANCEL, IDNO, IDOK, IDYES, IMPORT_DELIMITER, IMPORT_KEEP_EXISTING,
    IMPORT_OVERWRITE, NAVIGATOR_FILL, NAVIGATOR_TREE, OPEN_PANEL_TIMEOUT, POPUP_WINDOWS_NODE,
    WIZ_FINISH, WIZ_MODEL, WIZ_TARGET_NAME, WIZ_TARGET_TYPE,
};

impl UiProject {
    /// Rellena la página de target del asistente (New Project / New Target) y pulsa Finish.
    pub(super) fn fill_target_page(&mut self, target: &NewTarget) -> VijeoResult<()> {
        let page = |d: &UiDialog| d.has_control(WIZ_TARGET_TYPE) && d.has_control(WIZ_MODEL);
        // Las páginas del asistente existen todas desde el principio: la de target es la que tiene el combo visible.
        let d = self.wait_dialog("asistente de target", |d| page(d) && !d.combo_items(WIZ_TARGET_TYPE).is_empty())?;
        let fail = |d: &UiDialog, why: String| {
            let _ = d.press(IDCANCEL);
            Err(VijeoError::invalid("model", why))
        };
        let types = d.combo_items(WIZ_TARGET_TYPE);
        let Some(ti) = find_family(&types, &target.family) else {
            return fail(&d, format!("el asistente de Vijeo no ofrece la familia «{}» (ofrece: {})", target.family, types.join(", ")));
        };
        let before_models = d.combo_items(WIZ_MODEL);
        if !d.select(WIZ_TARGET_TYPE, ti) {
            return fail(&d, "no se pudo elegir la familia en el asistente".into());
        }
        let models = wait_items_update(&before_models, Duration::from_millis(500), Duration::from_millis(120), || d.combo_items(WIZ_MODEL));
        let Some(mi) = find_item(&models, &target.model) else {
            return fail(&d, format!("el asistente de Vijeo no ofrece el modelo «{}» en {} (ofrece: {})", target.model, target.family, models.join(", ")));
        };
        if !d.select(WIZ_MODEL, mi) {
            return fail(&d, "no se pudo elegir el modelo en el asistente".into());
        }
        if let Some(display) = &target.display {
            // La pantalla de los modulares es otro combo de la misma página: espera a que aparezca/actualice.
            let start = Instant::now();
            let mut backoff = Backoff::new();
            let found = loop {
                let hit = d
                    .controls
                    .iter()
                    .filter(|c| c.class.eq_ignore_ascii_case("ComboBox") && ![WIZ_TARGET_TYPE, WIZ_MODEL].contains(&c.id))
                    .find_map(|c| d.combo_items(c.id).iter().position(|x| x.eq_ignore_ascii_case(display)).map(|i| (c.id, i)));
                if hit.is_some() || start.elapsed() >= Duration::from_millis(500) {
                    break hit;
                }
                backoff.sleep();
            };
            let Some((id, di)) = found else {
                return fail(&d, format!("el asistente de Vijeo no ofrece la pantalla «{display}» para {}", target.model));
            };
            if !d.select(id, di) {
                return fail(&d, "no se pudo elegir la pantalla en el asistente".into());
            }
        }
        if !d.enter_text(WIZ_TARGET_NAME, &target.name) || !d.press(WIZ_FINISH) {
            return fail(&d, "no se pudo completar el asistente".into());
        }
        self.wait_until("asistente de target", self.t.call, |p| p.ui.dialogs().iter().all(|d| !page(d)).then_some(()))
    }

    /// New Target con el asistente. El nombre lo puede ajustar Vijeo: quien llama comprueba el resultado.
    pub fn add_target(&mut self, target: &NewTarget) -> VijeoResult<()> {
        self.command(CMD_NEW_TARGET)?;
        self.fill_target_page(target)?;
        self.save()
    }

    pub(super) fn tree(&self) -> VijeoResult<RemoteTree> {
        RemoteTree::find(self.pid(), NAVIGATOR_TREE).ok_or_else(|| VijeoError::Internal("no se encontró el árbol del Navigator de Vijeo".into()))
    }

    /// Targets en el orden del Navigator. Recién abierto un proyecto, el árbol tarda un poco en llenarse.
    pub fn target_items(&self) -> VijeoResult<Vec<(TreeItem, String)>> {
        let tree = self.tree()?;
        let start = Instant::now();
        let mut backoff = Backoff::new();
        let root = loop {
            if let Some(r) = tree.root() {
                break r;
            }
            if start.elapsed() >= NAVIGATOR_FILL {
                return Err(VijeoError::Internal("el Navigator de Vijeo está vacío".into()));
            }
            backoff.sleep();
        };
        Ok(tree.children(root).into_iter().filter_map(|i| tree.text(i).map(|t| (i, t))).collect())
    }

    pub(super) fn target_item(&self, name: &str) -> VijeoResult<TreeItem> {
        self.target_items()?.into_iter().find(|(_, t)| t.eq_ignore_ascii_case(name)).map(|(i, _)| i).ok_or_else(|| VijeoError::TargetNotFound(name.to_owned()))
    }

    /// Textos del Navigator bajo el target, `depth` niveles, sangrados (para diagnosticar `open_panel`).
    pub fn navigator_outline(&self, target: &str, depth: usize) -> VijeoResult<Vec<String>> {
        let mut out: Vec<String> = RemoteTree::describe_all(self.pid()).into_iter().map(|(id, visible, roots)| format!("árbol {id} visible={visible}: {roots:?}")).collect();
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

    /// Selecciona el nodo `node` (hijo directo del target) en el Navigator: los comandos del menú Variable
    /// actúan sobre el target seleccionado.
    fn select_target_node(&self, target: &str, node: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        tree.expand(titem);
        let item = tree
            .children(titem)
            .into_iter()
            .find(|&c| tree.text(c).is_some_and(|t| t.eq_ignore_ascii_case(node)))
            .ok_or_else(|| VijeoError::Internal(format!("no hay nodo «{node}» bajo «{target}» en el Navigator")))?;
        if !tree.focus(item) {
            return Err(VijeoError::Internal(format!("no se pudo seleccionar «{target} › {node}» en el Navigator")));
        }
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    }

    /// Import Variables (`0xC419`) de un CSV delimitado por comas en el target y guarda. Devuelve lo que
    /// Vijeo escribió en la ventana de salida (`14 variables were imported.`, `Import complete.`).
    pub fn import_variables(&mut self, target: &str, csv: &Path, overwrite: bool) -> VijeoResult<String> {
        self.select_target_node(target, "Variables")?;
        self.command(CMD_IMPORT_VARIABLES)?;
        let is_import = |d: &UiDialog| d.has_control(FILE_NAME) && d.has_control(IMPORT_DELIMITER);
        let d = self.wait_dialog("Import Variables", is_import)?;
        let types = d.combo_items(FILE_TYPE);
        let csv_type = types.iter().position(|t| t.to_ascii_lowercase().contains("*.csv"));
        let delimiter = d.combo_items(IMPORT_DELIMITER).iter().position(|t| t.contains("Comma"));
        let ok = match (csv_type, delimiter) {
            (Some(t), Some(c)) => {
                d.select(FILE_TYPE, t)
                    && d.select(IMPORT_DELIMITER, c)
                    && d.click(if overwrite { IMPORT_OVERWRITE } else { IMPORT_KEEP_EXISTING })
                    && d.set_text(FILE_NAME, "Edit", &csv.to_string_lossy())
            }
            _ => false,
        };
        if !ok || !d.press(IDOK) {
            let _ = d.press(IDCANCEL);
            return Err(VijeoError::Internal(format!("no se pudo rellenar el diálogo Import Variables (tipos: {types:?})")));
        }
        // La ayuda habla de un aviso final, pero 6.3 sólo escribe en la ventana de salida: `Importing variables
        // from <csv>...`, `<n> variables were imported.` e `Import complete.`, o `Import operation halted. …`
        // (y entonces no importa nada).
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
            return Err(VijeoError::invalid("csv", format!("Vijeo no importó nada: {why}")));
        }
        self.save()?;
        Ok(lines.join("\n"))
    }

    /// Diagnóstico: selecciona el nodo `node` (hijo directo del target) en el Navigator, manda el comando
    /// `cmd` y devuelve los controles de cada diálogo que se abra (id, clase, texto, y los elementos de los
    /// combos). Cierra los diálogos con Cancel.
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
            out.push(format!("diálogo «{}» message_box={} texto={:?}", d.info.title, d.info.message_box, d.info.text));
            for c in &d.controls {
                let items = if c.class.eq_ignore_ascii_case("ComboBox") { format!(" {:?}", d.combo_items(c.id)) } else { String::new() };
                out.push(format!("  {} {} {:?}{items}", c.id, c.class, c.text));
            }
            let _ = d.click(IDCANCEL);
        }
        // Que el diálogo cancelado acabe de cerrarse antes de lo siguiente.
        let _ = self.wait_until("cerrar el diálogo", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
        Ok(out)
    }

    /// Crea un panel base en el target: New Panel (`0xC065`) con el nodo «Base Panels» seleccionado en el Navigator.
    /// Vijeo lo crea al momento, sin diálogo, como `<n>: Panel<n>` (n = el siguiente PanelID libre) y lo abre en el
    /// editor (verificado en vivo). Con `name`, se renombra editando su etiqueta; si Vijeo no acepta el nombre, el
    /// panel recién creado se borra y se devuelve el error con su texto. Devuelve (PanelID, nombre que queda).
    ///
    /// Con `popup`, una ventana emergente: «Insert» (`0xC066`, New Popup Window) con «Popup Windows» seleccionado crea
    /// igual, sin diálogo, `<n>: Window<n>` (n = WindowID) con su panel `<10000+n>: Panel<…>` dentro (verificado en vivo,
    /// ejemplo Modbus: `2: Window1` con `10002: Panel2`); se renombra la ventana y se devuelve (WindowID, nombre).
    pub fn new_panel(&mut self, target: &str, name: Option<&str>, popup: bool) -> VijeoResult<(u32, String)> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let group = if popup { POPUP_WINDOWS_NODE } else { BASE_PANELS_NODE[0] };
        let bp = self.group_item(&tree, titem, group).ok_or_else(|| VijeoError::Internal(format!("no se encontró «{group}» de «{target}» en el Navigator")))?;
        tree.expand(bp);
        let before: Vec<TreeItem> = tree.children(bp);
        if !tree.focus(bp) {
            return Err(VijeoError::Internal(format!("no se pudo seleccionar «{target} › {group}» en el Navigator")));
        }
        std::thread::sleep(Duration::from_millis(100));
        self.sync_command("crear el panel", if popup { CMD_INSERT } else { CMD_NEW_PANEL })?;
        let (item, label) = self
            .wait_until("crear el panel", self.t.call, |p| {
                let tree = p.tree().ok()?;
                tree.expand(bp);
                tree.children(bp).into_iter().find(|c| !before.contains(c)).and_then(|c| tree.text(c).map(|t| (c, t)))
            })?;
        let (id, created) = parse_panel_label(&label).ok_or_else(|| VijeoError::Internal(format!("etiqueta de panel no reconocida en el Navigator: «{label}»")))?;
        let mut got = created.clone();
        if let Some(want) = name.filter(|n| *n != created) {
            let tree = self.tree()?;
            let renamed = tree.rename(item, want);
            let refused = self.wait_after_rename(&tree, item, |l| parse_panel_label(l).is_some_and(|(_, n)| n == want));
            let why = match refused {
                Some(d) => {
                    let text = d.info.text.clone();
                    let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                    Some(format!("Vijeo no aceptó «{want}»: {text}"))
                }
                None if !renamed => Some(format!("no se pudo editar el nombre de «{created}» en el Navigator")),
                None => None,
            };
            got = tree.text(item).and_then(|l| parse_panel_label(&l)).map(|(_, n)| n).unwrap_or_default();
            if let Some(why) = why.or_else(|| (got != want).then(|| format!("Vijeo dejó el nombre «{got}» en vez de «{want}»"))) {
                let undone = self.delete_panel_item(item, &got);
                let tail = match undone {
                    Ok(()) => format!("; se borró el panel «{created}» que se había creado"),
                    Err(e) => format!("; el panel quedó creado como «{got}» y no se pudo borrar: {e}"),
                };
                self.save()?;
                return Err(VijeoError::invalid("name", format!("{why}{tail}")));
            }
        }
        self.save()?;
        Ok((id, got))
    }

    /// Nodo del Navigator de una pantalla: «Base Panels» o «Popup Windows» › carpetas › `<n>: <nombre>`.
    fn screen_item(&self, target: &str, popup: bool, path: &str) -> VijeoResult<TreeItem> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let group = if popup { POPUP_WINDOWS_NODE } else { BASE_PANELS_NODE[0] };
        let mut item = self.group_item(&tree, titem, group).ok_or_else(|| VijeoError::Internal(format!("no se encontró «{group}» de «{target}» en el Navigator")))?;
        for seg in path.split('\\') {
            tree.expand(item);
            item = tree
                .children(item)
                .into_iter()
                .find(|&c| tree.text(c).is_some_and(|t| navigator_label_is(&t, seg)))
                .ok_or_else(|| VijeoError::Internal(format!("no se encontró «{seg}» de «{path}» en el Navigator")))?;
        }
        Ok(item)
    }

    /// Renombra un panel base o una ventana emergente editando su etiqueta en el Navigator (F2, como
    /// [`Self::new_panel`]); un aviso de Vijeo es un error con su texto. El número (`21: `) no cambia. Guarda.
    pub fn rename_screen(&mut self, target: &str, popup: bool, path: &str, new: &str) -> VijeoResult<String> {
        let item = self.screen_item(target, popup, path)?;
        let tree = self.tree()?;
        let ok = tree.rename(item, new);
        if let Some(d) = self.wait_after_rename(&tree, item, |l| parse_panel_label(l).is_some_and(|(_, n)| n == new)) {
            let text = d.info.text.clone();
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid("new_name", format!("Vijeo no aceptó «{new}»: {text}")));
        }
        let got = tree.text(item).and_then(|l| parse_panel_label(&l)).map(|(_, n)| n).unwrap_or_default();
        if !ok || got != new {
            return Err(VijeoError::Internal(format!("Vijeo dejó el nombre «{got}» en vez de «{new}»")));
        }
        self.save()?;
        Ok(got)
    }

    /// Borra un panel base o una ventana emergente (con sus paneles): Supr en el Navigator y Yes en «Delete
    /// Panel» / «Delete Popup Window» (`You are about to delete [21 : RFID_1]`). Guarda.
    pub fn delete_screen(&mut self, target: &str, popup: bool, path: &str) -> VijeoResult<()> {
        let item = self.screen_item(target, popup, path)?;
        let name = path.rsplit('\\').next().unwrap_or(path).to_owned();
        self.delete_panel_item(item, &name)?;
        self.save()
    }

    /// Borra un panel del Navigator: Supr y Yes en la confirmación que nombra el panel.
    fn delete_panel_item(&mut self, item: TreeItem, name: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        if !tree.press_delete(item) {
            return Err(VijeoError::Internal(format!("no se pudo seleccionar «{name}» en el Navigator")));
        }
        let lower = name.to_lowercase();
        let confirm = move |d: &UiDialog| sorted_buttons(d) == [IDYES, IDNO] && d.info.text.to_lowercase().contains(&lower);
        let d = self.wait_dialog("borrar el panel", confirm)?;
        d.click(IDYES);
        // Un aviso tras el Yes (Vijeo no lo borra) es un error con su texto.
        let r = self.wait_until("borrar el panel", self.t.call, |p| {
            let warning = p.ui.dialogs().into_iter().find(|d| d.info.message_box && !d.info.text.contains("You are about to delete"));
            if let Some(d) = warning {
                let text = d.info.text.clone();
                let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                return Some(Err(text));
            }
            p.tree().ok().filter(|t| t.text(item).is_none()).map(|_| Ok(()))
        })?;
        r.map_err(|text| VijeoError::invalid("panel", format!("Vijeo no borró «{name}»: {text}")))
    }

    /// Diagnóstico: selecciona el nodo `path` bajo el target (cada etiqueta empieza por el segmento, para pasar por
    /// alto ` [ 172.20.10.167 ]`), manda `cmd` y describe los diálogos (combos y listas incluidos); los cancela.
    pub fn probe_node_command(&mut self, target: &str, path: &[&str], cmd: u16) -> VijeoResult<Vec<String>> {
        let tree = self.tree()?;
        let mut item = self.target_item(target)?;
        for seg in path {
            tree.expand(item);
            let s = seg.to_lowercase();
            item = tree.children(item).into_iter().find(|&c| tree.text(c).is_some_and(|t| t.to_lowercase().starts_with(&s))).ok_or_else(|| VijeoError::Internal(format!("no hay «{seg}» en {path:?}")))?;
        }
        let mut out = vec![format!("seleccionado {:?} focus={}", tree.text(item), tree.focus(item))];
        std::thread::sleep(Duration::from_millis(500));
        self.command(cmd)?;
        let start = Instant::now();
        let mut backoff = Backoff::new();
        while self.ui.dialogs().is_empty() && start.elapsed() < Duration::from_secs(8) {
            backoff.sleep();
        }
        std::thread::sleep(Duration::from_millis(800));
        for d in self.ui.dialogs() {
            out.push(format!("diálogo «{}» message_box={} texto={:?}", d.info.title, d.info.message_box, d.info.text));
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
        let _ = self.wait_until("cerrar el diálogo", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
        Ok(out)
    }

    /// Renombra un nodo del Navigator (driver o equipo) editando su etiqueta; un aviso de Vijeo es un error.
    pub(super) fn rename_node(&mut self, item: TreeItem, want: &str, field: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let ok = tree.rename(item, want);
        if let Some(d) = self.wait_after_rename(&tree, item, |t| node_name(t) == want) {
            let text = d.info.text.clone();
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid(field, format!("Vijeo no aceptó «{want}»: {text}")));
        }
        let got = tree.text(item).map(|t| node_name(&t)).unwrap_or_default();
        if !ok || got != want {
            return Err(VijeoError::invalid(field, format!("Vijeo dejó el nombre «{got}» en vez de «{want}»")));
        }
        Ok(())
    }

    /// Borra un nodo del Navigator (driver o equipo): Supr y Yes en la confirmación.
    pub(super) fn delete_node(&mut self, item: TreeItem) -> VijeoResult<()> {
        let tree = self.tree()?;
        if !tree.press_delete(item) {
            return Err(VijeoError::Internal("no se pudo seleccionar el nodo en el Navigator".into()));
        }
        let d = self.wait_dialog("borrar", |d| sorted_buttons(d) == [IDYES, IDNO])?;
        d.click(IDYES);
        self.wait_until("borrar", self.t.call, |p| p.tree().ok().filter(|t| t.text(item).is_none()).map(|_| ()))
    }

    /// Nodo del Navigator que agrupa los paneles base del target.
    fn base_panels_item(&self, tree: &RemoteTree, target: TreeItem) -> Option<TreeItem> {
        self.group_item(tree, target, BASE_PANELS_NODE[0])
    }

    /// Nodo `group` del Navigator (`Base Panels`, `Popup Windows`) en los tres primeros niveles bajo el target.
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

    /// Abre el panel base `path` (`Carpeta\Panel`) del target con Intro en el Navigator, como el doble clic.
    /// Termina cuando el título del marco muestra el panel activo (`… - [<target> - <panel> - <idioma>]`).
    pub fn open_panel(&mut self, target: &str, path: &str) -> VijeoResult<()> {
        let tree = self.tree()?;
        let titem = self.target_item(target)?;
        let mut item = self.base_panels_item(&tree, titem).ok_or_else(|| VijeoError::Internal(format!("no se encontró el nodo de paneles base de «{target}» en el Navigator")))?;
        for seg in path.split('\\') {
            tree.expand(item);
            item = tree
                .children(item)
                .into_iter()
                .find(|&c| tree.text(c).is_some_and(|t| navigator_label_is(&t, seg)))
                .ok_or_else(|| VijeoError::Internal(format!("no se encontró «{seg}» de «{path}» en el Navigator")))?;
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
            return Err(VijeoError::Internal(format!("no se pudo seleccionar «{path}» en el Navigator")));
        }
        let r = self.wait_until("abrir el panel", OPEN_PANEL_TIMEOUT, |p| shown(p).then_some(()));
        r.map_err(|e| match e {
            VijeoError::Timeout { .. } => VijeoError::Internal(format!("Vijeo no abrió «{path}» (título de la ventana: {:?})", self.ui.title().unwrap_or_default())),
            e => e,
        })
    }

    /// Comando de menú esperando a que Vijeo lo termine. Si no termina en [`EDIT_COMMAND_WAIT`] (un diálogo
    /// modal, o un pegado grande), se responde a los diálogos conocidos y se espera a que vuelva a atender.
    fn sync_command(&mut self, op: &str, id: u16) -> VijeoResult<()> {
        if self.ui.command_sync(id, EDIT_COMMAND_WAIT) {
            return self.handle_dialogs(&|_| false);
        }
        self.wait_until(op, self.t.call, |p| (p.ui.dialogs().is_empty() && p.ui.responsive()).then_some(()))
    }

    /// Da el foco al editor del panel abierto: Copy/Cut/Paste van a lo que tiene el foco.
    fn focus_document(&mut self) -> VijeoResult<()> {
        if self.ui.focus_active_document() {
            std::thread::sleep(Duration::from_millis(50));
            Ok(())
        } else {
            Err(VijeoError::Internal("no hay ningún panel abierto en el editor de Vijeo".into()))
        }
    }

    /// Abre el panel y copia (o corta, con `cut`) todos sus objetos: Select All + Copy/Cut con el foco en el
    /// editor. Devuelve el contenido del formato de objetos del portapapeles, o `None` si el panel no tiene
    /// objetos. Deja el portapapeles con eso: quien llama guarda y devuelve el del usuario.
    pub fn copy_objects(&mut self, target: &str, path: &str, cut: bool) -> VijeoResult<Option<Vec<u8>>> {
        self.open_panel(target, path)?;
        self.focus_document()?;
        let fmt = clipboard::format(objects::CLIPBOARD_FORMAT);
        clipboard::clear().map_err(VijeoError::Internal)?;
        self.sync_command("seleccionar los objetos", CMD_SELECT_ALL)?;
        let (op, cmd) = if cut { ("cortar los objetos", CMD_CUT) } else { ("copiar los objetos", CMD_COPY) };
        self.sync_command(op, cmd)?;
        if clipboard::has_format(clipboard::format(objects::PANEL_CLIPBOARD_FORMAT)) {
            return Err(VijeoError::Internal("Vijeo copió el panel entero en vez de sus objetos (el foco estaba en el Navigator)".into()));
        }
        if !clipboard::has_format(fmt) {
            return Ok(None);
        }
        let bytes = clipboard::get_ole(fmt).map_err(VijeoError::Internal)?;
        bytes.map(Some).ok_or_else(|| VijeoError::Internal(format!("Vijeo ofreció {} pero no lo entregó", objects::CLIPBOARD_FORMAT)))
    }

    /// Pega `cfb` (contenido del formato de objetos) en el panel abierto en el editor.
    pub fn paste_objects(&mut self, cfb: &[u8]) -> VijeoResult<()> {
        self.focus_document()?;
        clipboard::set(clipboard::format(objects::CLIPBOARD_FORMAT), cfb).map_err(VijeoError::Internal)?;
        self.sync_command("pegar los objetos", CMD_PASTE)
    }

    /// Renombra el target editando su etiqueta en el Navigator. Devuelve el nombre que queda.
    pub fn rename_target(&mut self, old: &str, new: &str) -> VijeoResult<String> {
        let item = self.target_item(old)?;
        let tree = self.tree()?;
        if !tree.rename(item, new) {
            return Err(VijeoError::Internal(format!("no se pudo editar el nombre de «{old}» en el Navigator")));
        }
        // Un nombre no válido abre un aviso: se cierra y se informa con su texto.
        if let Some(d) = self.wait_after_rename(&tree, item, |t| t == new) {
            let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
            return Err(VijeoError::invalid("new_name", format!("Vijeo no aceptó «{new}»: {}", d.info.text)));
        }
        self.handle_dialogs(&|_| false)?;
        let got = tree.text(item).unwrap_or_default();
        self.save()?;
        Ok(got)
    }

    /// Borra el target: Supr en el Navigator y Yes en «Delete Target».
    pub fn delete_target(&mut self, name: &str) -> VijeoResult<()> {
        let item = self.target_item(name)?;
        if !self.tree()?.press_delete(item) {
            return Err(VijeoError::Internal(format!("no se pudo seleccionar «{name}» en el Navigator")));
        }
        let lower = name.to_lowercase();
        let confirm = move |d: &UiDialog| sorted_buttons(d) == [IDYES, IDNO] && d.info.text.to_lowercase().contains(&lower);
        let d = self.wait_dialog("Delete Target", confirm)?;
        d.click(IDYES);
        self.wait_until("borrar el target", self.t.call, |p| p.target_items().ok().filter(|ts| !ts.iter().any(|(_, t)| t.eq_ignore_ascii_case(name))).map(|_| ()))?;
        self.save()
    }
}

/// Elemento de una lista de Vijeo: el que es `want` sin distinguir mayúsculas o, si no, el único que lo contiene.
pub(super) fn pick(items: &[String], want: &str) -> Result<usize, String> {
    let w = want.trim().to_lowercase();
    if let Some(i) = items.iter().position(|x| x.trim().to_lowercase() == w) {
        return Ok(i);
    }
    let hits: Vec<usize> = items.iter().enumerate().filter(|(_, x)| !w.is_empty() && x.to_lowercase().contains(&w)).map(|(i, _)| i).collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        [] => Err(format!("«{want}» no está entre {items:?}")),
        _ => Err(format!("«{want}» es ambiguo: {:?}", hits.iter().map(|&i| &items[i]).collect::<Vec<_>>())),
    }
}

/// Nombre de un driver o equipo en el Navigator, sin la dirección que Vijeo pone detrás (`M221 [ 172.20.10.167 ]`).
pub(super) fn node_name(label: &str) -> String {
    label.split(" [").next().unwrap_or(label).trim().to_owned()
}

/// PanelID y nombre de la etiqueta de un panel base en el Navigator (`5: Panel5` → `(5, "Panel5")`).
pub(super) fn parse_panel_label(label: &str) -> Option<(u32, String)> {
    let (id, name) = label.split_once(": ")?;
    Some((id.trim().parse().ok()?, name.trim().to_owned())).filter(|(_, n)| !n.is_empty())
}

/// Etiqueta de un nodo del Navigator que es `name`: los paneles base llevan delante su número (`1: Start`).
pub(super) fn navigator_label_is(label: &str, name: &str) -> bool {
    let bare = match label.split_once(": ") {
        Some((id, rest)) if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) => rest,
        _ => label,
    };
    bare.trim().eq_ignore_ascii_case(name.trim())
}

/// Elemento de un combo del asistente: el que es `want` o, si no hay, el único que es `want (…)` (el
/// asistente puede añadir la resolución al nombre comercial: `HMIGTO1300 (320x240)`).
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

/// Familia en el combo del asistente: como [`find_item`] o, si no, el único elemento que empieza por el
/// nombre del catálogo (`Tablet` es «Tablets and Smartphones» en el asistente, verificado con --probe-models).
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
