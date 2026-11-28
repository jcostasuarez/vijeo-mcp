//! Lectura de la ventana de salida de Vijeo-Frame («Feedback Zone»).
//!
//! Es un `ListBox` estándar con `LBS_HASSTRINGS` (id 102) dentro de la barra de id 711, así que
//! `LB_GETTEXT` funciona entre procesos sin inyectar nada. Se busca por ids y no por el título, que
//! depende del idioma de Vijeo. Vijeo la vacía al empezar cada compilación.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetDlgCtrlID, GetParent, GetWindowThreadProcessId, IsWindow, SendMessageTimeoutW, GA_ROOT, SMTO_ABORTIFHUNG, SMTO_BLOCK,
};

use crate::dialog::{class_of, descendants_of, top_windows_of};

const FEEDBACK_BAR_ID: i32 = 711;
const LISTBOX_ID: i32 = 102;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018A;
const LB_GETCOUNT: u32 = 0x018B;
/// Tiempo máximo por mensaje: si Vijeo no responde se deja de leer.
const MSG_TIMEOUT_MS: u32 = 2000;

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) -> Option<isize> {
    let mut result = 0usize;
    let ok = unsafe { SendMessageTimeoutW(hwnd, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG | SMTO_BLOCK, MSG_TIMEOUT_MS, Some(&mut result)) };
    (ok.0 != 0).then_some(result as isize)
}

/// ¿Tiene `hwnd` un antecesor (dentro de su ventana raíz) con id `id`?
fn has_ancestor_id(hwnd: HWND, id: i32) -> bool {
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let mut cur = unsafe { GetParent(hwnd) }.unwrap_or_default();
    while !cur.is_invalid() && cur != root {
        if unsafe { GetDlgCtrlID(cur) } == id {
            return true;
        }
        cur = unsafe { GetParent(cur) }.unwrap_or_default();
    }
    false
}

fn feedback_listbox(pid: u32) -> Option<HWND> {
    top_windows_of(pid).into_iter().flat_map(descendants_of).find(|&h| {
        class_of(h).eq_ignore_ascii_case("ListBox") && unsafe { GetDlgCtrlID(h) } == LISTBOX_ID && has_ancestor_id(h, FEEDBACK_BAR_ID)
    })
}

fn is_valid_listbox(h: HWND, pid: u32) -> bool {
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return false;
    }
    let mut owner = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut owner)) };
    owner == pid
}

/// Resuelve el `HWND` de la Feedback Zone de `pid`, reutilizando una caché por PID validada con `IsWindow`.
fn cached_feedback_listbox(pid: u32) -> Option<HWND> {
    static CACHE: OnceLock<Mutex<BTreeMap<u32, isize>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some(&raw) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&pid) {
        let h = HWND(raw as *mut _);
        if is_valid_listbox(h, pid) {
            return Some(h);
        }
    }
    let found = feedback_listbox(pid)?;
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|&p, &mut raw| p == pid || is_valid_listbox(HWND(raw as *mut _), p));
    map.insert(pid, found.0 as isize);
    Some(found)
}

/// Margen mínimo en caracteres UTF-16 al leer una línea del `ListBox` entre procesos.
/// `SendMessageTimeoutW(LB_GETTEXT)` no recibe el tamaño del buffer destino: si Vijeo vacía o
/// reemplaza la línea entre `LB_GETTEXTLEN` y `LB_GETTEXT`, un buffer exacto (`len + 1`) provoca
/// escritura fuera de límites en el heap (`0xc0000374 STATUS_HEAP_CORRUPTION`).
const MIN_LINE_BUF_CHARS: usize = 8192;

