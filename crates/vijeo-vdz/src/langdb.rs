//! Tabla de textos de un target (`<target>/…/LangManager/LangManagerData`), leída y escrita sin Vijeo.
//!
//! Ahí están los textos de las pantallas y los mensajes de alarma de las variables (la propiedad 0x0B de cada variable
//! es el id de su texto). Formato visto en 6.3 (ejemplos de Machine Expert Basic, proyectos reales y uno hecho con
//! Import Variables):
//!
//! ```text
//! u32 4 | u32 ? | u32 nº de idiomas (1) | u32 1 | u32 2 | u32 siguiente id de texto | 6 × u32 |
//! CLanguageFont (fuente del idioma) | BSTR nombre del idioma | u32 2 | u16 0 | u32 n |
//! n × (u32 id | CLanguageString: u32 2 | BSTR texto | u8 hay fuente | [CLanguageFont]) | cola
//! ```
//!
//! BSTR = `u32 bytes con el NUL | UTF-16 + NUL` (`u32 0` = sin texto). CLanguageFont v4 = `u32 4 | u32 tipo | u32
//! estilo | i32 alto | i32 ancho | BSTR cara | i32 alto GP | i32 ancho GP | u32 cara GP | u8 charset | i32 tamaño AGFA |
//! u32 cara AGFA` (`objetos/formas.md`). Las entradas no van ordenadas (salen de un mapa); los mensajes de alarma que
//! crea Vijeo van sin fuente propia y con un id nuevo del contador de la cabecera.

use std::collections::HashMap;

/// Posición del siguiente id de texto en la cabecera.
const NEXT_ID_AT: usize = 0x14;
/// Posición de la fuente del idioma en la cabecera.
const FONT_AT: usize = 0x30;
/// Bytes entre el nombre del idioma y el número de textos.
const BEFORE_COUNT: [u8; 6] = [2, 0, 0, 0, 0, 0];

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn put_u32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

/// BSTR en `i`: (texto, fin).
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

/// Fin de una CLanguageFont v4 que empieza en `i`.
fn font_end(b: &[u8], i: usize) -> Option<usize> {
    if u32_at(b, i)? != 4 {
        return None;
    }
    let (_, q) = bstr(b, i + 20)?;
    // alto, ancho y cara GP, charset, tamaño y cara AGFA.
    let end = q + 12 + 1 + 8;
    (end <= b.len()).then_some(end)
}

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Ruta de la tabla de textos del target `k` (en orden de creación): `/Targets/Target N/Component M/LangManager/…`.
pub fn stream_path(c: &Cfb, k: usize) -> Option<String> {
    let storage = crate::swx::target_storages(c).into_iter().nth(k)?;
    let base = format!("/Targets/{storage}");
    c.walk_storage(&base)
        .ok()?
        .filter(|e| e.is_stream() && e.name() == "LangManagerData")
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .find(|p| p.ends_with("/LangManager/LangManagerData"))
}

/// Tabla de textos del target `k`: `None` si no la tiene; error si no se reconoce.
pub fn load(c: &mut Cfb, k: usize) -> Option<(String, Result<LangTable, String>)> {
    let path = stream_path(c, k)?;
    let b = crate::swx::stream(c, &path)?;
    Some((path, LangTable::parse(b)))
}

/// Un texto de la tabla.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: u32,
    pub at: usize,
    /// Posición del BSTR.
    pub text_at: usize,
    /// Fin del BSTR (empieza el `u8` de la fuente).
    pub text_end: usize,
    pub end: usize,
    pub text: String,
}

/// Bloque de textos de un idioma adicional (`languages > 1`), con el mismo formato que el primero.
#[derive(Debug, Clone)]
pub struct LanguageBlock {
    pub start: usize,
    pub language: String,
    pub count_at: usize,
    pub entries: Vec<Entry>,
    pub entries_end: usize,
    id_index: HashMap<u32, usize>,
}

