//! Target text table (`<target>/…/LangManager/LangManagerData`), read and written without Vijeo.
//!
//! Stores panel texts and variable alarm messages (property 0x0B on each variable holds its text id).
//! Format observed in 6.3 (Machine Expert Basic examples, real projects, and one created with
//! Import Variables):
//!
//! ```text
//! u32 4 | u32 ? | u32 language count (1) | u32 1 | u32 2 | u32 next text id | 6 × u32 |
//! CLanguageFont (language font) | BSTR language name | u32 2 | u16 0 | u32 n |
//! n × (u32 id | CLanguageString: u32 2 | BSTR text | u8 has font | [CLanguageFont]) | tail
//! ```
//!
//! BSTR = `u32 byte count including NUL | UTF-16 + NUL` (`u32 0` = empty text). CLanguageFont v4 = `u32 4 | u32 type | u32
//! style | i32 height | i32 width | BSTR face | i32 GP height | i32 GP width | u32 GP face | u8 charset | i32 AGFA size |
//! u32 AGFA face` (`objetos/formas.md`). Entries are unordered (serialized from a map); alarm messages created
//! by Vijeo have no per-entry font and take a new id from the header counter.

use std::collections::HashMap;

/// Offset of the next text id in the header.
const NEXT_ID_AT: usize = 0x14;
/// Offset of the language font in the header.
const FONT_AT: usize = 0x30;
/// Bytes between the language name and the text count.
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
    pub start: usize,
    pub language: String,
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
    /// Fixed header of the language block (from `start` to `count_at`, including language font, name, and `BEFORE_COUNT`).
    prefix: Vec<u8>,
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

pub struct LangTable {
    pub b: Vec<u8>,
    pub languages: u32,
    pub language: String,
    count_at: usize,
    pub entries: Vec<Entry>,
    entries_end: usize,
    /// `id → index in entries` map for O(1) lookups in the primary language.
    id_index: HashMap<u32, usize>,
    /// Additional language blocks (`1..languages`) when their format matches the primary block.
    pub extra_languages: Vec<LanguageBlock>,
    batch_depth: usize,
    batch_state: Option<BatchState>,
}

fn bad(what: &str) -> String {
    format!("LangManagerData: unrecognized {what}; texts cannot be read or edited without Vijeo")
}

/// Parses a language block (`CLanguageFont | BSTR name | BEFORE_COUNT | u32 n | n × Entry`) starting at `start`.
fn parse_block(b: &[u8], start: usize) -> Result<LanguageBlock, String> {
    let q = font_end(b, start).ok_or_else(|| bad("language font"))?;
    let (language, q) = bstr(b, q).ok_or_else(|| bad("language name"))?;
    if b.get(q..q + 6) != Some(&BEFORE_COUNT[..]) {
        return Err(bad("text list header"));
    }
    let count_at = q + 6;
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
    Ok(LanguageBlock { start, language, count_at, entries, entries_end: p, id_index })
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
    pub fn parse(b: Vec<u8>) -> Result<Self, String> {
        if u32_at(&b, 0) != Some(4) {
            return Err(bad("version"));
        }
        let languages = u32_at(&b, 8).ok_or_else(|| bad("header"))?;
        let first = parse_block(&b, FONT_AT)?;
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
                match parse_block(&b, cursor) {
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
            count_at: first.count_at,
            entries: first.entries,
            entries_end: first.entries_end,
            id_index: first.id_index,
            extra_languages,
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
            let make_block = |b: &[u8], start: usize, count_at: usize, entries: &[Entry]| {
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
                BatchBlock { prefix, live_count: entries.len(), entries: be, id_index: idx }
            };
            blocks.push(make_block(&self.b, FONT_AT, self.count_at, &self.entries));
            for extra in &self.extra_languages {
                blocks.push(make_block(&self.b, extra.start, extra.count_at, &extra.entries));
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
                let language = self.extra_languages[bi - 1].language.clone();
                new_extras.push(LanguageBlock { start, language, count_at, entries, entries_end, id_index });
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
            let end = font_end(&blk.prefix, 0)?;
            return Some(blk.prefix[..end].to_vec());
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
}
