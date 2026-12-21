//! Target text table (`<target>/…/LangManager/LangManagerData`), read and written without Vijeo.
//!
//! Stores panel texts and variable alarm messages (property 0x0B on each variable holds its text id).
//! Format (`CLanguageManager::Save` @630d0c20 and `CLanguageInfo` save @630ce5a0 in `HMIManagers.dll`,
//! confirmed against Machine Expert Basic examples, real projects, and one created with Import Variables):
//!
//! ```text
//! 0x00 u32 4 (version)
//! 0x04 u32 initial system language (eSysLanguage: 0 = none, 5 = Spanish in the corpus)
//! 0x08 u32 ACTIVE user language id        (CLanguageManager+0x0C)
//! 0x0C u32 INITIAL user language id       (CLanguageManager+0x08)
//! 0x10 u32 next user language id          (CLanguageManager+0x10, never decremented)
//! 0x14 u32 next text (string) id          (CLanguageManager+0x14, never decremented)
//! 0x18 u32 language count
//! per language (CLanguageInfo):
//!   u32 3 | u32 language id | u32 language number | u32 locale (eSysLanguage) | u32 digit grouping |
//!   CLanguageFont (language default font) | BSTR language name | BSTR description | u32 n |
//!   n × (u32 string id | CLanguageString: u32 2 | BSTR text | u8 has font | [CLanguageFont])
//! tail: u32 k | k × u32 (system languages in use) | u32 custom_font_map_count |
//!       custom_font_map_count × (u32 id, BSTR font_name) | u32 status_flags (this+0x3C) | [u8 slack]
//! ```
//!
//! The first language's 20-byte head sits at `0x1C..0x30`, so its font starts at `0x30` ([`FONT_AT`]). The
//! language count was long read from `0x08` (which is the *active language id*, `1` in every single-language
//! corpus project, so it looked right); the real field is `0x18`. A legacy layout (count at `0x08`, blocks back to
//! back without the 20-byte head) is still parsed for old synthetic fixtures but is read-only for the
//! language-management API (`add_language`, `remove_language`, ...).
//!
//! BSTR = `u32 byte count including NUL | UTF-16 + NUL` (`u32 0` = empty text). CLanguageFont v4 = `u32 4 | u32 type | u32
//! style | i32 height | i32 width | BSTR face | i32 GP height | i32 GP width | u32 GP face | u8 charset | i32 AGFA size |
//! u32 AGFA face` (`objetos/formas.md`). Entries are unordered (serialized from a map); alarm messages created
//! by Vijeo have no per-entry font and take a new id from the header counter.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::widgets::shapes::Font;

/// Offset of the next text id in the header.
const NEXT_ID_AT: usize = 0x14;
/// Offset of the active user language id in the header.
const ACTIVE_LANG_AT: usize = 0x08;
/// Offset of the initial user language id in the header.
const INITIAL_LANG_AT: usize = 0x0C;
/// Offset of the next user language id in the header.
const NEXT_LANG_ID_AT: usize = 0x10;
/// Offset of the language count in the header.
const LANG_COUNT_AT: usize = 0x18;
/// Offset of the first language's 20-byte head (`3 | id | number | locale | digit grouping`).
const FIRST_HEAD_AT: usize = 0x1C;
/// Size of a per-language head.
const HEAD_LEN: usize = 20;
/// Offset of the language font in the header.
const FONT_AT: usize = 0x30;
/// Bytes between the language name and the text count when the description is empty (legacy fixtures).
#[cfg(test)]
const BEFORE_COUNT: [u8; 6] = [2, 0, 0, 0, 0, 0];

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn put_u32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

/// Reads a BSTR at `i`: `(text, end_offset)`.
fn bstr(b: &[u8], i: usize) -> Option<(String, usize)> {
    let n = u32_at(b, i)? as usize;
    if n == 0 {
        return Some((String::new(), i + 4));
    }
    if n < 2 || !n.is_multiple_of(2) {
        return None;
    }
    let body = b.get(i + 4..i + 4 + n)?;
    if body[n - 2..] != [0, 0] {
        return None;
    }
    let units: Vec<u16> = body[..n - 2].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    Some((String::from_utf16(&units).ok()?, i + 4 + n))
}

fn bstr_bytes(s: &str) -> Vec<u8> {
    let mut text: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    text.extend([0, 0]);
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text);
    out
}

fn bstr_bytes_opt(s: &str, text_null: bool) -> Vec<u8> {
    if text_null && s.is_empty() {
        0u32.to_le_bytes().to_vec()
    } else {
        bstr_bytes(s)
    }
}

/// End offset of a CLanguageFont v4 starting at `i`.
fn font_end(b: &[u8], i: usize) -> Option<usize> {
    if u32_at(b, i)? != 4 {
        return None;
    }
    let (_, q) = bstr(b, i + 20)?;
    // GP height, width, and face, charset, AGFA size and face.
    let end = q + 12 + 1 + 8;
    (end <= b.len()).then_some(end)
}

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Path of target `k`'s text table stream (in creation order): `/Targets/Target N/Component M/LangManager/…`.
pub fn stream_path(c: &Cfb, k: usize) -> Option<String> {
    let storage = crate::swx::target_storages(c).into_iter().nth(k)?;
    let base = format!("/Targets/{storage}");
    c.walk_storage(&base)
        .ok()?
        .filter(|e| e.is_stream() && e.name() == "LangManagerData")
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with("/LangManager/LangManagerData"))
}

/// Loads target `k`'s text table: `None` if absent; `Err` if unrecognized.
pub fn load(c: &mut Cfb, k: usize) -> Option<(String, Result<LangTable, String>)> {
    let path = stream_path(c, k)?;
    let b = crate::swx::stream(c, &path)?;
    Some((path, LangTable::parse(b)))
}

/// A text entry in the table.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: u32,
    pub at: usize,
    /// Offset of the BSTR.
    pub text_at: usize,
    /// End of the BSTR (where the font flag `u8` begins).
    pub text_end: usize,
    pub end: usize,
    pub text: String,
    /// `true` when the original BSTR was null (`u32 0`) rather than empty (`u32 2 | 0x0000`).
    pub text_null: bool,
}

/// Text block for an additional language (`languages > 1`), using the same format as the primary one.
#[derive(Debug, Clone)]
pub struct LanguageBlock {
    /// Start of the block including its 20-byte head (equals `start` in the legacy layout).
    pub head_at: usize,
    /// Start of the language `CLanguageFont`.
    pub start: usize,
    pub language: String,
    pub description: String,
    pub count_at: usize,
    pub entries: Vec<Entry>,
    pub entries_end: usize,
    id_index: HashMap<u32, usize>,
}

/// In-memory state of a language during batch editing ([`LangTable::batch`]): avoids repeated
/// `splice`/`drain` calls on the full buffer and rebuilds `LangManagerData` in a single O(N) pass.
#[derive(Debug, Clone)]
struct BatchEntry {
    id: u32,
    text: String,
    text_null: bool,
    /// `[0]` without a per-entry font, or `[1, CLanguageFont...]` when preserving a per-entry font.
    font_tail: Vec<u8>,
}

#[derive(Debug, Clone)]
struct BatchBlock {
    /// Fixed header of the language block (from the block head to `count_at`, including head, language font, name, and description).
    prefix: Vec<u8>,
    /// Offset of the language font inside `prefix` (`0` for the first language and legacy layout, 20 otherwise).
    font_off: usize,
    entries: Vec<Option<BatchEntry>>,
    id_index: HashMap<u32, usize>,
    live_count: usize,
}

#[derive(Debug, Clone)]
struct BatchState {
    /// Common stream header (`0..FONT_AT`).
    header: Vec<u8>,
    next_id: u32,
    blocks: Vec<BatchBlock>,
    /// Stream tail after the last language block.
    tail: Vec<u8>,
}

/// Decoded tail of `LangManagerData` (`CLanguageManager::Save` @ `HMIManagers.dll 0x630d0a0e..0x630d0bde`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangTableTail {
    /// System language IDs in use (`eSysLanguage`).
    pub system_languages: Vec<u32>,
    /// Optional custom font-id map (`count × (u32 id, BSTR font_name)`).
    pub custom_font_map: Vec<(u32, String)>,
    /// Manager status flags (`CLanguageManager+0x3C`, e.g. `0` in VD 6.2 or `4` in VD 6.3).
    pub status_flags: u32,
    /// Optional 1-byte `SetSize(pos + 1)` slack byte after `status_flags`.
    pub slack: Option<u8>,
}

pub struct LangTable {
    pub b: Vec<u8>,
    pub languages: u32,
    pub language: String,
    /// Description of the primary language.
    pub description: String,
    count_at: usize,
    pub entries: Vec<Entry>,
    entries_end: usize,
    /// `id → index in entries` map for O(1) lookups in the primary language.
    id_index: HashMap<u32, usize>,
    /// Additional language blocks (`1..languages`) when their format matches the primary block.
    pub extra_languages: Vec<LanguageBlock>,
    /// `20` for the real layout (per-language heads, count at `0x18`), `0` for the legacy fixture layout.
    head_len: usize,
    batch_depth: usize,
    batch_state: Option<BatchState>,
}

fn bad(what: &str) -> String {
    format!("LangManagerData: unrecognized {what}; texts cannot be read or edited without Vijeo")
}

/// Parses a language block (`CLanguageFont | BSTR name | BSTR description | u32 n | n × Entry`) whose font starts at
/// `start`; the block's own head (if any) is the `head_len` bytes before it.
fn parse_block(b: &[u8], start: usize, head_len: usize) -> Result<LanguageBlock, String> {
    let q = font_end(b, start).ok_or_else(|| bad("language font"))?;
    let (language, q) = bstr(b, q).ok_or_else(|| bad("language name"))?;
    let (description, q) = bstr(b, q).ok_or_else(|| bad("text list header"))?;
    let count_at = q;
    let n = u32_at(b, count_at).ok_or_else(|| bad("text count"))?;
    let mut p = count_at + 4;
    let mut entries = Vec::with_capacity(n as usize);
    let mut id_index = HashMap::with_capacity(n as usize);
    for idx in 0..n as usize {
        let id = u32_at(b, p).ok_or_else(|| bad("text entry"))?;
        if u32_at(b, p + 4) != Some(2) {
            return Err(bad("text entry"));
        }
        let text_at = p + 8;
        let text_null = u32_at(b, text_at) == Some(0);
        let (text, text_end) = bstr(b, text_at).ok_or_else(|| bad("text entry"))?;
        let end = match b.get(text_end) {
            Some(0) => text_end + 1,
            Some(1) => font_end(b, text_end + 1).ok_or_else(|| bad("text entry font"))?,
            _ => return Err(bad("text entry")),
        };
        id_index.insert(id, idx);
        entries.push(Entry { id, at: p, text_at, text_end, end, text, text_null });
        p = end;
    }
    Ok(LanguageBlock {
        head_at: start - head_len,
        start,
        language,
        description,
        count_at,
        entries,
        entries_end: p,
        id_index,
    })
}

fn encode_entry_opt(id: u32, text: &str, text_null: bool, font_tail: &[u8], out: &mut Vec<u8>) -> Entry {
    let at = out.len();
    out.extend(id.to_le_bytes());
    out.extend(2u32.to_le_bytes());
    let text_at = out.len();
    out.extend(bstr_bytes_opt(text, text_null));
    let text_end = out.len();
    out.extend_from_slice(font_tail);
    let end = out.len();
    Entry { id, at, text_at, text_end, end, text: text.to_owned(), text_null: text_null && text.is_empty() }
}

fn encode_entry(id: u32, text: &str, font_tail: &[u8], out: &mut Vec<u8>) -> Entry {
    encode_entry_opt(id, text, false, font_tail, out)
}

fn shift_offset(off: usize, delta: isize) -> usize {
    (off as isize + delta) as usize
}