/// Estado en memoria de un idioma durante una edición por lotes ([`LangTable::batch`]): evita `splice`/`drain`
/// repetidos sobre el buffer completo y reconstruye `LangManagerData` en una sola pasada O(N).
#[derive(Debug, Clone)]
struct BatchEntry {
    id: u32,
    text: String,
    /// `[0]` sin fuente propia, o `[1, CLanguageFont...]` si conserva fuente propia.
    font_tail: Vec<u8>,
}

#[derive(Debug, Clone)]
struct BatchBlock {
    /// Cabecera fija del bloque del idioma (desde `start` hasta `count_at`, incluida fuente del idioma, nombre y `BEFORE_COUNT`).
    prefix: Vec<u8>,
    entries: Vec<Option<BatchEntry>>,
    id_index: HashMap<u32, usize>,
    live_count: usize,
}

#[derive(Debug, Clone)]
struct BatchState {
    /// Cabecera común del stream (`0..FONT_AT`).
    header: Vec<u8>,
    next_id: u32,
    blocks: Vec<BatchBlock>,
    /// Cola del stream tras el último bloque de idioma.
    tail: Vec<u8>,
}

pub struct LangTable {
    pub b: Vec<u8>,
    pub languages: u32,
    pub language: String,
    count_at: usize,
    pub entries: Vec<Entry>,
    entries_end: usize,
    /// Índice `id → posición en entries` para búsquedas O(1) en el idioma principal.
    id_index: HashMap<u32, usize>,
    /// Bloques de idiomas adicionales (`1..languages`) cuando el formato coincide con el principal.
    pub extra_languages: Vec<LanguageBlock>,
    batch_depth: usize,
    batch_state: Option<BatchState>,
}

fn bad(what: &str) -> String {
    format!("LangManagerData: {what} no reconocido; los textos no se leen ni se editan sin Vijeo")
}

/// Parsea un bloque de idioma (`CLanguageFont | BSTR nombre | BEFORE_COUNT | u32 n | n × Entry`) que empieza en `start`.
fn parse_block(b: &[u8], start: usize) -> Result<LanguageBlock, String> {
    let q = font_end(b, start).ok_or_else(|| bad("la fuente del idioma"))?;
    let (language, q) = bstr(b, q).ok_or_else(|| bad("el nombre del idioma"))?;
    if b.get(q..q + 6) != Some(&BEFORE_COUNT[..]) {
        return Err(bad("la cabecera de la lista de textos"));
    }
    let count_at = q + 6;
    let n = u32_at(b, count_at).ok_or_else(|| bad("el número de textos"))?;
    let mut p = count_at + 4;
    let mut entries = Vec::with_capacity(n as usize);
    let mut id_index = HashMap::with_capacity(n as usize);
    for idx in 0..n as usize {
        let id = u32_at(b, p).ok_or_else(|| bad("un texto"))?;
        if u32_at(b, p + 4) != Some(2) {
            return Err(bad("un texto"));
        }
        let text_at = p + 8;
        let (text, text_end) = bstr(b, text_at).ok_or_else(|| bad("un texto"))?;
        let end = match b.get(text_end) {
            Some(0) => text_end + 1,
            Some(1) => font_end(b, text_end + 1).ok_or_else(|| bad("la fuente de un texto"))?,
            _ => return Err(bad("un texto")),
        };
        id_index.insert(id, idx);
        entries.push(Entry { id, at: p, text_at, text_end, end, text });
        p = end;
    }
    Ok(LanguageBlock { start, language, count_at, entries, entries_end: p, id_index })
}

fn encode_entry(id: u32, text: &str, font_tail: &[u8], out: &mut Vec<u8>) -> Entry {
    let at = out.len();
    out.extend(id.to_le_bytes());
    out.extend(2u32.to_le_bytes());
    let text_at = out.len();
    out.extend(bstr_bytes(text));
    let text_end = out.len();
    out.extend_from_slice(font_tail);
    let end = out.len();
    Entry { id, at, text_at, text_end, end, text: text.to_owned() }
}