fn read_line(lb: HWND, index: usize) -> Option<String> {
    let len = send(lb, LB_GETTEXTLEN, index, 0)?;
    if len < 0 {
        return None;
    }
    let cap = (len as usize).saturating_add(1024).max(MIN_LINE_BUF_CHARS);
    let mut buf = vec![0u16; cap];
    let n = send(lb, LB_GETTEXT, index, buf.as_mut_ptr() as isize)?;
    if n < 0 {
        return None;
    }
    let n = (n as usize).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Sincroniza `lines` con un `ListBox` de `count` elementos leyendo sólo las líneas nuevas cuando
/// el prefijo no cambió (evita releer `0..count` en cada sondeo de compilación).
fn sync_lines(lines: &mut Vec<String>, count: usize, mut read_at: impl FnMut(usize) -> Option<String>) -> Option<()> {
    if count == 0 {
        lines.clear();
        return Some(());
    }
    let prev = lines.len();
    if prev > 0 && count >= prev {
        // Comprueba la primera y la última línea ya leídas para detectar si Vijeo vació y rellenó el ListBox.
        let first = read_at(0)?;
        let last_same = if prev == 1 {
            true
        } else {
            read_at(prev - 1)?.as_str() == lines[prev - 1].as_str()
        };
        if first == lines[0] && last_same {
            if count > prev {
                lines.reserve(count - prev);
                for i in prev..count {
                    lines.push(read_at(i)?);
                }
            }
            return Some(());
        }
        // Cambió el contenido previo: relee todo aprovechando `first`.
        lines.clear();
        lines.reserve(count);
        lines.push(first);
        for i in 1..count {
            lines.push(read_at(i)?);
        }
        return Some(());
    }
    lines.clear();
    lines.reserve(count);
    for i in 0..count {
        lines.push(read_at(i)?);
    }
    Some(())
}

/// Lector incremental de la Feedback Zone para sondeos repetidos (compilación, importación de variables).
/// Cachea el `HWND` del `ListBox` (validado con `IsWindow`) y lee sólo las líneas nuevas en cada sondeo.
pub struct FeedbackReader {
    pid: u32,
    lines: Vec<String>,
}

impl FeedbackReader {
    pub fn new(pid: u32) -> Self {
        Self { pid, lines: Vec::new() }
    }

    /// Actualiza y devuelve todas las líneas actuales de la Feedback Zone, o `None` si no responde.
    pub fn poll(&mut self) -> Option<&[String]> {
        let lb = cached_feedback_listbox(self.pid)?;
        let count = send(lb, LB_GETCOUNT, 0, 0)?.max(0) as usize;
        sync_lines(&mut self.lines, count, |i| read_line(lb, i))?;
        Some(&self.lines)
    }
}

/// Líneas de la Feedback Zone del proceso `pid`. `None` si no se encuentra la ventana o no responde.
pub fn feedback_lines(pid: u32) -> Option<Vec<String>> {
    let lb = cached_feedback_listbox(pid)?;
    let count = send(lb, LB_GETCOUNT, 0, 0)?.max(0) as usize;
    let mut lines = Vec::with_capacity(count);
    for i in 0..count {
        lines.push(read_line(lb, i)?);
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_sync_avoids_rereading_unchanged_lines() {
        let mut lines = Vec::new();
        let src1 = ["A", "B", "C", "D"];
        let mut reads = 0usize;
        sync_lines(&mut lines, src1.len(), |i| {
            reads += 1;
            Some(src1[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["A", "B", "C", "D"]);
        assert_eq!(reads, 4);

        // Sin cambios: sólo comprueba primera y última línea (2 lecturas en vez de 4).
        reads = 0;
        sync_lines(&mut lines, src1.len(), |i| {
            reads += 1;
            Some(src1[i].to_owned())
        })
        .unwrap();
        assert_eq!(reads, 2);

        // Se añaden 2 líneas: lee primera, última anterior y las 2 nuevas (4 en vez de 6).
        let src2 = ["A", "B", "C", "D", "E", "F"];
        reads = 0;
        sync_lines(&mut lines, src2.len(), |i| {
            reads += 1;
            Some(src2[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["A", "B", "C", "D", "E", "F"]);
        assert_eq!(reads, 4);

        // Vijeo vacía y vuelve a escribir con el mismo número de líneas: se detecta y relee todo.
        let src3 = ["X", "Y", "Z", "W", "Q", "R"];
        reads = 0;
        sync_lines(&mut lines, src3.len(), |i| {
            reads += 1;
            Some(src3[i].to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["X", "Y", "Z", "W", "Q", "R"]);
        assert_eq!(reads, 7); // 2 de comprobación + 5 restantes (0 se reutiliza)

        // Vijeo vacía a 0 líneas: 0 lecturas.
        reads = 0;
        sync_lines(&mut lines, 0, |_| {
            reads += 1;
            None
        })
        .unwrap();
        assert!(lines.is_empty());
        assert_eq!(reads, 0);
    }
}