impl LangTable {
    /// Decodes the trailing bytes after all language blocks (`CLanguageManager::Save` @ `0x630d0a0e..0x630d0bde`):
    /// `u32 sys_lang_count | sys_lang_count × u32 | u32 font_map_count | font_map_count × (u32, BSTR) | u32 status_flags | [u8 slack]`.
    pub fn parse_tail(&self) -> Result<LangTableTail, String> {
        let start = self.extra_languages.last().map(|l| l.entries_end).unwrap_or(self.entries_end);
        let b = &self.b;
        let mut p = start;
        let sys_count = u32_at(b, p).ok_or_else(|| bad("tail system language count"))? as usize;
        p += 4;
        if sys_count > 256 || p + sys_count * 4 > b.len() {
            return Err(bad("tail system languages"));
        }
        let mut system_languages = Vec::with_capacity(sys_count);
        for _ in 0..sys_count {
            system_languages.push(u32_at(b, p).unwrap());
            p += 4;
        }
        let font_count = u32_at(b, p).ok_or_else(|| bad("tail custom font map count"))? as usize;
        p += 4;
        if font_count > 4096 {
            return Err(bad("tail custom font map"));
        }
        let mut custom_font_map = Vec::with_capacity(font_count);
        for _ in 0..font_count {
            let id = u32_at(b, p).ok_or_else(|| bad("tail custom font id"))?;
            p += 4;
            let (name, next_p) = bstr(b, p).ok_or_else(|| bad("tail custom font name"))?;
            p = next_p;
            custom_font_map.push((id, name));
        }
        let status_flags = u32_at(b, p).ok_or_else(|| bad("tail status_flags"))?;
        p += 4;
        let slack = match b.len().checked_sub(p) {
            Some(0) => None,
            Some(1) => Some(b[p]),
            _ => return Err(format!("LangManagerData tail: {} unexpected trailing bytes at {p:#x}", b.len() - p)),
        };
        Ok(LangTableTail { system_languages, custom_font_map, status_flags, slack })
    }

    pub fn parse(b: Vec<u8>) -> Result<Self, String> {
        if u32_at(&b, 0) != Some(4) {
            return Err(bad("version"));
        }
        // Real layout: count at 0x18 and the first language's head (version 3) at 0x1C. Anything else is the legacy
        // fixture layout (count at 0x08, no per-language heads).
        let real = u32_at(&b, LANG_COUNT_AT).is_some_and(|n| n >= 1) && u32_at(&b, FIRST_HEAD_AT) == Some(3);
        let (languages, head_len) = if real {
            (u32_at(&b, LANG_COUNT_AT).ok_or_else(|| bad("header"))?, HEAD_LEN)
        } else {
            (u32_at(&b, 8).ok_or_else(|| bad("header"))?, 0)
        };
        let first = parse_block(&b, FONT_AT, head_len)?;
        let next = u32_at(&b, NEXT_ID_AT).ok_or_else(|| bad("header"))?;
        if first.entries.iter().any(|e| e.id >= next) {
            return Err(bad("text id counter"));
        }
        // If there is more than one language, try parsing the subsequent blocks with the same format.
        // If the separator/format differs in an unseen real-world project, leave `extra_languages` incomplete
        // so `editable()` safely refuses edits instead of corrupting bytes.
        let mut extra_languages = Vec::new();
        if languages > 1 {
            let mut cursor = first.entries_end;
            let mut all_ok = true;
            for _ in 1..languages {
                if head_len != 0 && u32_at(&b, cursor) != Some(3) {
                    all_ok = false;
                    break;
                }
                match parse_block(&b, cursor + head_len, head_len) {
                    Ok(blk) if !blk.entries.iter().any(|e| e.id >= next) => {
                        cursor = blk.entries_end;
                        extra_languages.push(blk);
                    }
                    _ => {
                        all_ok = false;
                        break;
                    }
                }
            }
            if !all_ok {
                extra_languages.clear();
            }
        }
        Ok(LangTable {
            b,
            languages,
            language: first.language,
            description: first.description,
            count_at: first.count_at,
            entries: first.entries,
            entries_end: first.entries_end,
            id_index: first.id_index,
            extra_languages,
            head_len,
            batch_depth: 0,
            batch_state: None,
        })
    }

    /// Names of parsed languages (`[language]` in single-language projects; all of them in supported multi-language projects).
    pub fn language_names(&self) -> Vec<&str> {
        let mut out = vec![self.language.as_str()];
        out.extend(self.extra_languages.iter().map(|l| l.language.as_str()));
        out
    }

    /// Text for `id` in the primary language (O(1), also works inside a batch).
    pub fn text(&self, id: u32) -> Option<&str> {
        self.text_for_language(0, id)
    }

    /// Text for `id` in language `lang_index` (`0` = primary).
    pub fn text_for_language(&self, lang_index: usize, id: u32) -> Option<&str> {
        if let Some(st) = &self.batch_state {
            let blk = st.blocks.get(lang_index)?;
            let &idx = blk.id_index.get(&id)?;
            return blk.entries[idx].as_ref().map(|e| e.text.as_str());
        }
        if lang_index == 0 {
            self.id_index.get(&id).and_then(|&i| self.entries.get(i)).map(|e| e.text.as_str())
        } else {
            let blk = self.extra_languages.get(lang_index - 1)?;
            blk.id_index.get(&id).and_then(|&i| blk.entries.get(i)).map(|e| e.text.as_str())
        }
    }

    pub fn has(&self, id: u32) -> bool {
        (0..self.languages as usize).any(|i| self.text_for_language(i, id).is_some())
    }

    /// `id → text` map for the primary language.
    pub fn texts(&self) -> std::collections::BTreeMap<u32, String> {
        if let Some(st) = &self.batch_state {
            return st.blocks[0].entries.iter().flatten().map(|e| (e.id, e.text.clone())).collect();
        }
        self.entries.iter().map(|e| (e.id, e.text.clone())).collect()
    }

    fn editable(&self) -> Result<(), String> {
        let parsed = 1 + self.extra_languages.len() as u32;
        if self.languages == 0 || parsed != self.languages {
            return Err(format!(
                "target has {} languages in an unrecognized format for offline editing: edit it in Vijeo",
                self.languages
            ));
        }
        Ok(())
    }

    /// Begins a batch edit: mutations (`add`, `set`, `remove`, `add_localized`, `set_for_language`)
    /// operate in O(1) in memory and [`commit_batch`] rebuilds `LangManagerData` in a single O(N) pass.
    /// Nested batches are supported (materialized only when closing the outermost batch).
    pub fn begin_batch(&mut self) -> Result<(), String> {
        self.editable()?;
        if self.batch_depth == 0 {
            let mut blocks = Vec::with_capacity(self.languages as usize);
            let make_block = |b: &[u8], start: usize, font_off: usize, count_at: usize, entries: &[Entry]| {
                let prefix = b[start..count_at].to_vec();
                let mut be = Vec::with_capacity(entries.len());
                let mut idx = HashMap::with_capacity(entries.len());
                for (i, e) in entries.iter().enumerate() {
                    idx.insert(e.id, i);
                    be.push(Some(BatchEntry {
                        id: e.id,
                        text: e.text.clone(),
                        text_null: e.text_null,
                        font_tail: b[e.text_end..e.end].to_vec(),
                    }));
                }
                BatchBlock { prefix, font_off, live_count: entries.len(), entries: be, id_index: idx }
            };
            blocks.push(make_block(&self.b, FONT_AT, 0, self.count_at, &self.entries));
            for extra in &self.extra_languages {
                blocks.push(make_block(&self.b, extra.head_at, extra.start - extra.head_at, extra.count_at, &extra.entries));
            }
            let last_end = self.extra_languages.last().map(|l| l.entries_end).unwrap_or(self.entries_end);
            self.batch_state = Some(BatchState {
                header: self.b[..FONT_AT].to_vec(),
                next_id: u32_at(&self.b, NEXT_ID_AT).unwrap_or_default(),
                blocks,
                tail: self.b[last_end..].to_vec(),
            });
        }
        self.batch_depth += 1;
        Ok(())
    }

    /// Discards the active batch (if any) without modifying `self.b`.
    pub fn abort_batch(&mut self) {
        self.batch_depth = 0;
        self.batch_state = None;
    }

    /// Closes one batch nesting level and, upon exiting the outermost batch, re-serializes `self.b` in a single O(N) pass.
    pub fn commit_batch(&mut self) -> Result<(), String> {
        if self.batch_depth == 0 {
            return Ok(());
        }
        self.batch_depth -= 1;
        if self.batch_depth > 0 {
            return Ok(());
        }
        let Some(st) = self.batch_state.take() else { return Ok(()) };
        let mut out = Vec::with_capacity(self.b.len().max(256));
        out.extend_from_slice(&st.header);
        put_u32(&mut out, NEXT_ID_AT, st.next_id);

        struct FirstBlock {
            count_at: usize,
            entries: Vec<Entry>,
            entries_end: usize,
            id_index: HashMap<u32, usize>,
        }
        let mut new_first: Option<FirstBlock> = None;
        let mut new_extras = Vec::with_capacity(st.blocks.len().saturating_sub(1));
        for (bi, blk) in st.blocks.into_iter().enumerate() {
            let start = out.len();
            out.extend_from_slice(&blk.prefix);
            let count_at = out.len();
            out.extend((blk.live_count as u32).to_le_bytes());
            let mut entries = Vec::with_capacity(blk.live_count);
            let mut id_index = HashMap::with_capacity(blk.live_count);
            for item in blk.entries.into_iter().flatten() {
                let idx = entries.len();
                id_index.insert(item.id, idx);
                entries.push(encode_entry_opt(item.id, &item.text, item.text_null, &item.font_tail, &mut out));
            }
            let entries_end = out.len();
            if bi == 0 {
                new_first = Some(FirstBlock { count_at, entries, entries_end, id_index });
            } else {
                let prev = &self.extra_languages[bi - 1];
                new_extras.push(LanguageBlock {
                    head_at: start,
                    start: start + blk.font_off,
                    language: prev.language.clone(),
                    description: prev.description.clone(),
                    count_at,
                    entries,
                    entries_end,
                    id_index,
                });
            }
        }
        out.extend_from_slice(&st.tail);
        if let Some(first) = new_first {
            self.b = out;
            self.count_at = first.count_at;
            self.entries = first.entries;
            self.entries_end = first.entries_end;
            self.id_index = first.id_index;
            self.extra_languages = new_extras;
        }
        Ok(())
    }