fn shift_offset(off: usize, delta: isize) -> usize {
    (off as isize + delta) as usize
}

impl LangTable {
    pub fn parse(b: Vec<u8>) -> Result<Self, String> {
        if u32_at(&b, 0) != Some(4) {
            return Err(bad("la versión"));
        }
        let languages = u32_at(&b, 8).ok_or_else(|| bad("la cabecera"))?;
        let first = parse_block(&b, FONT_AT)?;
        let next = u32_at(&b, NEXT_ID_AT).ok_or_else(|| bad("la cabecera"))?;
        if first.entries.iter().any(|e| e.id >= next) {
            return Err(bad("el contador de ids de texto"));
        }
        // Si hay más de un idioma, intentamos leer los bloques siguientes con el mismo formato.
        // Si el separador/formato no coincide en un proyecto real no visto, dejamos `extra_languages` incompleto
        // para que `editable()` lo rechace de forma segura en lugar de corromper bytes.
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

    /// Nombres de los idiomas parseados (`[language]` en proyectos de un idioma; todos en multi-idioma soportado).
    pub fn language_names(&self) -> Vec<&str> {
        let mut out = vec![self.language.as_str()];
        out.extend(self.extra_languages.iter().map(|l| l.language.as_str()));
        out
    }

    /// Texto `id` en el idioma principal (O(1), también dentro de un lote).
    pub fn text(&self, id: u32) -> Option<&str> {
        self.text_for_language(0, id)
    }

    /// Texto `id` en el idioma `lang_index` (`0` = principal).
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
        self.text(id).is_some()
    }

