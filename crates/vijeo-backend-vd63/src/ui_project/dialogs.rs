//! Classification, waiting, and automatic handling of Vijeo-Frame dialogs.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use vijeo_core::{VijeoError, VijeoResult};
use vijeo_ui::tree::{RemoteTree, TreeItem};
use vijeo_ui::ui::{UiDialog, UiInstance};

use crate::profile::UiProfile;

use super::{
    UiProject, DIALOG_TIMEOUT, IDCANCEL, IDNO, IDOK, IDYES, OTHER_DIALOG_GRACE, REVISION_TEXT,
};

/// Adaptive polling intervals: fast initially (25 ms), ramping up to 300 ms on long waits.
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

/// Waits for a combo box or list to update after selecting its parent filter; if the items stay identical
/// (e.g., that value was already selected), exits after `unchanged_grace` without waiting for `max`.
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

/// Action to take for a dialog.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Answer {
    /// Click the button and record the note.
    Click(i32, String),
    /// Enter the text in the field (id), then click the button and record the note.
    Fill(i32, &'static str, i32, String),
    /// No buttons: progress dialog or splash screen.
    Wait,
    Unknown,
}

pub(super) fn sorted_buttons(d: &UiDialog) -> Vec<i32> {
    let mut b = d.button_ids();
    b.sort();
    b
}

pub(super) fn classify(ui: &UiProfile, d: &UiDialog) -> Answer {
    let buttons = d.button_ids();
    if buttons.is_empty() {
        return Answer::Wait;
    }
    // Wizards and file dialogs are only opened by the MCP while filling them out: as they switch
    // pages or close they are not alerts (they have static controls with id 0xFFFF, like a MessageBox).
    let wizard = d.has_control(ui.wiz_next) && d.has_control(ui.wiz_finish);
    let file = d.has_control(ui.file_name) && d.has_control(ui.file_type);
    // Progress dialog with "Cancel" ("Building All" on large projects like PROYC, >30 s): wait for it.
    let progress = d.controls.iter().any(|c| c.class.eq_ignore_ascii_case("msctls_progress32"));
    if wizard || file || progress {
        return Answer::Wait;
    }
    // "Opening the project will update it to the current Vijeo Designer version…" (Yes/No/Help + checkbox).
    if d.has_control(ui.conversion_checkbox) && buttons.contains(&IDYES) {
        return Answer::Click(IDYES, "Vijeo upgraded the working copy to the current version (the original is unchanged until saved)".into());
    }
    // Save Project with revision history enabled: prompts for a comment before saving. Yes = save with it.
    if d.has_control(ui.revision_comment) && d.has_control(ui.revision_label) && buttons.contains(&IDYES) {
        return Answer::Fill(
            ui.revision_comment,
            REVISION_TEXT,
            IDYES,
            format!("revision history is enabled on this project: each save adds an entry with the comment \"{REVISION_TEXT}\""),
        );
    }
    let b = sorted_buttons(d);
    // "The project was created with a Target Type that is not supported…": No = convert to an equivalent model.
    if d.info.message_box && b == [IDYES, IDNO] && d.info.text.contains("Target Type") {
        return Answer::Click(IDNO, "a target used a model unsupported by this version and Vijeo converted it to an equivalent model (as when opening it in the UI)".into());
    }
    // "You already have 3 instance(s) of Vijeo-Frame running. You may experience slower performance…" [OK].
    // The ID of its single button is not fixed (an OK-only MessageBox may use IDCANCEL): click whichever button it has.
    if d.info.message_box && b.len() == 1 && d.info.text.contains("instance(s) of Vijeo-Frame") {
        return Answer::Click(b[0], "3 or more other Vijeo instances were already open (Vijeo warns performance may be slower)".into());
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
    /// Answers known dialogs; an unknown dialog remaining open longer than `dialog_grace` is an error.
    /// `expected` identifies dialogs awaited by the caller, which are left untouched.
    pub(super) fn handle_dialogs(&mut self, expected: &dyn Fn(&UiDialog) -> bool) -> VijeoResult<()> {
        let mut unknown = None;
        for d in self.ui.dialogs() {
            if expected(&d) {
                continue;
            }
            match classify(self.profile, &d) {
                Answer::Click(id, note) => {
                    tracing::info!(title = %d.info.title, button = id, "answered Vijeo dialog");
                    if d.click(id) && !self.notes.contains(&note) {
                        self.notes.push(note);
                    }
                }
                Answer::Fill(field, text, id, note) => {
                    tracing::info!(title = %d.info.title, field, button = id, "filled and answered Vijeo dialog");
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
                // A dialog with buttons that is not a MessageBox may be a progress dialog with "Cancel".
                let grace = if d.info.message_box { self.t.dialog_grace } else { self.t.dialog_grace.max(OTHER_DIALOG_GRACE) };
                if since.elapsed() >= grace {
                    self.unknown_since = None;
                    if d.info.message_box {
                        // Dismiss so the instance remains usable; the error carries its text.
                        let _ = d.click(if d.button_ids().contains(&IDOK) { IDOK } else { IDCANCEL });
                    }
                    return Err(VijeoError::ModalDialog { title: d.info.title, text: format!("{} [{}]", d.info.text, d.info.buttons.join("/")) });
                }
            }
        }
        Ok(())
    }

    /// Waits until `f` returns `Some`, answering known dialogs in the meantime.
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

    /// Waits for the dialog matched by `is`, without touching it, and returns it.
    pub(super) fn wait_dialog(&mut self, op: &str, is: impl Fn(&UiDialog) -> bool) -> VijeoResult<UiDialog> {
        self.wait_dialog_for(op, DIALOG_TIMEOUT, is)
    }

    pub(super) fn wait_dialog_for(&mut self, op: &str, timeout: Duration, is: impl Fn(&UiDialog) -> bool) -> VijeoResult<UiDialog> {
        let start = Instant::now();
        let mut backoff = Backoff::new();
        loop {
            alive(&mut self.ui, op)?;
            if self.ui.dialogs().iter().any(&is) {
                // Child controls finish initializing right after the dialog becomes visible.
                std::thread::sleep(Duration::from_millis(100));
                return self.ui.dialogs().into_iter().find(|d| is(d)).ok_or_else(|| VijeoError::Internal(format!("the {op} dialog closed unexpectedly")));
            }
            self.handle_dialogs(&is)?;
            if start.elapsed() >= timeout {
                return Err(VijeoError::Timeout { op: format!("{op}: Vijeo did not open the dialog"), ms: timeout.as_millis() as u64 });
            }
            backoff.sleep();
        }
    }

    /// Waits after renaming a node in the Navigator: returns a `MessageBox` if Vijeo rejected the name,
    /// or `None` once the node reflects the expected name and a brief margin passes without alerts (max 800 ms).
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

    /// Waits until the main frame title reflects the project and no dialogs with buttons remain.
    pub(super) fn wait_open(&mut self) -> VijeoResult<()> {
        let prefix = format!("{} - ", self.temp);
        self.wait_until("open project", self.t.open, |p| {
            (p.ui.title().is_some_and(|s| s.starts_with(&prefix)) && p.ui.dialogs().iter().all(|d| d.button_ids().is_empty())).then_some(())
        })
    }

    /// Cancels open dialogs (diagnostic helper).
    pub fn cancel_dialogs(&mut self) {
        for d in self.ui.dialogs() {
            let _ = d.click(IDCANCEL);
        }
        let _ = self.wait_until("close dialog", self.t.call, |p| p.ui.dialogs().is_empty().then_some(()));
    }
}