    /// Executes `f` inside a transactional batch: if `f` fails, changes are discarded; if it succeeds,
    /// `LangManagerData` is re-serialized once in O(N).
    pub fn batch<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        self.begin_batch()?;
        match f(self) {
            Ok(v) => {
                self.commit_batch()?;
                Ok(v)
            }
            Err(e) => {
                self.abort_batch();
                Err(e)
            }
        }
    }

    /// Shifts offsets of all blocks after `from_block` (exclusive) by `delta` bytes.
    fn shift_blocks_after(&mut self, from_block: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        for blk in self.extra_languages.iter_mut().skip(from_block) {
            blk.head_at = shift_offset(blk.head_at, delta);
            blk.start = shift_offset(blk.start, delta);
            blk.count_at = shift_offset(blk.count_at, delta);
            blk.entries_end = shift_offset(blk.entries_end, delta);
            for e in &mut blk.entries {
                e.at = shift_offset(e.at, delta);
                e.text_at = shift_offset(e.text_at, delta);
                e.text_end = shift_offset(e.text_end, delta);
                e.end = shift_offset(e.end, delta);
            }
        }
    }

    /// Adds a new text entry (without a per-entry font, matching Vijeo alarm messages) using the next id, and returns the id.
    /// In supported multi-language projects, inserts the same text into all languages.
    pub fn add(&mut self, text: &str) -> Result<u32, String> {
        self.add_with_font(text, None)
    }

    /// Adds a new text entry with an optional `CLanguageFont` v4 (required for `Text` objects in Vijeo 6.3).
    pub fn add_with_font(&mut self, text: &str, font: Option<&[u8]>) -> Result<u32, String> {
        self.editable()?;
        let n_langs = self.languages as usize;
        let texts = vec![text; n_langs];
        self.add_localized_with_font(&texts, font)
    }

    /// Returns the `CLanguageFont` v4 bytes attached to entry `id` (primary language), if it has one.
    pub fn font_of(&self, id: u32) -> Option<Vec<u8>> {
        self.font_of_for_language(0, id)
    }

    /// Returns the `CLanguageFont` v4 bytes attached to entry `id` in language `lang_index` (`0` = primary), if any.
    pub fn font_of_for_language(&self, lang_index: usize, id: u32) -> Option<Vec<u8>> {
        if let Some(st) = &self.batch_state {
            let blk = st.blocks.get(lang_index)?;
            let &idx = blk.id_index.get(&id)?;
            let tail = &blk.entries[idx].as_ref()?.font_tail;
            return (tail.first() == Some(&1) && tail.len() > 1).then(|| tail[1..].to_vec());
        }
        let e = if lang_index == 0 {
            let &idx = self.id_index.get(&id)?;
            &self.entries[idx]
        } else {
            let blk = self.extra_languages.get(lang_index - 1)?;
            let &idx = blk.id_index.get(&id)?;
            &blk.entries[idx]
        };
        let tail = self.b.get(e.text_end..e.end)?;
        (tail.first() == Some(&1) && tail.len() > 1).then(|| tail[1..].to_vec())
    }

    /// Returns the default language `CLanguageFont` v4 bytes for `lang_index` (`0` = primary).
    pub fn language_font(&self, lang_index: usize) -> Option<Vec<u8>> {
        if let Some(st) = &self.batch_state {
            let blk = st.blocks.get(lang_index)?;
            let end = font_end(&blk.prefix, blk.font_off)?;
            return Some(blk.prefix[blk.font_off..end].to_vec());
        }
        let start = if lang_index == 0 {
            FONT_AT
        } else {
            self.extra_languages.get(lang_index - 1)?.start
        };
        let end = font_end(&self.b, start)?;
        Some(self.b[start..end].to_vec())
    }

    /// Updates the per-entry `CLanguageFont` v4 of `id` across all languages where it exists.
    /// `None` clears the per-entry override so Vijeo inherits the language default font.
    pub fn set_font(&mut self, id: u32, font: Option<&[u8]>) -> Result<(), String> {
        self.editable()?;
        let mut updated = 0;
        for lang_idx in 0..self.languages as usize {
            if self.text_for_language(lang_idx, id).is_some() {
                self.set_font_for_language(lang_idx, id, font)?;
                updated += 1;
            }
        }
        if updated == 0 {
            return Err(format!("no text entry with id {id}"));
        }
        Ok(())
    }

    /// Updates the per-entry `CLanguageFont` v4 of `id` in `lang_index` (`0` = primary).
    pub fn set_font_for_language(&mut self, lang_index: usize, id: u32, font: Option<&[u8]>) -> Result<(), String> {
        self.editable()?;
        if lang_index >= self.languages as usize {
            return Err(format!("language index {lang_index} out of range (there are {})", self.languages));
        }
        let font_tail: Vec<u8> = match font {
            Some(f) if !f.is_empty() => {
                if font_end(f, 0) != Some(f.len()) {
                    return Err("invalid CLanguageFont v4 bytes".into());
                }
                let mut v = Vec::with_capacity(1 + f.len());
                v.push(1);
                v.extend_from_slice(f);
                v
            }
            _ => vec![0],
        };
        if let Some(st) = self.batch_state.as_mut() {
            let blk = &mut st.blocks[lang_index];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = blk.entries[idx].as_mut().ok_or_else(|| format!("no text entry with id {id}"))?;
            e.font_tail = font_tail;
            return Ok(());
        }
        let (idx, text_end, end) = if lang_index == 0 {
            let &idx = self.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = &self.entries[idx];
            (idx, e.text_end, e.end)
        } else {
            let blk = &self.extra_languages[lang_index - 1];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = &blk.entries[idx];
            (idx, e.text_end, e.end)
        };
        let old_len = end - text_end;
        let delta = font_tail.len() as isize - old_len as isize;
        self.b.splice(text_end..end, font_tail);
        if lang_index == 0 {
            let e = &mut self.entries[idx];
            e.end = shift_offset(e.end, delta);
            if delta != 0 {
                for e in &mut self.entries[idx + 1..] {
                    e.at = shift_offset(e.at, delta);
                    e.text_at = shift_offset(e.text_at, delta);
                    e.text_end = shift_offset(e.text_end, delta);
                    e.end = shift_offset(e.end, delta);
                }
                self.entries_end = shift_offset(self.entries_end, delta);
                self.shift_blocks_after(0, delta);
            }
        } else {
            let bi = lang_index - 1;
            let blk = &mut self.extra_languages[bi];
            let e = &mut blk.entries[idx];
            e.end = shift_offset(e.end, delta);
            if delta != 0 {
                for e in &mut blk.entries[idx + 1..] {
                    e.at = shift_offset(e.at, delta);
                    e.text_at = shift_offset(e.text_at, delta);
                    e.text_end = shift_offset(e.text_end, delta);
                    e.end = shift_offset(e.end, delta);
                }
                blk.entries_end = shift_offset(blk.entries_end, delta);
                self.shift_blocks_after(bi + 1, delta);
            }
        }
        Ok(())
    }

    /// Creates a new entry with `new_text`, preserving the `CLanguageFont` (if any) from `src_id`.
    pub fn clone_entry_with_text(&mut self, src_id: u32, new_text: &str) -> Result<u32, String> {
        let font = self.font_of(src_id);
        self.add_with_font(new_text, font.as_deref())
    }

    /// Adds a new text entry with one string per language (`texts.len()` must equal `self.languages`).
    pub fn add_localized(&mut self, texts: &[&str]) -> Result<u32, String> {
        self.add_localized_with_font(texts, None)
    }

    /// Adds a new localized text entry with an optional `CLanguageFont` v4.
    pub fn add_localized_with_font(&mut self, texts: &[&str], font: Option<&[u8]>) -> Result<u32, String> {
        self.editable()?;
        if texts.len() != self.languages as usize {
            return Err(format!("expected {} texts (one per language), got {}", self.languages, texts.len()));
        }
        let font_tail: Vec<u8> = match font {
            Some(f) if !f.is_empty() => {
                let mut v = Vec::with_capacity(1 + f.len());
                v.push(1);
                v.extend_from_slice(f);
                v
            }
            _ => vec![0],
        };
        if let Some(st) = self.batch_state.as_mut() {
            let id = st.next_id;
            st.next_id += 1;
            for (blk, &txt) in st.blocks.iter_mut().zip(texts) {
                let idx = blk.entries.len();
                blk.id_index.insert(id, idx);
                blk.entries.push(Some(BatchEntry { id, text: txt.to_owned(), text_null: false, font_tail: font_tail.clone() }));
                blk.live_count += 1;
            }
            return Ok(id);
        }
        let id = u32_at(&self.b, NEXT_ID_AT).unwrap_or_default();
        put_u32(&mut self.b, NEXT_ID_AT, id + 1);
        // Primary block (language 0).
        let mut raw = Vec::new();
        let mut entry = encode_entry(id, texts[0], &font_tail, &mut raw);
        let at = self.entries_end;
        entry.at += at;
        entry.text_at += at;
        entry.text_end += at;
        entry.end += at;
        let delta = raw.len() as isize;
        self.b.splice(at..at, raw);
        let n = self.entries.len() as u32 + 1;
        put_u32(&mut self.b, self.count_at, n);
        let idx = self.entries.len();
        self.id_index.insert(id, idx);
        self.entries.push(entry);
        self.entries_end = shift_offset(self.entries_end, delta);
        self.shift_blocks_after(0, delta);
        // Additional language blocks (1..).
        for bi in 0..self.extra_languages.len() {
            let mut raw = Vec::new();
            let mut entry = encode_entry(id, texts[bi + 1], &font_tail, &mut raw);
            let at = self.extra_languages[bi].entries_end;
            let count_at = self.extra_languages[bi].count_at;
            entry.at += at;
            entry.text_at += at;
            entry.text_end += at;
            entry.end += at;
            let delta = raw.len() as isize;
            self.b.splice(at..at, raw);
            let blk = &mut self.extra_languages[bi];
            let n = blk.entries.len() as u32 + 1;
            put_u32(&mut self.b, count_at, n);
            let idx = blk.entries.len();
            blk.id_index.insert(id, idx);
            blk.entries.push(entry);
            blk.entries_end = shift_offset(blk.entries_end, delta);
            self.shift_blocks_after(bi + 1, delta);
        }
        Ok(id)
    }

    /// Duplicates an existing entry (text and per-entry font across all languages) under a new id.
    /// Preserves each language's own text, null-BSTR encoding, and per-entry `CLanguageFont`.
    pub fn clone_entry(&mut self, id: u32) -> Result<u32, String> {
        self.editable()?;
        if let Some(st) = self.batch_state.as_mut() {
            let mut cloned: Vec<Option<(String, bool, Vec<u8>)>> = Vec::with_capacity(st.blocks.len());
            let mut found = false;
            for blk in &st.blocks {
                if let Some(&idx) = blk.id_index.get(&id) {
                    if let Some(e) = blk.entries[idx].as_ref() {
                        cloned.push(Some((e.text.clone(), e.text_null, e.font_tail.clone())));
                        found = true;
                        continue;
                    }
                }
                cloned.push(None);
            }
            if !found {
                return Err(format!("no text entry with id {id}"));
            }
            let new_id = st.next_id;
            st.next_id += 1;
            for (blk, item) in st.blocks.iter_mut().zip(cloned) {
                if let Some((text, text_null, font_tail)) = item {
                    let idx = blk.entries.len();
                    blk.id_index.insert(new_id, idx);
                    blk.entries.push(Some(BatchEntry { id: new_id, text, text_null, font_tail }));
                    blk.live_count += 1;
                }
            }
            return Ok(new_id);
        }
        let mut items: Vec<Option<(String, bool, Vec<u8>)>> = Vec::with_capacity(self.languages as usize);
        let mut found = false;
        if let Some(&idx0) = self.id_index.get(&id) {
            let e0 = &self.entries[idx0];
            items.push(Some((e0.text.clone(), e0.text_null, self.b[e0.text_end..e0.end].to_vec())));
            found = true;
        } else {
            items.push(None);
        }
        for blk in &self.extra_languages {
            if let Some(&idx) = blk.id_index.get(&id) {
                let e = &blk.entries[idx];
                items.push(Some((e.text.clone(), e.text_null, self.b[e.text_end..e.end].to_vec())));
                found = true;
            } else {
                items.push(None);
            }
        }
        if !found {
            return Err(format!("no text entry with id {id}"));
        }
        let new_id = u32_at(&self.b, NEXT_ID_AT).unwrap_or_default();
        put_u32(&mut self.b, NEXT_ID_AT, new_id + 1);
        if let Some((text, text_null, font_tail)) = &items[0] {
            let mut raw = Vec::new();
            let mut entry = encode_entry_opt(new_id, text, *text_null, font_tail, &mut raw);
            let at = self.entries_end;
            entry.at += at;
            entry.text_at += at;
            entry.text_end += at;
            entry.end += at;
            let delta = raw.len() as isize;
            self.b.splice(at..at, raw);
            let n = self.entries.len() as u32 + 1;
            put_u32(&mut self.b, self.count_at, n);
            let idx = self.entries.len();
            self.id_index.insert(new_id, idx);
            self.entries.push(entry);
            self.entries_end = shift_offset(self.entries_end, delta);
            self.shift_blocks_after(0, delta);
        }
        for bi in 0..self.extra_languages.len() {
            if let Some((text, text_null, font_tail)) = &items[bi + 1] {
                let mut raw = Vec::new();
                let mut entry = encode_entry_opt(new_id, text, *text_null, font_tail, &mut raw);
                let at = self.extra_languages[bi].entries_end;
                let count_at = self.extra_languages[bi].count_at;
                entry.at += at;
                entry.text_at += at;
                entry.text_end += at;
                entry.end += at;
                let delta = raw.len() as isize;
                self.b.splice(at..at, raw);
                let blk = &mut self.extra_languages[bi];
                let n = blk.entries.len() as u32 + 1;
                put_u32(&mut self.b, count_at, n);
                let idx = blk.entries.len();
                blk.id_index.insert(new_id, idx);
                blk.entries.push(entry);
                blk.entries_end = shift_offset(blk.entries_end, delta);
                self.shift_blocks_after(bi + 1, delta);
            }
        }
        Ok(new_id)
    }

    /// Updates text `id` across all languages where it exists (preserving each language's font).
    pub fn set(&mut self, id: u32, text: &str) -> Result<(), String> {
        self.editable()?;
        let mut updated = 0;
        for lang_idx in 0..self.languages as usize {
            if self.text_for_language(lang_idx, id).is_some() {
                self.set_for_language(lang_idx, id, text)?;
                updated += 1;
            }
        }
        if updated == 0 {
            return Err(format!("no text entry with id {id}"));
        }
        Ok(())
    }

    /// Updates text `id` in a specific language (`0` = primary; preserves its font).
    pub fn set_for_language(&mut self, lang_index: usize, id: u32, text: &str) -> Result<(), String> {
        self.editable()?;
        if lang_index >= self.languages as usize {
            return Err(format!("language index {lang_index} out of range (there are {})", self.languages));
        }
        if let Some(st) = self.batch_state.as_mut() {
            let blk = &mut st.blocks[lang_index];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = blk.entries[idx].as_mut().ok_or_else(|| format!("no text entry with id {id}"))?;
            e.text = text.to_owned();
            e.text_null = false;
            return Ok(());
        }
        let encoded = bstr_bytes(text);
        let (idx, text_at, text_end) = if lang_index == 0 {
            let &idx = self.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = &self.entries[idx];
            (idx, e.text_at, e.text_end)
        } else {
            let blk = &self.extra_languages[lang_index - 1];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no text entry with id {id}"))?;
            let e = &blk.entries[idx];
            (idx, e.text_at, e.text_end)
        };
        let old_len = text_end - text_at;
        let delta = encoded.len() as isize - old_len as isize;
        self.b.splice(text_at..text_end, encoded);
        if lang_index == 0 {
            let e = &mut self.entries[idx];
            e.text_end = shift_offset(e.text_end, delta);
            e.end = shift_offset(e.end, delta);
            e.text = text.to_owned();
            e.text_null = false;
            if delta != 0 {
                for e in &mut self.entries[idx + 1..] {
                    e.at = shift_offset(e.at, delta);
                    e.text_at = shift_offset(e.text_at, delta);
                    e.text_end = shift_offset(e.text_end, delta);
                    e.end = shift_offset(e.end, delta);
                }
                self.entries_end = shift_offset(self.entries_end, delta);
                self.shift_blocks_after(0, delta);
            }
        } else {
            let bi = lang_index - 1;
            let blk = &mut self.extra_languages[bi];
            let e = &mut blk.entries[idx];
            e.text_end = shift_offset(e.text_end, delta);
            e.end = shift_offset(e.end, delta);
            e.text = text.to_owned();
            e.text_null = false;
            if delta != 0 {
                for e in &mut blk.entries[idx + 1..] {
                    e.at = shift_offset(e.at, delta);
                    e.text_at = shift_offset(e.text_at, delta);
                    e.text_end = shift_offset(e.text_end, delta);
                    e.end = shift_offset(e.end, delta);
                }
                blk.entries_end = shift_offset(blk.entries_end, delta);
                self.shift_blocks_after(bi + 1, delta);
            }
        }
        Ok(())
    }

    /// Removes text `id` from all languages where it exists (the counter does not decrement, matching Vijeo).
    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        self.editable()?;
        if let Some(st) = self.batch_state.as_mut() {
            if !st.blocks.iter().any(|blk| blk.id_index.contains_key(&id)) {
                return Err(format!("no text entry with id {id}"));
            }
            for blk in &mut st.blocks {
                if let Some(idx) = blk.id_index.remove(&id) {
                    blk.entries[idx] = None;
                    blk.live_count -= 1;
                }
            }
            return Ok(());
        }
        if !self.id_index.contains_key(&id) && !self.extra_languages.iter().any(|l| l.id_index.contains_key(&id)) {
            return Err(format!("no text entry with id {id}"));
        }
        // Remove from the primary language if present.
        if let Some(idx) = self.id_index.remove(&id) {
            let e = self.entries.remove(idx);
            let delta = -((e.end - e.at) as isize);
            self.b.drain(e.at..e.end);
            let n = self.entries.len() as u32;
            put_u32(&mut self.b, self.count_at, n);
            for (i, entry) in self.entries.iter_mut().enumerate().skip(idx) {
                entry.at = shift_offset(entry.at, delta);
                entry.text_at = shift_offset(entry.text_at, delta);
                entry.text_end = shift_offset(entry.text_end, delta);
                entry.end = shift_offset(entry.end, delta);
                self.id_index.insert(entry.id, i);
            }
            self.entries_end = shift_offset(self.entries_end, delta);
            self.shift_blocks_after(0, delta);
        }
        // Remove from additional languages where present.
        for bi in 0..self.extra_languages.len() {
            if let Some(idx) = self.extra_languages[bi].id_index.remove(&id) {
                let blk = &mut self.extra_languages[bi];
                let e = blk.entries.remove(idx);
                let delta = -((e.end - e.at) as isize);
                let count_at = blk.count_at;
                self.b.drain(e.at..e.end);
                let n = blk.entries.len() as u32;
                put_u32(&mut self.b, count_at, n);
                for (i, entry) in blk.entries.iter_mut().enumerate().skip(idx) {
                    entry.at = shift_offset(entry.at, delta);
                    entry.text_at = shift_offset(entry.text_at, delta);
                    entry.text_end = shift_offset(entry.text_end, delta);
                    entry.end = shift_offset(entry.end, delta);
                    blk.id_index.insert(entry.id, i);
                }
                blk.entries_end = shift_offset(blk.entries_end, delta);
                self.shift_blocks_after(bi + 1, delta);
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------
// Offline language management and batch translation export/import
// ---------------------------------------------------------------------------------------------------------

/// One language of the text table, as reported by [`LangTable::list_languages`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LanguageInfo {
    /// Position in the table (`0` = primary language).
    pub index: usize,
    /// Internal language id (`CLanguageInfo+8`, the value stored in the header's initial/active slots);
    /// `None` in the legacy fixture layout.
    pub language_id: Option<u32>,
    /// User language number (`CLanguageInfo+0xC`, XML `UserLanguageID`); `None` in the legacy layout.
    pub number: Option<u32>,
    /// Locale (`eSysLanguage`, XML `Locale`); `None` in the legacy layout.
    pub locale: Option<u32>,
    pub name: String,
    pub description: String,
    /// Summary of the language default font (e.g. `"GP/GPFontModern8x13 8x13 Normal"`).
    pub default_font: String,
    pub entry_count: usize,
    pub is_initial: bool,
    pub is_active: bool,
}

/// Language inventory of a text table.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LanguageTableInfo {
    pub languages: Vec<LanguageInfo>,
    /// Index of the initial language (`0` if the header id matches no language).
    pub initial_language_index: usize,
    /// Index of the active language (`0` if the header id matches no language).
    pub active_language_index: usize,
    /// Distinct string ids across all languages.
    pub total_string_ids: usize,
}

