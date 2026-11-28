//! Toolchest de la instalación (`Vijeo-Frame\Toolchest`): cada biblioteca es un `TCParts.tcp`, un
//! compound file con un stream `PartNNN` por pieza, que es el mismo contenido del portapapeles de
//! objetos con 8 bytes delante (inventario §13.2). Las de `Image_Library` usan una cabecera de objeto
//! antigua (versión 2) que no se lee: se cuentan aparte.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use vijeo_core::{ToolchestLibrary, ToolchestPart};

use crate::objects::Clip;

const FILE: &str = "TCParts.tcp";
const CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct Library {
    /// Carpeta dentro de `Toolchest`, con `\` (`Graph\BarGraph\Vertical`).
    pub name: String,
    pub file: PathBuf,
    /// Streams `PartNNN`, en orden.
    pub parts: Vec<String>,
}

pub fn root(frame_dir: &Path) -> PathBuf {
    frame_dir.join("Toolchest")
}

/// Bibliotecas de la Toolchest (sólo lee el directorio de cada compound file).
pub fn libraries(frame_dir: &Path) -> Vec<Library> {
    let root = root(frame_dir);
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(FILE)) {
                let Ok(c) = cfb::open(&p) else { continue };
                let mut parts: Vec<String> = c
                    .walk()
                    .filter(|e| e.is_stream())
                    .map(|e| e.name().to_owned())
                    .filter(|n| n.starts_with("Part") && n[4..].chars().all(|c| c.is_ascii_digit()))
                    .collect();
                parts.sort_by_key(|n| n[4..].parse::<u32>().unwrap_or(0));
                let name = dir.strip_prefix(&root).unwrap_or(&dir).to_string_lossy().replace('/', "\\");
                out.push(Library { name, file: p, parts });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

type Tcp = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Abre la biblioteca en memoria (leerla del disco sector a sector es mucho más lento).
fn open(lib: &Library) -> Result<Tcp, String> {
    let bytes = std::fs::read(&lib.file).map_err(|e| format!("no se pudo leer {}: {e}", lib.file.display()))?;
    cfb::CompoundFile::open(std::io::Cursor::new(bytes)).map_err(|e| format!("{} no es un compound file válido: {e}", lib.file.display()))
}

fn read_from(c: &mut Tcp, lib: &Library, part: &str) -> Result<Clip, String> {
    let mut raw = Vec::new();
    c.open_stream(format!("/{part}")).map_err(|e| format!("no está {part} en {}: {e}", lib.name))?.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    Clip::from_bytes(&raw)
}

fn read_from_fast(c: &mut Tcp, lib: &Library, part: &str) -> Result<Clip, String> {
    let mut raw = Vec::new();
    c.open_stream(format!("/{part}")).map_err(|e| format!("no está {part} en {}: {e}", lib.name))?.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    Clip::from_bytes_fast(&raw)
}

pub fn read_part(lib: &Library, part: &str) -> Result<Clip, String> {
    read_from(&mut open(lib)?, lib, part)
}

/// Todas las piezas de la biblioteca, abriéndola una vez (con verificación de ida y vuelta).
pub fn read_all(lib: &Library) -> Vec<(String, Result<Clip, String>)> {
    match open(lib) {
        Ok(mut c) => lib.parts.iter().map(|p| (p.clone(), read_from(&mut c, lib, p))).collect(),
        Err(e) => lib.parts.iter().map(|p| (p.clone(), Err(e.clone()))).collect(),
    }
}

/// Todas las piezas de la biblioteca con parseo rápido (sin reserializar cada pieza; sólo lectura).
pub fn read_all_fast(lib: &Library) -> Vec<(String, Result<Clip, String>)> {
    match open(lib) {
        Ok(mut c) => lib.parts.iter().map(|p| (p.clone(), read_from_fast(&mut c, lib, p))).collect(),
        Err(e) => lib.parts.iter().map(|p| (p.clone(), Err(e.clone()))).collect(),
    }
}

pub fn summary(lib: &Library) -> ToolchestLibrary {
    ToolchestLibrary { library: lib.name.clone(), parts: lib.parts.len() }
}

/// Descripción de una pieza ya leída.
pub fn describe(lib: &Library, part: &str, clip: &Clip) -> ToolchestPart {
    let mut kinds: Vec<String> = Vec::new();
    for (path, _) in clip.walk() {
        let k = clip.node(&path).kind();
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let rects: Vec<[i32; 4]> = clip.objects.iter().map(|n| n.rect()).collect();
    let (l, t) = (rects.iter().map(|r| r[0]).min().unwrap_or(0), rects.iter().map(|r| r[1]).min().unwrap_or(0));
    let (r, b) = (rects.iter().map(|r| r[2]).max().unwrap_or(0), rects.iter().map(|r| r[3]).max().unwrap_or(0));
    ToolchestPart {
        id: format!("{}\\{part}", lib.name),
        library: lib.name.clone(),
        name: clip.objects.iter().map(|n| n.name()).collect::<Vec<_>>().join(", "),
        kinds,
        width: r - l + 1,
        height: b - t + 1,
    }
}

/// Busca la pieza `id` (`Biblioteca\PartNNN` o `Biblioteca\<nombre de su objeto>`) y la lee.
pub fn find(libs: &[Library], id: &str) -> Result<(ToolchestPart, Clip), String> {
    let id = id.trim().replace('/', "\\");
    let (lib_name, part) = id.rsplit_once('\\').ok_or_else(|| format!("«{id}» no es Biblioteca\\Pieza (usa el id de toolchest_list)"))?;
    let lib = libs
        .iter()
        .find(|l| l.name.eq_ignore_ascii_case(lib_name))
        .ok_or_else(|| format!("no hay ninguna biblioteca «{lib_name}» en la Toolchest (toolchest_list las enumera)"))?;
    if let Some(p) = lib.parts.iter().find(|p| p.eq_ignore_ascii_case(part)) {
        let clip = read_part(lib, p)?;
        return Ok((describe(lib, p, &clip), clip));
    }
    let mut found = Vec::new();
    for (p, clip) in read_all_fast(lib) {
        if let Ok(clip) = clip {
            if clip.objects.iter().any(|n| n.name().eq_ignore_ascii_case(part)) {
                found.push((describe(lib, &p, &clip), clip));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("no hay ninguna pieza «{part}» en «{}»", lib.name)),
        _ => Err(format!("hay {} piezas «{part}» en «{}»: usa su id ({})", found.len(), lib.name, found.iter().map(|(d, _)| d.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Caché en memoria y en disco de metadatos de piezas (keyed por tamaño + mtime de cada TCParts.tcp)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPartMeta {
    pub id: String,
    pub library: String,
    pub name: String,
    pub kinds: Vec<String>,
    pub width: i32,
    pub height: i32,
}

impl From<&ToolchestPart> for CachedPartMeta {
    fn from(p: &ToolchestPart) -> Self {
        Self { id: p.id.clone(), library: p.library.clone(), name: p.name.clone(), kinds: p.kinds.clone(), width: p.width, height: p.height }
    }
}

impl From<&CachedPartMeta> for ToolchestPart {
    fn from(p: &CachedPartMeta) -> Self {
        Self { id: p.id.clone(), library: p.library.clone(), name: p.name.clone(), kinds: p.kinds.clone(), width: p.width, height: p.height }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PartStatus {
    Ok { meta: CachedPartMeta },
    Legacy,
    Panel,
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPartEntry {
    pub part: String,
    #[serde(flatten)]
    pub status: PartStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLibrary {
    name: String,
    file: PathBuf,
    size: u64,
    mtime: u64,
    parts: Vec<String>,
    /// `None` si aún no se escanearon las piezas de esta biblioteca.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<CachedPartEntry>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ToolchestCacheFile {
    schema_version: u32,
    toolchest_dir: PathBuf,
    libraries: Vec<CachedLibrary>,
}

/// Resultado de buscar piezas en [`ToolchestIndex::search`].
#[derive(Debug, Clone, Default)]
pub struct ToolchestSearchResult {
    pub parts: Vec<ToolchestPart>,
    pub total_matching: usize,
    pub legacy: usize,
    pub panels: usize,
    pub failed: usize,
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((meta.len(), mtime))
}

fn scan_entries(lib: &Library) -> Vec<CachedPartEntry> {
    read_all_fast(lib)
        .into_iter()
        .map(|(part, res)| {
            let status = match res {
                Ok(clip) => PartStatus::Ok { meta: CachedPartMeta::from(&describe(lib, &part, &clip)) },
                Err(e) if e == crate::objects::LEGACY => PartStatus::Legacy,
                Err(e) if e == crate::objects::PANEL => PartStatus::Panel,
                Err(e) => PartStatus::Error { message: e },
            };
            CachedPartEntry { part, status }
        })
        .collect()
}

type MemCacheKey = (PathBuf, u64, u64);

fn mem_cache() -> &'static RwLock<HashMap<MemCacheKey, Vec<CachedPartEntry>>> {
    static CACHE: OnceLock<RwLock<HashMap<MemCacheKey, Vec<CachedPartEntry>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Metadatos de todas las piezas de `lib` con caché en memoria por `(ruta, tamaño, mtime)`.
pub fn part_entries_cached(lib: &Library) -> Vec<CachedPartEntry> {
    let stamp = file_stamp(&lib.file);
    if let Some((size, mtime)) = stamp {
        let key = (lib.file.clone(), size, mtime);
        if let Ok(guard) = mem_cache().read() {
            if let Some(hit) = guard.get(&key) {
                return hit.clone();
            }
        }
        let entries = scan_entries(lib);
        if let Ok(mut guard) = mem_cache().write() {
            guard.insert(key, entries.clone());
        }
        return entries;
    }
    scan_entries(lib)
}

/// Índice cacheado (en memoria + disco) de las bibliotecas y piezas de la Toolchest.
/// Cada biblioteca se valida por `(tamaño, mtime)` de su `TCParts.tcp` y sus piezas se escanean de forma
/// perezosa la primera vez que una búsqueda las consulta, persistiendo el resultado en disco.
pub struct ToolchestIndex {
    toolchest_dir: PathBuf,
    cache_file: Option<PathBuf>,
    libs: RwLock<Vec<CachedLibrary>>,
}

impl ToolchestIndex {
    /// Carga el índice de la Toolchest de `frame_dir`, reutilizando `cache_file` para todas las bibliotecas
    /// cuyo `TCParts.tcp` conserve el mismo tamaño y fecha de modificación.
    pub fn load(frame_dir: &Path, cache_file: Option<PathBuf>) -> Self {
        let tc_dir = root(frame_dir);
        let disk = cache_file.as_deref().and_then(|f| read_disk_cache(f, &tc_dir));
        let mut by_file: HashMap<String, CachedLibrary> = disk
            .map(|d| d.libraries.into_iter().map(|l| (l.file.to_string_lossy().to_ascii_lowercase(), l)).collect())
            .unwrap_or_default();

        let mut libs = Vec::new();
        let mut stack = vec![tc_dir.clone()];
        let mut dirty = false;
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(FILE)) {
                    let Some((size, mtime)) = file_stamp(&p) else { continue };
                    let key = p.to_string_lossy().to_ascii_lowercase();
                    if let Some(cached) = by_file.remove(&key) {
                        if cached.size == size && cached.mtime == mtime {
                            libs.push(cached);
                            continue;
                        }
                    }
                    let Ok(c) = cfb::open(&p) else { continue };
                    let mut parts: Vec<String> = c
                        .walk()
                        .filter(|e| e.is_stream())
                        .map(|e| e.name().to_owned())
                        .filter(|n| n.starts_with("Part") && n[4..].chars().all(|c| c.is_ascii_digit()))
                        .collect();
                    parts.sort_by_key(|n| n[4..].parse::<u32>().unwrap_or(0));
                    let name = dir.strip_prefix(&tc_dir).unwrap_or(&dir).to_string_lossy().replace('/', "\\");
                    libs.push(CachedLibrary { name, file: p, size, mtime, parts, entries: None });
                    dirty = true;
                }
            }
        }
        if !by_file.is_empty() {
            dirty = true;
        }
        libs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let idx = Self { toolchest_dir: tc_dir, cache_file, libs: RwLock::new(libs) };
        if dirty {
            idx.persist();
        }
        idx
    }

    /// Lista de bibliotecas (`ToolchestLibrary`) sin reabrir ficheros.
    pub fn libraries(&self) -> Vec<ToolchestLibrary> {
        let guard = self.libs.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|l| ToolchestLibrary { library: l.name.clone(), parts: l.parts.len() }).collect()
    }

    /// Vista como `Vec<Library>` compatible con [`find`] / [`read_part`].
    pub fn as_libraries(&self) -> Vec<Library> {
        let guard = self.libs.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|l| Library { name: l.name.clone(), file: l.file.clone(), parts: l.parts.clone() }).collect()
    }

    /// Busca piezas por filtro de biblioteca y texto usando caché en memoria/disco; sólo lee de disco los
    /// `TCParts.tcp` coincidentes que aún no estaban cacheados (o cuyo tamaño/mtime cambió).
    pub fn search(&self, library_filter: Option<&str>, text_filter: Option<&str>, max_parts: usize) -> ToolchestSearchResult {
        let lib_f = library_filter.map(|s| s.trim().replace('/', "\\").to_lowercase()).filter(|s| !s.is_empty());
        let text_f = text_filter.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());

        // Determinar qué bibliotecas coincidentes necesitan ser escaneadas.
        let to_scan: Vec<(usize, Library, u64, u64)> = {
            let guard = self.libs.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .enumerate()
                .filter(|(_, l)| lib_f.as_deref().is_none_or(|w| l.name.to_lowercase().contains(w)))
                .filter_map(|(i, l)| {
                    let (size, mtime) = file_stamp(&l.file).unwrap_or((l.size, l.mtime));
                    if l.entries.is_some() && l.size == size && l.mtime == mtime {
                        return None;
                    }
                    Some((i, Library { name: l.name.clone(), file: l.file.clone(), parts: l.parts.clone() }, size, mtime))
                })
                .collect()
        };

        if !to_scan.is_empty() {
            let scanned: Vec<(usize, u64, u64, Vec<CachedPartEntry>)> =
                to_scan.into_iter().map(|(i, lib, size, mtime)| (i, size, mtime, part_entries_cached(&lib))).collect();
            {
                let mut guard = self.libs.write().unwrap_or_else(|e| e.into_inner());
                for (i, size, mtime, entries) in scanned {
                    if let Some(l) = guard.get_mut(i) {
                        l.size = size;
                        l.mtime = mtime;
                        l.entries = Some(entries);
                    }
                }
            }
            self.persist();
        }

        let mut res = ToolchestSearchResult::default();
        let guard = self.libs.read().unwrap_or_else(|e| e.into_inner());
        for l in guard.iter().filter(|l| lib_f.as_deref().is_none_or(|w| l.name.to_lowercase().contains(w))) {
            let Some(entries) = &l.entries else { continue };
            for e in entries {
                match &e.status {
                    PartStatus::Ok { meta } => {
                        let hay = format!("{} {} {}", meta.library, meta.name, meta.kinds.join(" ")).to_lowercase();
                        if text_f.as_deref().is_none_or(|w| hay.contains(w)) {
                            res.total_matching += 1;
                            if res.parts.len() < max_parts {
                                res.parts.push(ToolchestPart::from(meta));
                            }
                        }
                    }
                    PartStatus::Legacy => res.legacy += 1,
                    PartStatus::Panel => res.panels += 1,
                    PartStatus::Error { .. } => res.failed += 1,
                }
            }
        }
        res
    }

    fn persist(&self) {
        let Some(file) = &self.cache_file else { return };
        let libs = self.libs.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Err(e) = write_disk_cache(file, &self.toolchest_dir, &libs) {
            tracing::warn!(file = %file.display(), "no se pudo guardar la caché de la Toolchest: {e}");
        }
    }
}

fn read_disk_cache(file: &Path, tc_dir: &Path) -> Option<ToolchestCacheFile> {
    let text = std::fs::read_to_string(file).ok()?;
    match serde_json::from_str::<ToolchestCacheFile>(&text) {
        Ok(c) if c.schema_version == CACHE_SCHEMA_VERSION && crate::probe::same_dir(&c.toolchest_dir, tc_dir) => Some(c),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(file = %file.display(), "caché de la Toolchest corrupta: {e}");
            None
        }
    }
}

fn write_disk_cache(file: &Path, tc_dir: &Path, libs: &[CachedLibrary]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let payload = ToolchestCacheFile { schema_version: CACHE_SCHEMA_VERSION, toolchest_dir: tc_dir.to_path_buf(), libraries: libs.to_vec() };
    let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn toolchest_index_caches_to_disk_and_invalidates_on_change() {
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-tc-cache-{}", std::process::id()));
        let frame = dir.join("Vijeo-Frame");
        let lib_dir = frame.join("Toolchest").join("Custom").join("Buttons");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let tcp = lib_dir.join(FILE);
        let cache_file = dir.join("toolchest-test.json");

        // Crear un TCParts.tcp sintético con 1 pieza válida (`Part001`).
        let clip = Clip::parse(&crate::objects::tests_support::sample(), crate::objects::EMPTY_TAGS.to_vec()).unwrap();
        let mut part_bytes = vec![2, 0, 0, 0, 0, 0, 1, 0];
        part_bytes.extend_from_slice(&clip.to_cfb().unwrap());
        {
            let mut c = cfb::CompoundFile::create_with_version(cfb::Version::V3, std::io::Cursor::new(Vec::new())).unwrap();
            c.create_stream("/Part001").unwrap().write_all(&part_bytes).unwrap();
            c.flush().unwrap();
            std::fs::write(&tcp, c.into_inner().into_inner()).unwrap();
        }

        // Primera carga + búsqueda: escanea y persiste en disco.
        let idx1 = ToolchestIndex::load(&frame, Some(cache_file.clone()));
        assert_eq!(idx1.libraries().len(), 1);
        assert_eq!(idx1.libraries()[0].library, "Custom\\Buttons");
        let r1 = idx1.search(Some("Buttons"), Some("Suelto"), 50);
        assert_eq!(r1.parts.len(), 1);
        assert_eq!(r1.parts[0].id, "Custom\\Buttons\\Part001");
        assert!(cache_file.is_file());

        // Segunda carga: lee metadatos directo de la caché en disco sin re-escanear.
        let idx2 = ToolchestIndex::load(&frame, Some(cache_file.clone()));
        let r2 = idx2.search(None, Some("Grupo01"), 50);
        assert_eq!(r2.parts.len(), 1);
        assert_eq!(r2.parts[0].name, "Grupo01, Suelto");

        // Añadir otra pieza en el mismo TCParts.tcp (cambia tamaño) → invalida caché y re-escanea.
        {
            let mut c = cfb::CompoundFile::create_with_version(cfb::Version::V3, std::io::Cursor::new(Vec::new())).unwrap();
            c.create_stream("/Part001").unwrap().write_all(&part_bytes).unwrap();
            c.create_stream("/Part002").unwrap().write_all(&part_bytes).unwrap();
            c.flush().unwrap();
            std::fs::write(&tcp, c.into_inner().into_inner()).unwrap();
        }
        let idx3 = ToolchestIndex::load(&frame, Some(cache_file.clone()));
        assert_eq!(idx3.libraries()[0].parts, 2);
        let r3 = idx3.search(Some("Buttons"), None, 50);
        assert_eq!(r3.parts.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
