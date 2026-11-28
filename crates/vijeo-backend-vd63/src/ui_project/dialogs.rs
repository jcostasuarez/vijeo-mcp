//! Clasificación, espera y respuesta automática de diálogos de Vijeo-Frame.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use vijeo_core::{VijeoError, VijeoResult};
use vijeo_ui::tree::{RemoteTree, TreeItem};
use vijeo_ui::ui::{UiDialog, UiInstance};

use super::{
    UiProject, CONVERSION_CHECKBOX, DIALOG_TIMEOUT, FILE_NAME, FILE_TYPE, IDCANCEL, IDNO, IDOK, IDYES,
    OTHER_DIALOG_GRACE, REVISION_COMMENT, REVISION_LABEL, REVISION_TEXT, WIZ_FINISH, WIZ_NEXT,
};

/// Intervalos de sondeo adaptativo: rápidos al principio (25 ms) y suben hasta 300 ms en esperas largas.
const POLL_STEPS_MS: [u64; 5] = [25, 50, 100, 200, 300];

pub(super) struct Backoff(usize);

impl Backoff {
    pub(super) fn new() -> Self {
        Self(0)
    }

    pub(super) fn sleep(&mut self) {
        let ms = POLL_STEPS_MS[self.0.min(POLL_STEPS_MS.len() - 1)];
        self.0 = self.0.saturating_add(1);
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// Espera a que un combo o lista se actualice tras seleccionar su filtro padre; si conserva los mismos
/// elementos (p.ej. ya estaba elegido ese valor), sale tras `unchanged_grace` sin agotar `max`.
pub(super) fn wait_items_update(before: &[String], max: Duration, unchanged_grace: Duration, mut read: impl FnMut() -> Vec<String>) -> Vec<String> {
    let start = Instant::now();
    let mut backoff = Backoff::new();
    loop {
        let items = read();
        if !items.is_empty() && items != before {
            return items;
        }
        if start.elapsed() >= max || (!items.is_empty() && items == before && start.elapsed() >= unchanged_grace) {
            return items;
        }
        backoff.sleep();
    }
}

/// Qué hacer con un diálogo.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Answer {
    /// Pulsar el botón y apuntar la nota.
    Click(i32, String),
    /// Escribir el texto en el campo (id) y luego pulsar el botón y apuntar la nota.
    Fill(i32, &'static str, i32, String),
    /// Sin botones: progreso o pantalla de inicio.
    Wait,
    Unknown,
}

pub(super) fn sorted_buttons(d: &UiDialog) -> Vec<i32> {
    let mut b = d.button_ids();
    b.sort();
    b
}

pub(super) fn classify(d: &UiDialog) -> Answer {
    let buttons = d.button_ids();
    if buttons.is_empty() {
        return Answer::Wait;
    }
    // Los asistentes y el diálogo de fichero sólo los abre el MCP, que los está rellenando: mientras
    // cambian de página o se cierran no son un aviso (tienen estáticos con id 0xFFFF, como un MessageBox).
    let wizard = d.has_control(WIZ_NEXT) && d.has_control(WIZ_FINISH);
    let file = d.has_control(FILE_NAME) && d.has_control(FILE_TYPE);
    // Un progreso con «Cancel» («Building All» en proyectos grandes como PROYC, más de 30 s): se espera.
    let progress = d.controls.iter().any(|c| c.class.eq_ignore_ascii_case("msctls_progress32"));
    if wizard || file || progress {
        return Answer::Wait;
    }
    // «Opening the project will update it to the current Vijeo Designer version…» (Yes/No/Help + casilla).
    if d.has_control(CONVERSION_CHECKBOX) && buttons.contains(&IDYES) {
        return Answer::Click(IDYES, "Vijeo actualizó la copia a la versión actual (el original no cambia hasta guardar)".into());
    }
    // Save Project con historial de revisiones: pide un comentario antes de guardar. Yes = guardar con él.
    if d.has_control(REVISION_COMMENT) && d.has_control(REVISION_LABEL) && buttons.contains(&IDYES) {
        return Answer::Fill(
            REVISION_COMMENT,
            REVISION_TEXT,
            IDYES,
            format!("el proyecto tiene activado el historial de revisiones: cada guardado añade una entrada con el comentario «{REVISION_TEXT}»"),
        );
    }
    let b = sorted_buttons(d);
    // «The project was created with a Target Type that is not supported…»: No = convertir a un modelo equivalente.
    if d.info.message_box && b == [IDYES, IDNO] && d.info.text.contains("Target Type") {
        return Answer::Click(IDNO, "un target tenía un modelo que esta versión no soporta y Vijeo lo convirtió a un modelo equivalente (como al abrirlo en la interfaz)".into());
    }
    // «You already have 3 instance(s) of Vijeo-Frame running. You may experience slower performance…» [OK].
    // El id de su único botón no es fijo (un MessageBox de sólo OK puede usar IDCANCEL): se pulsa ése.
    if d.info.message_box && b.len() == 1 && d.info.text.contains("instance(s) of Vijeo-Frame") {
        return Answer::Click(b[0], "había otras 3 o más instancias de Vijeo abiertas (Vijeo avisa de que puede ir más lento)".into());
    }
    Answer::Unknown
}

fn alive(ui: &mut UiInstance, op: &str) -> VijeoResult<()> {
    if ui.is_alive() {
        Ok(())
    } else {
        Err(VijeoError::ServerCrashed { op: op.into() })
    }
}

pub(super) fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl UiProject {
    /// Responde los diálogos conocidos; un desconocido que siga abierto más de `dialog_grace` es un error.
    /// `expected` son los que espera quien llama: no se tocan.
    pub(super) fn handle_dialogs(&mut self, expected: &dyn Fn(&UiDialog) -> bool) -> VijeoResult<()> {
        let mut unknown = None;
        for d in self.ui.dialogs() {
            if expected(&d) {
                continue;
            }
            match classify(&d) {
                Answer::Click(id, note) => {
                    tracing::info!(title = %d.info.title, button = id, "diálogo de Vijeo respondido");
                    if d.click(id) && !self.notes.contains(&note) {
                        self.notes.push(note);
                    }
                }
                Answer::Fill(field, text, id, note) => {
                    tracing::info!(title = %d.info.title, field, button = id, "diálogo de Vijeo rellenado y respondido");
                    if d.enter_text(field, text) && d.click(id) && !self.notes.contains(&note) {
                        self.notes.push(note);
                    }
                }
                Answer::Wait => {}
                Answer::Unknown => unknown = Some(d),
            }
        }
        match unknown {
            None => self.unknown_since = None,
            Some(d) => {
                let since = *self.unknown_since.get_or_insert_with(Instant::now);
                // Un diálogo con botones que no es un MessageBox puede ser un progreso con «Cancelar».
                let grace = if d.info.message_box { self.t.dialog_grace } else { self.t.dialog_grace.max(OTHER_DIALOG_GRACE) };
                if since.elapsed() >= grace {
                    self.unknown_since = None;
                    if d.info.message_box {
                        // Se cierra para que la instancia siga usable; el error lleva el texto.
                        let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                    }
                    return Err(VijeoError::ModalDialog { title: d.info.title, text: format!("{} [{}]", d.info.text, d.info.buttons.join("/")) });
                }
            }
        }
        Ok(())
    }

    /// Espera a que `f` devuelva algo, respondiendo los diálogos conocidos mientras tanto.
    pub(super) fn wait_until<R>(&mut self, op: &str, timeout: Duration, mut f: impl FnMut(&mut Self) -> Option<R>) -> VijeoResult<R> {
        let start = Instant::now();
        let mut backoff = Backoff::new();
        loop {
            alive(&mut self.ui, op)?;
            if let Some(r) = f(self) {
                return Ok(r);
            }
            self.handle_dialogs(&|_| false)?;
            if start.elapsed() >= timeout {
                return Err(VijeoError::Timeout { op: format!("{op} (Vijeo)"), ms: timeout.as_millis() as u64 });
            }
            backoff.sleep();
        }
    }

    /// Espera el diálogo que reconoce `is`, sin tocarlo, y lo devuelve.
    pub(super) fn wait_dialog(&mut self, op: &str, is: impl Fn(&UiDialog) -> bool) -> VijeoResult<UiDialog> {
        self.wait_dialog_for(op, DIALOG_TIMEOUT, is)
    }

    pub(super) fn wait_dialog_for(&mut self, op: &str, timeout: Duration, is: impl Fn(&UiDialog) -> bool) -> VijeoResult<UiDialog> {
        let start = Instant::now();
        let mut backoff = Backoff::new();
        loop {
            alive(&mut self.ui, op)?;
            if self.ui.dialogs().iter().any(&is) {
                // Los controles se terminan de crear justo después de que el diálogo se haga visible.
                std::thread::sleep(Duration::from_millis(100));
                return self.ui.dialogs().into_iter().find(|d| is(d)).ok_or_else(|| VijeoError::Internal(format!("el diálogo de {op} se cerró solo")));
            }
            self.handle_dialogs(&is)?;
            if start.elapsed() >= timeout {
                return Err(VijeoError::Timeout { op: format!("{op}: Vijeo no abrió el diálogo"), ms: timeout.as_millis() as u64 });
            }
            backoff.sleep();
        }
    }

    /// Espera tras renombrar un nodo en el Navigator: devuelve un `MessageBox` si Vijeo rechazó el nombre,
    /// o `None` en cuanto el nodo refleja el nombre esperado y pasa un breve margen sin avisos (máx. 800 ms).
    pub(super) fn wait_after_rename(&self, tree: &RemoteTree, item: TreeItem, accepted: impl Fn(&str) -> bool) -> Option<UiDialog> {
        let start = Instant::now();
        let mut backoff = Backoff::new();
        let mut ok_since: Option<Instant> = None;
        while start.elapsed() < Duration::from_millis(800) {
            if let Some(d) = self.ui.dialogs().into_iter().find(|d| d.info.message_box) {
                return Some(d);
            }
            if tree.text(item).is_some_and(|t| accepted(&t)) {
                if ok_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(200) {
                    return None;
                }
            } else {
                ok_since = None;
            }
            backoff.sleep();
        }
        self.ui.dialogs().into_iter().find(|d| d.info.message_box)
    }

    /// Hasta que el título del marco es el del proyecto y no queda ningún diálogo con botones.
    pub(super) fn wait_open(&mut self) -> VijeoResult<()> {
        let prefix = format!("{} - ", self.temp);
        self.wait_until("abrir el proyecto", self.t.open, |p| {
            (p.ui.title().is_some_and(|s| s.starts_with(&prefix)) && p.ui.dialogs().iter().all(|d| d.button_ids().is_empty())).then_some(())
        })
    }

    /// Cancela los diálogos abiertos (diagnóstico).
    pub fn cancel_dialogs(&mut self) {
        for d in self.ui.dialogs() {
            let _ = d.click(IDCANCEL);
        }
        let _ = self.wait_until("cerrar el diálogo", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
    }
}