/// One exported translation row: every language's text for a string id (keyed by language name).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranslationRow {
    pub string_id: u32,
    pub texts: BTreeMap<String, String>,
}

/// One row to import: texts for an existing string id, keyed by language name (case-insensitive) or index.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranslationImportRow {
    pub string_id: u32,
    pub texts: BTreeMap<String, String>,
}

/// Result of [`LangTable::import_translations`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct TranslationImportStats {
    /// Language cells whose text actually changed.
    pub updated_entries: usize,
    /// Rows whose string id exists in no language (nothing was written for them).
    pub skipped_missing_ids: usize,
    /// The ids counted by `skipped_missing_ids`.
    pub missing_ids: Vec<u32>,
    /// Cells whose id exists in other languages but not in the addressed one (sparse entry; not created).
    pub skipped_missing_language_cells: usize,
    /// Cells already holding the imported text.
    pub unchanged: usize,
}

/// A language block while the table is being restructured (add/remove/rename/font change).
struct ModelBlock {
    /// Raw head: `[3, language id, language number, locale, digit grouping]`.
    head: [u32; 5],
    /// Language default `CLanguageFont` bytes.
    font: Vec<u8>,
    name: String,
    description: String,
    entries: Vec<BatchEntry>,
}

/// Whole-table model used by the language-level operations: rebuilt in one pass and verified by re-parsing.
struct Model {
    /// Header `0..0x1C` (version, system language, active/initial/next ids, next string id, language count).
    pre: Vec<u8>,
    blocks: Vec<ModelBlock>,
    tail: Vec<u8>,
}

impl Model {
    fn serialize(&self) -> Vec<u8> {
        let mut out = self.pre.clone();
        put_u32(&mut out, LANG_COUNT_AT, self.blocks.len() as u32);
        for blk in &self.blocks {
            for h in blk.head {
                out.extend(h.to_le_bytes());
            }
            out.extend_from_slice(&blk.font);
            out.extend(bstr_bytes(&blk.name));
            out.extend(bstr_bytes(&blk.description));
            out.extend((blk.entries.len() as u32).to_le_bytes());
            for e in &blk.entries {
                encode_entry_opt(e.id, &e.text, e.text_null, &e.font_tail, &mut out);
            }
        }
        out.extend_from_slice(&self.tail);
        out
    }

    fn id_of(&self, idx: usize) -> u32 {
        self.blocks[idx].head[1]
    }
}

fn validate_language_name(name: &str) -> Result<String, String> {
    let t = name.trim();
    crate::validator::editor::check_identifier(t, true).map_err(|e| format!("language '{t}': {e}"))?;
    Ok(t.to_owned())
}

impl LangTable {
    pub(crate) fn check_languages(&self, mut report: impl FnMut(&str, String)) {
        if !self.real_layout() {
            return;
        }
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        let mut numbers = HashSet::new();
        for i in 0..=self.extra_languages.len() {
            let Some((name, description, _, _)) = self.block_view(i) else { continue };
            let Some(head) = self.head_pos(i) else { continue };
            if let Err(e) = crate::validator::editor::check_identifier(name, true) {
                report(name, format!("Invalid language name: {e}"));
            }
            if !names.insert(name.to_lowercase()) {
                report(name, "Duplicate language name.".into());
            }
            if let Some(number) = u32_at(&self.b, head + 8) {
                if !(1..=32767).contains(&number) || !numbers.insert(number) {
                    report(name, format!("Language number {number} must be unique and in 1..=32767."));
                }
            }
            if let Some(id) = u32_at(&self.b, head + 4) {
                if id == u32::MAX || !ids.insert(id) {
                    report(name, format!("Invalid or duplicate internal language ID {id}."));
                }
            }
            if description.encode_utf16().count() > 255 {
                report(name, "Language description exceeds 255 UTF-16 code units.".into());
            }
        }
        for (slot, at) in [("initial", INITIAL_LANG_AT), ("active", ACTIVE_LANG_AT)] {
            if let Some(id) = u32_at(&self.b, at) {
                if !ids.contains(&id) {
                    report("Languages", format!("The {slot} language ID {id} is missing."));
                }
            }
        }
    }

    fn real_layout(&self) -> bool {
        self.head_len != 0
    }

    /// Offset of language `idx`'s 20-byte head (real layout only).
    fn head_pos(&self, idx: usize) -> Option<usize> {
        if !self.real_layout() {
            return None;
        }
        if idx == 0 {
            Some(FIRST_HEAD_AT)
        } else {
            self.extra_languages.get(idx - 1).map(|l| l.head_at)
        }
    }

    /// `(name, description, entries, font start)` of language `idx`.
    fn block_view(&self, idx: usize) -> Option<(&str, &str, &[Entry], usize)> {
        if idx == 0 {
            Some((&self.language, &self.description, &self.entries, FONT_AT))
        } else {
            let l = self.extra_languages.get(idx - 1)?;
            Some((&l.language, &l.description, &l.entries, l.start))
        }
    }