    /// Ids → textos del idioma principal.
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
                "el target tiene {} idiomas con formato no reconocido para edición offline: hazlo en Vijeo",
                self.languages
            ));
        }
        Ok(())
    }

    /// Inicia una edición por lotes: las mutaciones (`add`, `set`, `remove`, `add_localized`, `set_for_language`)
    /// operan en O(1) en memoria y [`commit_batch`] reconstruye `LangManagerData` en una sola pasada O(N).
    /// Se admiten lotes anidados (sólo se materializa al cerrar el más externo).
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
                    be.push(Some(BatchEntry { id: e.id, text: e.text.clone(), font_tail: b[e.text_end..e.end].to_vec() }));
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

    /// Descarta el lote en curso (si lo hay) sin modificar `self.b`.
    pub fn abort_batch(&mut self) {
        self.batch_depth = 0;
        self.batch_state = None;
    }

    /// Cierra un nivel de lote y, al salir del más externo, reserializa `self.b` en una sola pasada O(N).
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
                entries.push(encode_entry(item.id, &item.text, &item.font_tail, &mut out));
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

    /// Ejecuta `f` dentro de un lote transaccional: si `f` falla, los cambios se descartan; si tiene éxito,
    /// se reserializa `LangManagerData` una sola vez en O(N).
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

    /// Desplaza los offsets de los bloques posteriores a `from_block` (excluyéndolo) en `delta` bytes.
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

    /// Texto nuevo (sin fuente propia, como los mensajes de alarma de Vijeo) con el siguiente id: devuelve el id.
    /// En proyectos multi-idioma soportados, inserta el mismo texto en todos los idiomas.
    pub fn add(&mut self, text: &str) -> Result<u32, String> {
        self.add_with_font(text, None)
    }

    /// Texto nuevo con fuente `CLanguageFont` v4 opcional (necesaria para objetos `Text` en Vijeo 6.3).
    pub fn add_with_font(&mut self, text: &str, font: Option<&[u8]>) -> Result<u32, String> {
        self.editable()?;
        let n_langs = self.languages as usize;
        let texts = vec![text; n_langs];
        self.add_localized_with_font(&texts, font)
    }

    /// Bytes de la `CLanguageFont` v4 asociada a la entrada `id` (idioma principal), si tiene fuente.
    pub fn font_of(&self, id: u32) -> Option<Vec<u8>> {
        if let Some(st) = &self.batch_state {
            let blk = st.blocks.first()?;
            let &idx = blk.id_index.get(&id)?;
            let tail = &blk.entries[idx].as_ref()?.font_tail;
            return (tail.first() == Some(&1) && tail.len() > 1).then(|| tail[1..].to_vec());
        }
        let &idx = self.id_index.get(&id)?;
        let e = &self.entries[idx];
        let tail = self.b.get(e.text_end..e.end)?;
        (tail.first() == Some(&1) && tail.len() > 1).then(|| tail[1..].to_vec())
    }

    /// Crea una nueva entrada con `new_text` preservando la fuente `CLanguageFont` (si la tiene) de `src_id`.
    pub fn clone_entry_with_text(&mut self, src_id: u32, new_text: &str) -> Result<u32, String> {
        let font = self.font_of(src_id);
        self.add_with_font(new_text, font.as_deref())
    }

    /// Texto nuevo con una cadena por idioma (`texts.len()` debe coincidir con `self.languages`).
    pub fn add_localized(&mut self, texts: &[&str]) -> Result<u32, String> {
        self.add_localized_with_font(texts, None)
    }

    /// Texto nuevo por idioma con fuente `CLanguageFont` v4 opcional.
    pub fn add_localized_with_font(&mut self, texts: &[&str], font: Option<&[u8]>) -> Result<u32, String> {
        self.editable()?;
        if texts.len() != self.languages as usize {
            return Err(format!("se esperaban {} textos (uno por idioma) y llegaron {}", self.languages, texts.len()));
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
                blk.entries.push(Some(BatchEntry { id, text: txt.to_owned(), font_tail: font_tail.clone() }));
                blk.live_count += 1;
            }
            return Ok(id);
        }
        let id = u32_at(&self.b, NEXT_ID_AT).unwrap_or_default();
        put_u32(&mut self.b, NEXT_ID_AT, id + 1);
        // Bloque principal (idioma 0).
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
        // Bloques de idiomas adicionales (1..).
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

    /// Duplica una entrada existente (texto y fuente propia en todos los idiomas) bajo un nuevo id.
    pub fn clone_entry(&mut self, id: u32) -> Result<u32, String> {
        self.editable()?;
        if let Some(st) = self.batch_state.as_mut() {
            let mut cloned = Vec::with_capacity(st.blocks.len());
            for blk in &st.blocks {
                let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
                let e = blk.entries[idx].as_ref().ok_or_else(|| format!("no hay ningún texto {id}"))?;
                cloned.push((e.text.clone(), e.font_tail.clone()));
            }
            let new_id = st.next_id;
            st.next_id += 1;
            for (blk, (text, font_tail)) in st.blocks.iter_mut().zip(cloned) {
                let idx = blk.entries.len();
                blk.id_index.insert(new_id, idx);
                blk.entries.push(Some(BatchEntry { id: new_id, text, font_tail }));
                blk.live_count += 1;
            }
            return Ok(new_id);
        }
        let &idx0 = self.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
        let e0 = &self.entries[idx0];
        let mut texts = Vec::with_capacity(self.languages as usize);
        texts.push(e0.text.clone());
        let font_tail = self.b[e0.text_end..e0.end].to_vec();
        for blk in &self.extra_languages {
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
            texts.push(blk.entries[idx].text.clone());
        }
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let font = if font_tail.first() == Some(&1) { Some(&font_tail[1..]) } else { None };
        self.add_localized_with_font(&refs, font)
    }

    /// Cambia el texto `id` en todos los idiomas (conserva su fuente).
    pub fn set(&mut self, id: u32, text: &str) -> Result<(), String> {
        self.editable()?;
        for lang_idx in 0..self.languages as usize {
            self.set_for_language(lang_idx, id, text)?;
        }
        Ok(())
    }

    /// Cambia el texto `id` en un idioma concreto (`0` = principal; conserva su fuente).
    pub fn set_for_language(&mut self, lang_index: usize, id: u32, text: &str) -> Result<(), String> {
        self.editable()?;
        if lang_index >= self.languages as usize {
            return Err(format!("idioma {lang_index} fuera de rango (hay {})", self.languages));
        }
        if let Some(st) = self.batch_state.as_mut() {
            let blk = &mut st.blocks[lang_index];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
            let e = blk.entries[idx].as_mut().ok_or_else(|| format!("no hay ningún texto {id}"))?;
            e.text = text.to_owned();
            return Ok(());
        }
        let encoded = bstr_bytes(text);
        let (idx, text_at, text_end) = if lang_index == 0 {
            let &idx = self.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
            let e = &self.entries[idx];
            (idx, e.text_at, e.text_end)
        } else {
            let blk = &self.extra_languages[lang_index - 1];
            let &idx = blk.id_index.get(&id).ok_or_else(|| format!("no hay ningún texto {id}"))?;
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

    /// Quita el texto `id` de todos los idiomas (el contador no baja, como en Vijeo).
    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        self.editable()?;
        if let Some(st) = self.batch_state.as_mut() {
            // Validar existencia antes de mutar.
            for blk in &st.blocks {
                if !blk.id_index.contains_key(&id) {
                    return Err(format!("no hay ningún texto {id}"));
                }
            }
            for blk in &mut st.blocks {
                let idx = blk.id_index.remove(&id).unwrap();
                blk.entries[idx] = None;
                blk.live_count -= 1;
            }
            return Ok(());
        }
        if !self.id_index.contains_key(&id) || self.extra_languages.iter().any(|l| !l.id_index.contains_key(&id)) {
            return Err(format!("no hay ningún texto {id}"));
        }
        // Quitar del idioma principal.
        let idx = self.id_index.remove(&id).unwrap();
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
        // Quitar de los idiomas adicionales.
        for bi in 0..self.extra_languages.len() {
            let blk = &mut self.extra_languages[bi];
            let idx = blk.id_index.remove(&id).unwrap();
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
        // Sólo cambia el contador.
        let mut want = before;
        put_u32(&mut want, NEXT_ID_AT, 997);
        assert_eq!(t.b, want);
        // Un texto con fuente propia conserva la fuente.
        let with_font = t.entries.iter().find(|e| t.b[e.text_end] == 1).unwrap().clone();
        let font = t.b[with_font.text_end..with_font.end].to_vec();
        t.set(with_font.id, "x").unwrap();
        let e = t.entries.iter().find(|e| e.id == with_font.id).unwrap();
        assert_eq!(t.b[e.text_end..e.end], font[..]);
        // Releer el buffer desde cero valida que los offsets incrementales coinciden exactamente.
        let reparsed = LangTable::parse(t.b.clone()).unwrap();
        assert_eq!(reparsed.entries.len(), t.entries.len());
        assert_eq!(reparsed.text(with_font.id), Some("x"));

        // add_with_font y clone_entry preservan el CLanguageFont (flag=1).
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

    /// Lote transaccional: muchas inserciones/cambios/borrados en una sola pasada O(N) + rollback ante error.
    #[test]
    fn batch_edits_and_rollback() {
        let Some(mut t) = modbus() else { return };
        let snapshot = t.b.clone();
        // Rollback si el cierre falla.
        let err = t.batch(|tb| {
            tb.add("Temporal")?;
            tb.set(825, "Cambio descartado")?;
            Err::<(), String>("fallo forzado".into())
        });
        assert!(err.is_err());
        assert_eq!(t.b, snapshot);
        assert_eq!(t.text(825), Some("E-Stop function is tripped."));

        // Lote con 200 altas, cambios y borrados.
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

    /// Proyecto sintético de 2 idiomas: lectura y edición coherente en todos los bloques.
    #[test]
    fn multi_language_round_trip() {
        let mut header = vec![0u8; FONT_AT];
        put_u32(&mut header, 0, 4);
        put_u32(&mut header, 8, 2); // 2 idiomas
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
        b.extend([0xAA, 0xBB, 0xCC, 0xDD]); // cola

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
}