    /// Language-management operations act on the committed bytes of a fully recognized real-layout table.
    fn require_idle_real(&self) -> Result<(), String> {
        if self.batch_depth > 0 {
            return Err("language management is not available inside a batch".into());
        }
        self.editable()?;
        if !self.real_layout() {
            return Err("language management needs the Vijeo 6.3 LangManagerData layout (legacy fixture layout is read-only)".into());
        }
        Ok(())
    }

    /// Resolves a language by case-insensitive name, or by index. Names win over indexes.
    pub fn find_language(&self, query: &str) -> Result<usize, String> {
        let names = self.language_names();
        let q = query.trim();
        let ql = q.to_lowercase();
        if let Some(i) = names.iter().position(|n| n.to_lowercase() == ql) {
            return Ok(i);
        }
        if let Ok(i) = q.parse::<usize>() {
            return if i < names.len() {
                Ok(i)
            } else {
                Err(format!("language index {i} out of range (there are {})", names.len()))
            };
        }
        Err(format!("language '{query}' not found (available: {})", names.join(", ")))
    }

    /// Inventory of languages and header settings (committed state; not batch-aware).
    pub fn list_languages(&self) -> LanguageTableInfo {
        let n = 1 + self.extra_languages.len();
        let initial_id = self.real_layout().then(|| u32_at(&self.b, INITIAL_LANG_AT)).flatten();
        let active_id = self.real_layout().then(|| u32_at(&self.b, ACTIVE_LANG_AT)).flatten();
        let mut languages = Vec::with_capacity(n);
        let mut ids = HashSet::new();
        for i in 0..n {
            let Some((name, description, entries, font_start)) = self.block_view(i) else { continue };
            ids.extend(entries.iter().map(|e| e.id));
            let head = self.head_pos(i);
            let field = |k: usize| head.and_then(|p| u32_at(&self.b, p + 4 * k));
            let language_id = field(1);
            let default_font = font_end(&self.b, font_start)
                .and_then(|e| Font::from_bytes(&self.b[font_start..e]).ok())
                .map(|f| f.summary())
                .unwrap_or_default();
            let flag = |header_id: Option<u32>| match (header_id, language_id) {
                (Some(h), Some(l)) => h == l,
                _ => i == 0,
            };
            languages.push(LanguageInfo {
                index: i,
                language_id,
                number: field(2),
                locale: field(3),
                name: name.to_owned(),
                description: description.to_owned(),
                default_font,
                entry_count: entries.len(),
                is_initial: flag(initial_id),
                is_active: flag(active_id),
            });
        }
        let initial_language_index = languages.iter().position(|l| l.is_initial).unwrap_or(0);
        let active_language_index = languages.iter().position(|l| l.is_active).unwrap_or(0);
        LanguageTableInfo { languages, initial_language_index, active_language_index, total_string_ids: ids.len() }
    }

    /// Sets the initial (start-up) user language. Accepts an index or a case-insensitive name.
    /// Returns the language name.
    pub fn set_initial_language(&mut self, lang_query: &str) -> Result<String, String> {
        self.require_idle_real()?;
        let idx = self.find_language(lang_query)?;
        let id = self.head_pos(idx).and_then(|p| u32_at(&self.b, p + 4)).ok_or_else(|| bad("language head"))?;
        put_u32(&mut self.b, INITIAL_LANG_AT, id);
        Ok(self.language_names()[idx].to_owned())
    }

    /// Sets the active (editing) user language. Accepts an index or a case-insensitive name.
    /// Returns the language name.
    pub fn set_active_language(&mut self, lang_query: &str) -> Result<String, String> {
        self.require_idle_real()?;
        let idx = self.find_language(lang_query)?;
        let id = self.head_pos(idx).and_then(|p| u32_at(&self.b, p + 4)).ok_or_else(|| bad("language head"))?;
        put_u32(&mut self.b, ACTIVE_LANG_AT, id);
        Ok(self.language_names()[idx].to_owned())
    }

    /// Reads every language block into a [`Model`].
    fn model(&self) -> Result<Model, String> {
        self.require_idle_real()?;
        let n = 1 + self.extra_languages.len();
        let mut blocks = Vec::with_capacity(n);
        for i in 0..n {
            let (name, description, entries, font_start) = self.block_view(i).ok_or_else(|| bad("language block"))?;
            let head_at = self.head_pos(i).ok_or_else(|| bad("language head"))?;
            let mut head = [0u32; 5];
            for (k, h) in head.iter_mut().enumerate() {
                *h = u32_at(&self.b, head_at + 4 * k).ok_or_else(|| bad("language head"))?;
            }
            let fend = font_end(&self.b, font_start).ok_or_else(|| bad("language font"))?;
            blocks.push(ModelBlock {
                head,
                font: self.b[font_start..fend].to_vec(),
                name: name.to_owned(),
                description: description.to_owned(),
                entries: entries
                    .iter()
                    .map(|e| BatchEntry {
                        id: e.id,
                        text: e.text.clone(),
                        text_null: e.text_null,
                        font_tail: self.b[e.text_end..e.end].to_vec(),
                    })
                    .collect(),
            });
        }
        let last_end = self.extra_languages.last().map_or(self.entries_end, |l| l.entries_end);
        Ok(Model { pre: self.b[..FIRST_HEAD_AT].to_vec(), blocks, tail: self.b[last_end..].to_vec() })
    }

    /// Serializes `m`, verifies that it re-parses to the same languages/entries, and adopts it.
    fn commit_model(&mut self, m: Model) -> Result<(), String> {
        let parsed = LangTable::parse(m.serialize())?;
        let n = m.blocks.len();
        if !parsed.real_layout() || parsed.languages as usize != n || 1 + parsed.extra_languages.len() != n {
            return Err("language table round-trip failed: language blocks were not re-parsed".into());
        }
        for (i, mb) in m.blocks.iter().enumerate() {
            let (name, description, entries, _) = parsed.block_view(i).ok_or("language table round-trip failed")?;
            let same = name == mb.name
                && description == mb.description
                && entries.len() == mb.entries.len()
                && entries.iter().zip(&mb.entries).all(|(e, me)| e.id == me.id && e.text == me.text);
            if !same {
                return Err(format!("language table round-trip failed for language {i} ('{}')", mb.name));
            }
        }
        *self = parsed;
        Ok(())
    }

    /// Renames a language and optionally changes its description. Names must be unique (case-insensitive).
    pub fn rename_language(&mut self, lang_query: &str, new_name: &str, new_description: Option<&str>) -> Result<(), String> {
        let idx = self.find_language(lang_query)?;
        let name = validate_language_name(new_name)?;
        let lower = name.to_lowercase();
        if let Some(other) = self.language_names().iter().enumerate().position(|(i, n)| i != idx && n.to_lowercase() == lower) {
            return Err(format!("a language named '{}' already exists (index {other})", self.language_names()[other]));
        }
        let mut m = self.model()?;
        m.blocks[idx].name = name;
        if let Some(d) = new_description {
            if d.encode_utf16().count() > 255 {
                return Err("language description exceeds 255 UTF-16 code units".into());
            }
            if d.chars().any(char::is_control) {
                return Err("language description cannot contain control characters".into());
            }
            m.blocks[idx].description = d.to_owned();
        }
        self.commit_model(m)
    }

    /// Changes a language's default font (`font`, `font_type`, `font_face`, `font_size`, `font_width`,
    /// `font_style`, `font_bold`, ... as in [`Font::apply_properties`]). Entries with their own font are untouched.
    /// Returns the summary of the new font.
    pub fn set_language_default_font(&mut self, lang_query: &str, font_props: &BTreeMap<String, String>) -> Result<String, String> {
        let idx = self.find_language(lang_query)?;
        let mut m = self.model()?;
        let base = Font::from_bytes(&m.blocks[idx].font)?;
        let font = Font::apply_properties(Some(&base), font_props)?
            .ok_or("a language default font cannot be cleared (there is nothing to inherit from)")?;
        m.blocks[idx].font = font.to_bytes();
        self.commit_model(m)?;
        Ok(font.summary())
    }

    /// Appends a new language. Its entries are cloned (text, null-ness and per-entry fonts) from `copy_from`
    /// (default: language 0); string ids missing there are filled from the first language that has them, so every
    /// string id has an initial text. The language keeps `copy_from`'s locale and digit grouping, takes the next
    /// language id/number, and optionally gets a different default font. The result is verified by re-parsing.
    pub fn add_language(
        &mut self,
        name: &str,
        copy_from: Option<&str>,
        default_font_props: Option<&BTreeMap<String, String>>,
    ) -> Result<LanguageInfo, String> {
        let name = validate_language_name(name)?;
        let lower = name.to_lowercase();
        if let Some(i) = self.language_names().iter().position(|n| n.to_lowercase() == lower) {
            return Err(format!("a language named '{}' already exists (index {i})", self.language_names()[i]));
        }
        let src = match copy_from {
            Some(q) => self.find_language(q)?,
            None => 0,
        };
        let mut m = self.model()?;
        let next_id = u32_at(&m.pre, NEXT_LANG_ID_AT).ok_or_else(|| bad("header"))?;
        if m.blocks.iter().any(|b| b.head[1] == next_id) {
            return Err(format!("internal language ID {next_id} is already in use"));
        }
        if next_id == u32::MAX {
            return Err("no free language id".into());
        }
        put_u32(&mut m.pre, NEXT_LANG_ID_AT, next_id + 1);
        let used: HashSet<u32> = m.blocks.iter().map(|b| b.head[2]).collect();
        let number = (1..=0x7FFFu32).find(|k| !used.contains(k)).ok_or("no free language number")?;
        let s = &m.blocks[src];
        let font = match default_font_props {
            Some(props) => Font::apply_properties(Some(&Font::from_bytes(&s.font)?), props)?
                .ok_or("a language default font cannot be cleared (there is nothing to inherit from)")?
                .to_bytes(),
            None => s.font.clone(),
        };
        let mut entries = s.entries.clone();
        let mut have: HashSet<u32> = entries.iter().map(|e| e.id).collect();
        for other in &m.blocks {
            for e in &other.entries {
                if have.insert(e.id) {
                    entries.push(e.clone());
                }
            }
        }
        let head = [s.head[0], next_id, number, s.head[3], s.head[4]];
        m.blocks.push(ModelBlock { head, font, name, description: String::new(), entries });
        self.commit_model(m)?;
        self.list_languages().languages.pop().ok_or_else(|| "language table is empty".to_string())
    }

    /// Removes a language (never the last one). If it was the initial/active language, that setting moves to
    /// the first remaining language. Language-id counters do not decrement. Returns a summary.
    pub fn remove_language(&mut self, lang_query: &str) -> Result<String, String> {
        let idx = self.find_language(lang_query)?;
        let mut m = self.model()?;
        if m.blocks.len() <= 1 {
            return Err("cannot remove the last remaining language".into());
        }
        let gone = m.id_of(idx);
        let removed = m.blocks.remove(idx);
        let first = m.id_of(0);
        for at in [INITIAL_LANG_AT, ACTIVE_LANG_AT] {
            if u32_at(&m.pre, at) == Some(gone) {
                put_u32(&mut m.pre, at, first);
            }
        }
        self.commit_model(m)?;
        Ok(format!(
            "removed language '{}' ({} entries); {} language(s) remain",
            removed.name,
            removed.entries.len(),
            self.languages
        ))
    }

    /// Keys of the languages in exports: names, disambiguated with `#index` if a name repeats.
    fn language_keys(&self) -> Vec<String> {
        let names = self.language_names();
        let mut seen = HashSet::new();
        names
            .iter()
            .enumerate()
            .map(|(i, n)| if seen.insert(n.to_lowercase()) { (*n).to_owned() } else { format!("{n}#{i}") })
            .collect()
    }

    /// Every string id with its text in each language (keyed by language name), sorted by id
    /// (committed state; not batch-aware). Languages lacking an id (sparse entries) are absent from its row.
    pub fn export_translations(&self) -> Vec<TranslationRow> {
        let keys = self.language_keys();
        let mut rows: BTreeMap<u32, BTreeMap<String, String>> = BTreeMap::new();
        for (i, key) in keys.iter().enumerate() {
            let Some((_, _, entries, _)) = self.block_view(i) else { continue };
            for e in entries {
                rows.entry(e.id).or_default().insert(key.clone(), e.text.clone());
            }
        }
        rows.into_iter().map(|(string_id, texts)| TranslationRow { string_id, texts }).collect()
    }

    /// Updates existing string ids in the addressed languages, atomically (one batch). All language names are
    /// validated first; ids that exist nowhere are reported, not created.
    pub fn import_translations(&mut self, rows: &[TranslationImportRow]) -> Result<TranslationImportStats, String> {
        self.editable()?;
        let keys = self.language_keys();
        let mut resolved: Vec<Vec<(usize, &str)>> = Vec::with_capacity(rows.len());
        for row in rows {
            let mut cells = Vec::with_capacity(row.texts.len());
            for (lang, text) in &row.texts {
                let ql = lang.trim().to_lowercase();
                let idx = match keys.iter().position(|k| k.to_lowercase() == ql) {
                    Some(i) => i,
                    None => self.find_language(lang).map_err(|e| format!("string id {}: {e}", row.string_id))?,
                };
                cells.push((idx, text.as_str()));
            }
            resolved.push(cells);
        }
        let n = self.languages as usize;
        self.batch(|t| {
            let mut stats = TranslationImportStats::default();
            for (row, cells) in rows.iter().zip(&resolved) {
                let id = row.string_id;
                if !(0..n).any(|i| t.text_for_language(i, id).is_some()) {
                    stats.skipped_missing_ids += 1;
                    stats.missing_ids.push(id);
                    continue;
                }
                for &(idx, text) in cells {
                    match t.text_for_language(idx, id) {
                        None => stats.skipped_missing_language_cells += 1,
                        Some(cur) if cur == text => stats.unchanged += 1,
                        Some(_) => {
                            t.set_for_language(idx, id, text)?;
                            stats.updated_entries += 1;
                        }
                    }
                }
            }
            Ok(stats)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODBUS: &str = r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz";

    fn modbus() -> Option<LangTable> {
        let p = std::path::Path::new(MODBUS);
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(p).unwrap();
        Some(LangTable::parse(crate::swx::stream(&mut c, "/Targets/Target 1/Component 1/LangManager/LangManagerData").unwrap()).unwrap())
    }

    #[test]
    fn reads_the_alarm_messages_of_the_example() {
        let Some(t) = modbus() else { return };
        assert_eq!(t.entries.len(), 362);
        assert_eq!(t.languages, 1);
        assert_eq!(t.language, "Language1");
        assert_eq!(t.text(825), Some("E-Stop function is tripped."));
        assert_eq!(t.text(2), Some("Motor 1"));
    }

    #[test]
    fn adds_changes_and_removes_texts() {
        let Some(mut t) = modbus() else { return };
        let before = t.b.clone();
        let id = t.add("Nueva alarma ñ").unwrap();
        assert_eq!(id, 996);
        assert_eq!(t.text(id), Some("Nueva alarma ñ"));
        t.set(id, "Otra").unwrap();
        t.set(825, "Paro").unwrap();
        assert_eq!(t.text(id), Some("Otra"));
        assert_eq!(t.text(825), Some("Paro"));
        assert_eq!(t.text(826), Some("E-Stop module not able to start."));
        t.set(825, "E-Stop function is tripped.").unwrap();
        t.remove(id).unwrap();
        assert_eq!(t.entries.len(), 362);
        // Only the counter changes.
        let mut want = before;
        put_u32(&mut want, NEXT_ID_AT, 997);
        assert_eq!(t.b, want);
        // A text entry with its own font preserves that font.
        let with_font = t.entries.iter().find(|e| t.b[e.text_end] == 1).unwrap().clone();
        let font = t.b[with_font.text_end..with_font.end].to_vec();
        t.set(with_font.id, "x").unwrap();
        let e = t.entries.iter().find(|e| e.id == with_font.id).unwrap();
        assert_eq!(t.b[e.text_end..e.end], font[..]);
        // Re-parsing the buffer from scratch verifies that incremental offsets match exactly.
        let reparsed = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(reparsed.entries.len(), t.entries.len());
        assert_eq!(reparsed.text(with_font.id), Some("x"));

        // add_with_font and clone_entry preserve CLanguageFont (flag=1).
        let id_f = t.add_with_font("ConFuente", Some(&font[1..])).unwrap();
        let ef = t.entries.iter().find(|e| e.id == id_f).unwrap().clone();
        assert_eq!(t.b[ef.text_end..ef.end], font[..]);
        let id_c = t.clone_entry(id_f).unwrap();
        let ec = t.entries.iter().find(|e| e.id == id_c).unwrap().clone();
        assert_eq!(ec.text, "ConFuente");
        assert_eq!(t.b[ec.text_end..ec.end], font[..]);
        let reparsed2 = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(reparsed2.text(id_c), Some("ConFuente"));
    }

    /// Transactional batch: many inserts/updates/deletes in a single O(N) pass + rollback on error.
    #[test]
    fn batch_edits_and_rollback() {
        let Some(mut t) = modbus() else { return };
        let snapshot = t.b.clone();
        // Rollback when the closure fails.
        let err = t.batch(|tb| {
            tb.add("Temporal")?;
            tb.set(825, "Cambio descartado")?;
            Err::<(), String>("forced failure".into())
        });
        assert!(err.is_err());
        assert_eq!(t.b, snapshot);
        assert_eq!(t.text(825), Some("E-Stop function is tripped."));

        // Batch with 200 additions, updates, and removals.
        let ids = t
            .batch(|tb| {
                let mut ids = Vec::new();
                for i in 0..200 {
                    ids.push(tb.add(&format!("Alarma lote #{i}"))?);
                }
                tb.set(ids[50], "Modificada 50")?;
                tb.remove(ids[10])?;
                tb.set(825, "Paro modificado")?;
                Ok(ids)
            })
            .unwrap();
        let reparsed = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(reparsed.entries.len(), 362 + 199);
        assert_eq!(reparsed.text(ids[50]), Some("Modificada 50"));
        assert!(!reparsed.has(ids[10]));
        assert_eq!(reparsed.text(ids[199]), Some("Alarma lote #199"));
        assert_eq!(reparsed.text(825), Some("Paro modificado"));
    }

    /// Synthetic 2-language project: consistent reading and editing across all blocks.
    #[test]
    fn multi_language_round_trip() {
        let mut header = vec![0u8; FONT_AT];
        put_u32(&mut header, 0, 4);
        put_u32(&mut header, 8, 2); // 2 languages
        put_u32(&mut header, 12, 1);
        put_u32(&mut header, 16, 2);
        put_u32(&mut header, NEXT_ID_AT, 10);

        let font = || {
            let mut f = 4u32.to_le_bytes().to_vec();
            f.extend([0u8; 16]);
            f.extend(bstr_bytes("Arial"));
            f.extend([0u8; 21]);
            f
        };
        let mut b = header;
        for (lang, text) in [("English", "Start"), ("Spanish", "Inicio")] {
            b.extend(font());
            b.extend(bstr_bytes(lang));
            b.extend(BEFORE_COUNT);
            b.extend(1u32.to_le_bytes());
            encode_entry(1, text, &[0], &mut b);
        }
        b.extend([0xAA, 0xBB, 0xCC, 0xDD]); // tail

        let mut t = LangTable::parse(b).unwrap();
        assert_eq!(t.language_names(), vec!["English", "Spanish"]);
        assert_eq!(t.text_for_language(0, 1), Some("Start"));
        assert_eq!(t.text_for_language(1, 1), Some("Inicio"));

        let id = t.add_localized(&["Pump fault", "Falla bomba"]).unwrap();
        assert_eq!(id, 10);
        t.set_for_language(1, 1, "Arranque").unwrap();
        let id2 = t.batch(|tb| tb.add("Common")).unwrap();
        assert_eq!(id2, 11);
        t.remove(1).unwrap();

        let again = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(again.languages, 2);
        assert_eq!(again.language_names(), vec!["English", "Spanish"]);
        assert!(!again.has(1));
        assert_eq!(again.text_for_language(0, id), Some("Pump fault"));
        assert_eq!(again.text_for_language(1, id), Some("Falla bomba"));
        assert_eq!(again.text_for_language(0, id2), Some("Common"));
        assert_eq!(again.text_for_language(1, id2), Some("Common"));
        assert!(again.b.ends_with(&[0xAA, 0xBB, 0xCC, 0xDD]));
    }

    /// Multi-language `clone_entry` preserves distinct per-language texts, distinct per-entry fonts,
    /// null BSTRs, and sparse entries in both non-batch and batch modes without mutating originals.
    #[test]
    fn multi_language_clone_entry_preserves_fonts_nulls_sparse_and_isolation() {
        let mut header = vec![0u8; FONT_AT];
        put_u32(&mut header, 0, 4);
        put_u32(&mut header, 8, 2); // 2 languages
        put_u32(&mut header, 12, 1);
        put_u32(&mut header, 16, 2);
        put_u32(&mut header, NEXT_ID_AT, 20);

        let make_font = |face: &str| {
            let mut f = 4u32.to_le_bytes().to_vec();
            f.extend([0u8; 16]);
            f.extend(bstr_bytes(face));
            f.extend([0u8; 21]);
            f
        };
        let font_en = make_font("Arial");
        let font_es = make_font("Verdana");
        let mut tail_en = vec![1u8];
        tail_en.extend_from_slice(&font_en);
        let mut tail_es = vec![1u8];
        tail_es.extend_from_slice(&font_es);

        let mut b = header;
        // Language 0: English (entries 1 and 2; entry 3 absent -> sparse)
        b.extend(make_font("Arial"));
        b.extend(bstr_bytes("English"));
        b.extend(BEFORE_COUNT);
        b.extend(2u32.to_le_bytes());
        encode_entry_opt(1, "SET 3 Title", false, &tail_en, &mut b);
        encode_entry_opt(2, "", true, &tail_en, &mut b);
        // Language 1: Spanish (entries 1, 2, and sparse entry 3)
        b.extend(make_font("Verdana"));
        b.extend(bstr_bytes("Spanish"));
        b.extend(BEFORE_COUNT);
        b.extend(3u32.to_le_bytes());
        encode_entry_opt(1, "Título SET 3", false, &tail_es, &mut b);
        encode_entry_opt(2, "", true, &tail_es, &mut b);
        encode_entry_opt(3, "Solo Español", false, &[0], &mut b);
        b.extend([0xDE, 0xAD]);

        let mut t = LangTable::parse(b).unwrap();
        assert!(t.has(1) && t.has(2) && t.has(3));

        // 1. Non-batch clone preserves distinct per-language fonts & texts + null BSTR + sparse entry.
        let c1 = t.clone_entry(1).unwrap();
        let c2 = t.clone_entry(2).unwrap();
        let c3 = t.clone_entry(3).unwrap();
        assert_ne!(c1, 1);
        assert_ne!(c2, 2);
        assert_ne!(c3, 3);

        // Edit cloned entries and verify originals are untouched.
        t.set_for_language(0, c1, "SET 5 Title").unwrap();
        t.set_for_language(1, c1, "Título SET 5").unwrap();
        t.set(c3, "Solo Español Editado").unwrap();
        assert_eq!(t.text_for_language(0, 1), Some("SET 3 Title"));
        assert_eq!(t.text_for_language(1, 1), Some("Título SET 3"));
        assert_eq!(t.text_for_language(1, 3), Some("Solo Español"));

        // 2. Batch clone + remove cloned entry; originals remain untouched.
        let (b1, b2, b3) = t
            .batch(|tb| {
                let b1 = tb.clone_entry(1)?;
                let b2 = tb.clone_entry(2)?;
                let b3 = tb.clone_entry(3)?;
                tb.set_for_language(1, b1, "Batch SET 5")?;
                tb.remove(c3)?;
                Ok((b1, b2, b3))
            })
            .unwrap();

        let reparsed = LangTable::parse(t.b.clone()).unwrap();
        // Verify distinct per-language fonts survived on BOTH non-batch (c1) and batch (b1) clones.
        for id in [1, c1, b1] {
            let e0 = reparsed.entries.iter().find(|e| e.id == id).unwrap();
            assert_eq!(&reparsed.b[e0.text_end..e0.end], tail_en.as_slice());
            let e1 = reparsed.extra_languages[0].entries.iter().find(|e| e.id == id).unwrap();
            assert_eq!(&reparsed.b[e1.text_end..e1.end], tail_es.as_slice());
        }
        // Verify null BSTR survived on cloned entries c2 and b2.
        for id in [2, c2, b2] {
            let e0 = reparsed.entries.iter().find(|e| e.id == id).unwrap();
            assert!(e0.text_null);
            assert_eq!(e0.text_end - e0.text_at, 4);
            let e1 = reparsed.extra_languages[0].entries.iter().find(|e| e.id == id).unwrap();
            assert!(e1.text_null);
            assert_eq!(e1.text_end - e1.text_at, 4);
        }
        // Verify sparse entry b3 exists only in Spanish, and original 3 survived c3 removal.
        assert_eq!(reparsed.text_for_language(0, b3), None);
        assert_eq!(reparsed.text_for_language(1, b3), Some("Solo Español"));
        assert!(!reparsed.has(c3));
        assert_eq!(reparsed.text_for_language(1, 3), Some("Solo Español"));
        // Originals untouched across all edits.
        assert_eq!(reparsed.text_for_language(0, 1), Some("SET 3 Title"));
        assert_eq!(reparsed.text_for_language(1, 1), Some("Título SET 3"));
        assert_eq!(reparsed.text_for_language(0, c1), Some("SET 5 Title"));
        assert_eq!(reparsed.text_for_language(1, c1), Some("Título SET 5"));
        assert_eq!(reparsed.text_for_language(1, b1), Some("Batch SET 5"));
        assert!(reparsed.b.ends_with(&[0xDE, 0xAD]));
    }

    // ---------------------------------------------------------------------------------------------------
    // Language management and translation export/import
    // ---------------------------------------------------------------------------------------------------

    fn corpus_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus")
    }

    /// Loads target 0's text table of a `.vdz`, or `None` if the file is not on this machine.
    fn load_vdz(p: &std::path::Path) -> Option<LangTable> {
        if !p.is_file() {
            return None;
        }
        let mut c = crate::swx::open_vdz(p).ok()?;
        load(&mut c, 0)?.1.ok()
    }

    /// Text tables of the corpus files present on this machine.
    fn corpus_tables() -> Vec<(String, LangTable)> {
        let paths = [
            corpus_dir().join("McpAlarmas.vdz"),
            corpus_dir().join("McpCarpetas.vdz"),
            corpus_dir().join("McpDosTargets.vdz"),
            std::path::PathBuf::from(MODBUS),
            std::path::PathBuf::from(r"tests/fixtures/SAMPLE_LAB1_A.vdz"),
        ];
        paths.into_iter().filter_map(|p| Some((p.display().to_string(), load_vdz(&p)?))).collect()
    }

    fn props(kv: &[(&str, &str)]) -> BTreeMap<String, String> {
        kv.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    /// Real-layout synthetic table (per-language heads, count at 0x18) with two languages and a tail.
    fn real_fixture() -> LangTable {
        let mut b = vec![0u8; FIRST_HEAD_AT];
        put_u32(&mut b, 0, 4);
        put_u32(&mut b, 4, 5); // initial system language
        put_u32(&mut b, ACTIVE_LANG_AT, 7); // active language id
        put_u32(&mut b, INITIAL_LANG_AT, 9); // initial language id
        put_u32(&mut b, NEXT_LANG_ID_AT, 10);
        put_u32(&mut b, NEXT_ID_AT, 50);
        put_u32(&mut b, LANG_COUNT_AT, 2);
        let font = |face: &str| {
            let mut f = 4u32.to_le_bytes().to_vec();
            f.extend([0u8; 16]);
            f.extend(bstr_bytes(face));
            f.extend([0u8; 21]);
            f
        };
        for (id, number, name, desc, face, rows) in [
            (7u32, 1u32, "English", "", "Arial", &[(1u32, "Start"), (2, "Stop"), (3, "Only EN")][..]),
            (9, 2, "Español", "Idioma base", "Verdana", &[(1, "Inicio"), (2, "Paro")][..]),
        ] {
            for h in [3, id, number, 5, 2] {
                b.extend(u32::to_le_bytes(h));
            }
            b.extend(font(face));
            b.extend(bstr_bytes(name));
            b.extend(bstr_bytes(desc));
            b.extend((rows.len() as u32).to_le_bytes());
            for &(i, t) in rows {
                encode_entry(i, t, &[0], &mut b);
            }
        }
        b.extend([1, 0, 0, 0, 5, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9]); // tail
        LangTable::parse(b).unwrap()
    }

    /// Re-parses `t.b` from scratch and checks it equals the in-memory view.
    fn assert_reparses(t: &LangTable) -> LangTable {
        let again = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(again.languages, t.languages);
        assert_eq!(again.language_names(), t.language_names());
        assert_eq!(again.list_languages(), t.list_languages());
        again
    }

    #[test]
    fn editor_language_constraints_and_stale_header() {
        let mut t = real_fixture();
        let start = t.b.clone();
        for name in ["8English", "_EN", "English A", "A.B", &"a".repeat(33)] {
            assert!(t.add_language(name, None, None).is_err());
            assert!(t.rename_language("0", name, None).is_err());
        }
        assert!(t.rename_language("0", "Lang", Some(&"x".repeat(256))).is_err());
        assert_eq!(t.b, start);
        t.rename_language("0", "English_UK2", Some(&"x".repeat(255))).unwrap();
        t.add_language(&"a".repeat(32), None, None).unwrap();
        let mut issues = vec![];
        t.check_languages(|_, m| issues.push(m));
        assert!(issues.is_empty(), "{issues:?}");
        let pos = t.head_pos(1).unwrap();
        put_u32(&mut t.b, pos + 8, 1);
        put_u32(&mut t.b, INITIAL_LANG_AT, 999);
        put_u32(&mut t.b, NEXT_LANG_ID_AT, 7);
        t.check_languages(|_, m| issues.push(m));
        assert_eq!(issues.len(), 2);
        assert!(t.add_language("Test", None, None).is_err());
    }

    #[test]
    fn real_header_fields_and_inventory() {
        let t = real_fixture();
        assert_eq!(t.languages, 2);
        assert_eq!(t.language_names(), vec!["English", "Español"]);
        let info = t.list_languages();
        assert_eq!(info.total_string_ids, 3);
        assert_eq!((info.initial_language_index, info.active_language_index), (1, 0));
        let l = &info.languages;
        assert_eq!((l[0].language_id, l[0].number, l[0].locale), (Some(7), Some(1), Some(5)));
        assert_eq!((l[1].language_id, l[1].description.as_str()), (Some(9), "Idioma base"));
        assert_eq!((l[0].entry_count, l[1].entry_count), (3, 2));
        assert!(l[0].is_active && !l[0].is_initial && l[1].is_initial && !l[1].is_active);
        assert_eq!(l[0].default_font, "GP/GPFontSansSerif 0x0 Normal");
        assert_eq!(l[1].default_font, "GP/GPFontSansSerif 0x0 Normal");
        // Unmodified model re-serializes byte for byte.
        assert_eq!(t.model().unwrap().serialize(), t.b);
    }

    #[test]
    fn set_initial_and_active_by_index_and_name() {
        let mut t = real_fixture();
        assert_eq!(t.set_initial_language("english").unwrap(), "English");
        assert_eq!(t.set_active_language("1").unwrap(), "Español");
        assert_eq!(u32_at(&t.b, INITIAL_LANG_AT), Some(7));
        assert_eq!(u32_at(&t.b, ACTIVE_LANG_AT), Some(9));
        let info = t.list_languages();
        assert_eq!((info.initial_language_index, info.active_language_index), (0, 1));
        assert_reparses(&t);
        assert!(t.set_active_language("French").is_err());
        assert!(t.set_initial_language("5").is_err());
    }

    #[test]
    fn synthetic_add_remove_rename_font_round_trip() {
        let mut t = real_fixture();
        let original = t.b.clone();
        let tail = [1u8, 0, 0, 0, 5, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        // add: clone from language 1 (Español) and fill the sparse id 3 from English.
        let info = t.add_language("Français", Some("Español"), None).unwrap();
        assert_eq!((info.index, info.language_id, info.number, info.entry_count), (2, Some(10), Some(3), 3));
        assert_eq!(t.languages, 3);
        assert_eq!(u32_at(&t.b, NEXT_LANG_ID_AT), Some(11));
        assert_eq!(t.text_for_language(2, 1), Some("Inicio"));
        assert_eq!(t.text_for_language(2, 3), Some("Only EN"));
        assert!(t.b.ends_with(&tail));
        assert_reparses(&t);
        // duplicates are rejected, case-insensitively
        assert!(t.add_language("FRANÇAIS", None, None).is_err());
        assert!(t.add_language("   ", None, None).is_err());
        // rename + description
        t.rename_language("2", "French", Some("Langue")).unwrap();
        assert_eq!(t.language_names(), vec!["English", "Español", "French"]);
        assert_eq!(t.list_languages().languages[2].description, "Langue");
        assert!(t.rename_language("French", "english", None).is_err());
        assert_reparses(&t);
        // default font change on a middle language
        let s = t.set_language_default_font("Español", &props(&[("font_type", "TrueType"), ("font_face", "Tahoma"), ("font_size", "16"), ("font_bold", "true")])).unwrap();
        assert_eq!(s, "TrueType/Tahoma 16 Bold");
        assert_eq!(t.list_languages().languages[1].default_font, s);
        assert_eq!(t.list_languages().languages[0].default_font, "GP/GPFontSansSerif 0x0 Normal");
        assert!(t.set_language_default_font("English", &props(&[("font", "inherit")])).is_err());
        assert!(t.set_language_default_font("English", &props(&[("bogus", "1")])).is_err());
        assert_reparses(&t);
        // remove the initial language: initial moves to the first remaining language, counters do not decrement
        let msg = t.remove_language("Español").unwrap();
        assert!(msg.contains("Español") && msg.contains("2 language"), "{msg}");
        assert_eq!(t.language_names(), vec!["English", "French"]);
        assert_eq!(u32_at(&t.b, INITIAL_LANG_AT), Some(7));
        assert_eq!(u32_at(&t.b, NEXT_LANG_ID_AT), Some(11));
        let info = assert_reparses(&t).list_languages();
        assert_eq!((info.initial_language_index, info.active_language_index), (0, 0));
        // remove down to the last one, which is refused
        t.remove_language("French").unwrap();
        assert!(t.remove_language("English").is_err());
        assert_eq!(t.languages, 1);
        // The result differs from the original only in the removed Español block, the header ids and the counter.
        let mut want = original;
        let en_end = t.entries_end;
        assert!(t.b.ends_with(&tail));
        assert_eq!(&t.b[FIRST_HEAD_AT..en_end], &want[FIRST_HEAD_AT..en_end]);
        put_u32(&mut want, LANG_COUNT_AT, 1);
        put_u32(&mut want, NEXT_LANG_ID_AT, 11);
        put_u32(&mut want, INITIAL_LANG_AT, 7);
        assert_eq!(&t.b[..FIRST_HEAD_AT], &want[..FIRST_HEAD_AT]);
        // Removing the first language of a multi-language table works too.
        let mut t2 = real_fixture();
        t2.remove_language("0").unwrap();
        assert_eq!(t2.language_names(), vec!["Español"]);
        assert_eq!(t2.text(1), Some("Inicio"));
        assert_eq!(u32_at(&t2.b, ACTIVE_LANG_AT), Some(9));
        assert_reparses(&t2);
    }

    #[test]
    fn synthetic_translation_export_import() {
        let mut t = real_fixture();
        let rows = t.export_translations();
        assert_eq!(rows.iter().map(|r| r.string_id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(rows[0].texts, props(&[("English", "Start"), ("Español", "Inicio")]));
        assert_eq!(rows[2].texts, props(&[("English", "Only EN")])); // sparse: no Español text
        let imp = |id: u32, kv: &[(&str, &str)]| TranslationImportRow { string_id: id, texts: props(kv) };
        let stats = t
            .import_translations(&[
                imp(1, &[("english", "Begin"), ("Español", "Inicio")]),
                imp(2, &[("1", "Parada")]),
                imp(3, &[("Español", "Solo EN"), ("English", "Only EN")]),
                imp(99, &[("English", "ghost")]),
            ])
            .unwrap();
        assert_eq!(
            stats,
            TranslationImportStats {
                updated_entries: 2,
                skipped_missing_ids: 1,
                missing_ids: vec![99],
                skipped_missing_language_cells: 1,
                unchanged: 2
            }
        );
        let again = assert_reparses(&t);
        assert_eq!(again.text_for_language(0, 1), Some("Begin"));
        assert_eq!(again.text_for_language(1, 2), Some("Parada"));
        assert_eq!(again.text_for_language(1, 3), None);
        assert!(again.b.ends_with(&[5, 6, 7, 8, 9]));
        // Unknown language: nothing is written.
        let snapshot = t.b.clone();
        let err = t.import_translations(&[imp(1, &[("English", "X")]), imp(2, &[("Klingon", "Y")])]).unwrap_err();
        assert!(err.contains("Klingon"), "{err}");
        assert_eq!(t.b, snapshot);
        // Round trip: export → import is a no-op.
        let exported = t.export_translations();
        let back: Vec<TranslationImportRow> =
            exported.into_iter().map(|r| TranslationImportRow { string_id: r.string_id, texts: r.texts }).collect();
        let stats = t.import_translations(&back).unwrap();
        assert_eq!((stats.updated_entries, stats.skipped_missing_ids), (0, 0));
        assert_eq!(t.b, snapshot);
    }

    #[test]
    fn legacy_layout_is_read_only_for_language_management() {
        // The 2-language legacy fixture (count at 0x08, no heads) still parses and lists...
        let mut header = vec![0u8; FONT_AT];
        put_u32(&mut header, 0, 4);
        put_u32(&mut header, 8, 2);
        put_u32(&mut header, NEXT_ID_AT, 10);
        let font = || {
            let mut f = 4u32.to_le_bytes().to_vec();
            f.extend([0u8; 16]);
            f.extend(bstr_bytes("Arial"));
            f.extend([0u8; 21]);
            f
        };
        let mut b = header;
        for (lang, text) in [("English", "Start"), ("Spanish", "Inicio")] {
            b.extend(font());
            b.extend(bstr_bytes(lang));
            b.extend(BEFORE_COUNT);
            b.extend(1u32.to_le_bytes());
            encode_entry(1, text, &[0], &mut b);
        }
        let mut t = LangTable::parse(b).unwrap();
        let info = t.list_languages();
        assert_eq!(info.languages.len(), 2);
        assert_eq!(info.languages[0].language_id, None);
        assert_eq!(t.export_translations().len(), 1);
        // ...and batch import still works, but structural edits are refused.
        let stats = t
            .import_translations(&[TranslationImportRow { string_id: 1, texts: props(&[("Spanish", "Arranque")]) }])
            .unwrap();
        assert_eq!(stats.updated_entries, 1);
        assert_eq!(t.text_for_language(1, 1), Some("Arranque"));
        assert!(t.add_language("French", None, None).is_err());
        assert!(t.remove_language("Spanish").is_err());
        assert!(t.set_active_language("Spanish").is_err());
        assert!(t.rename_language("Spanish", "Español", None).is_err());
    }

    /// Header fields confirmed on every corpus file: single language, active = initial = id 1, counters sane.
    #[test]
    fn corpus_headers_and_identity_round_trip() {
        for (name, t) in corpus_tables() {
            assert!(t.real_layout(), "{name}");
            assert_eq!(t.languages, 1, "{name}");
            assert_eq!(u32_at(&t.b, LANG_COUNT_AT), Some(1), "{name}");
            let info = t.list_languages();
            assert_eq!(info.languages.len(), 1, "{name}");
            assert_eq!(info.languages[0].language_id, Some(1), "{name}");
            assert!(info.languages[0].is_initial && info.languages[0].is_active, "{name}");
            assert_eq!(info.total_string_ids, t.entries.len(), "{name}");
            assert!(!info.languages[0].default_font.is_empty(), "{name}");
            assert_eq!(u32_at(&t.b, NEXT_LANG_ID_AT), Some(2), "{name}");
            // Rebuilding the table through the model reproduces the stream byte for byte.
            assert_eq!(t.model().unwrap().serialize(), t.b, "{name}");
            // Language default font survives from_bytes → to_bytes unchanged.
            let f = t.language_font(0).unwrap();
            assert_eq!(Font::from_bytes(&f).unwrap().to_bytes(), f, "{name}");
        }
    }

    #[test]
    fn corpus_add_remove_language_round_trip() {
        for (name, mut t) in corpus_tables() {
            let original = t.b.clone();
            let ids: Vec<u32> = t.entries.iter().map(|e| e.id).collect();
            let first_name = t.language.clone();
            let info = t.add_language("English", None, None).unwrap();
            assert_eq!((info.index, info.language_id, info.number), (1, Some(2), Some(2)), "{name}");
            assert_eq!(info.entry_count, ids.len(), "{name}");
            assert_eq!(t.languages, 2, "{name}");
            let again = assert_reparses(&t);
            assert_eq!(u32_at(&again.b, LANG_COUNT_AT), Some(2), "{name}");
            // The first language is untouched and every id has the same initial text in the clone.
            for e in &t.entries {
                assert_eq!(again.text_for_language(1, e.id), Some(e.text.as_str()), "{name} id {}", e.id);
            }
            assert_eq!(again.language, first_name, "{name}");
            // Per-entry fonts were cloned verbatim.
            for e in t.entries.iter().filter(|e| t.b[e.text_end] == 1).take(20) {
                assert_eq!(again.font_of_for_language(1, e.id), t.font_of(e.id), "{name} id {}", e.id);
            }
            // Edits through the existing API keep working on the new language, and a text added now exists in both.
            let id = t.add("new alarm").unwrap();
            t.set_for_language(1, id, "nueva alarma").unwrap();
            assert_eq!(assert_reparses(&t).text_for_language(1, id), Some("nueva alarma"));
            t.remove(id).unwrap();
            // Removing the language restores the original bytes (counters never decrement).
            let msg = t.remove_language("english").unwrap();
            assert!(msg.contains("1 language"), "{name}: {msg}");
            let mut want = original;
            put_u32(&mut want, NEXT_LANG_ID_AT, 3);
            put_u32(&mut want, NEXT_ID_AT, id + 1);
            assert_eq!(t.b, want, "{name}");
            assert!(t.remove_language("0").is_err(), "{name}");
        }
    }

    #[test]
    fn corpus_default_font_and_initial_active_switch() {
        for (name, mut t) in corpus_tables() {
            let before = t.list_languages().languages[0].default_font.clone();
            let entries_before: Vec<(u32, String)> = t.entries.iter().map(|e| (e.id, e.text.clone())).collect();
            let fonts_before: Vec<Option<Vec<u8>>> = t.entries.iter().map(|e| t.font_of(e.id)).collect();
            let s = t
                .set_language_default_font("0", &props(&[("font_type", "TrueType"), ("font_face", "Segoe UI"), ("font_size", "18"), ("bold", "yes")]))
                .unwrap();
            assert_eq!(s, "TrueType/Segoe UI 18 Bold", "{name}");
            assert_ne!(before, s, "{name}");
            let again = assert_reparses(&t);
            assert_eq!(again.list_languages().languages[0].default_font, s, "{name}");
            assert_eq!(again.entries.iter().map(|e| (e.id, e.text.clone())).collect::<Vec<_>>(), entries_before, "{name}");
            assert_eq!(again.entries.iter().map(|e| again.font_of(e.id)).collect::<Vec<_>>(), fonts_before, "{name}");
            // Changing the font of a freshly added language leaves language 0 alone.
            t.add_language("Deutsch", Some("0"), Some(&props(&[("font_face", "8x13"), ("font_bold", "true")]))).unwrap();
            let info = assert_reparses(&t).list_languages();
            assert_eq!(info.languages[0].default_font, s, "{name}");
            assert_eq!(info.languages[1].default_font, "GP/GPFontModern8x13 8x13 Bold", "{name}");
            // Initial/active switch.
            assert_eq!(t.set_initial_language("deutsch").unwrap(), "Deutsch", "{name}");
            let info = assert_reparses(&t).list_languages();
            assert_eq!((info.initial_language_index, info.active_language_index), (1, 0), "{name}");
            assert_eq!(t.set_active_language("1").unwrap(), "Deutsch", "{name}");
            t.set_initial_language("0").unwrap();
            let info = assert_reparses(&t).list_languages();
            assert_eq!((info.initial_language_index, info.active_language_index), (0, 1), "{name}");
            // Removing the active language moves "active" back to the first language.
            t.remove_language("Deutsch").unwrap();
            let info = assert_reparses(&t).list_languages();
            assert_eq!((info.initial_language_index, info.active_language_index), (0, 0), "{name}");
        }
    }

    #[test]
    fn corpus_batch_export_import() {
        for (name, mut t) in corpus_tables() {
            let n = t.entries.len();
            let rows = t.export_translations();
            assert_eq!(rows.len(), n, "{name}");
            assert!(rows.windows(2).all(|w| w[0].string_id < w[1].string_id), "{name}");
            let key = t.language.clone();
            t.add_language("English", None, None).unwrap();
            let rows = t.export_translations();
            assert!(rows.iter().all(|r| r.texts.len() == 2 && r.texts[&key] == r.texts["English"]), "{name}");
            // Translate every text of the new language in one batch (plus a missing id and an unchanged cell).
            let mut import: Vec<TranslationImportRow> = rows
                .iter()
                .map(|r| TranslationImportRow { string_id: r.string_id, texts: props(&[("English", &format!("[EN] {}", r.texts["English"]))]) })
                .collect();
            import.push(TranslationImportRow { string_id: u32::MAX - 1, texts: props(&[("English", "ghost")]) });
            import[0].texts.insert(key.clone(), rows[0].texts[&key].clone());
            let first_fonts: Vec<Option<Vec<u8>>> = t.entries.iter().map(|e| t.font_of_for_language(1, e.id)).collect();
            let stats = t.import_translations(&import).unwrap();
            assert_eq!(stats.updated_entries, n, "{name}");
            assert_eq!((stats.skipped_missing_ids, stats.missing_ids.clone()), (1, vec![u32::MAX - 1]), "{name}");
            assert_eq!(stats.unchanged, 1, "{name}");
            let again = assert_reparses(&t);
            for r in &rows {
                assert_eq!(again.text_for_language(0, r.string_id), Some(r.texts[&key].as_str()), "{name}");
                assert_eq!(again.text_for_language(1, r.string_id).map(str::to_owned), Some(format!("[EN] {}", r.texts["English"])), "{name}");
            }
            // Fonts of the translated entries are preserved and the clone's header stays valid.
            let fonts_after: Vec<Option<Vec<u8>>> = again.entries.iter().map(|e| again.font_of_for_language(1, e.id)).collect();
            assert_eq!(first_fonts, fonts_after, "{name}");
            assert_eq!(again.list_languages().languages[1].entry_count, n, "{name}");
            // Importing the same rows again changes nothing.
            let snapshot = t.b.clone();
            let stats = t.import_translations(&import).unwrap();
            assert_eq!((stats.updated_entries, stats.unchanged), (0, n + 1), "{name}");
            assert_eq!(t.b, snapshot, "{name}");
        }
    }
}
