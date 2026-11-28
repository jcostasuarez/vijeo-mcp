//! Caché LRU acotada de bytes `.SwxCF` y generación de rutas temporales únicas.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use vijeo_core::{VijeoError, VijeoResult};

use crate::vdz;

use super::Cfb;

/// Caché acotada en memoria de bytes `.SwxCF` (ya descomprimidos de `.vdz` o leídos de disco),
/// indexada por `(ruta normalizada, tamaño, mtime)`. Evita descomprimir el mismo ZIP varias veces
/// en lecturas offline consecutivas.
const SWX_CACHE_CAP: usize = 6;

struct SwxCacheEntry {
    key: String,
    size: u64,
    mtime_nanos: u128,
    bytes: Arc<Vec<u8>>,
    last_used: u64,
}

#[derive(Default)]
pub(super) struct SwxCache {
    entries: Mutex<Vec<SwxCacheEntry>>,
    clock: AtomicU64,
}

impl SwxCache {
    fn norm_key(path: &Path) -> String {
        path.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
    }

    fn stamp(path: &Path) -> Option<(u64, u128)> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some((meta.len(), mtime))
    }

    pub(super) fn get_or_load(&self, path: &Path, loader: impl FnOnce(&Path) -> VijeoResult<Vec<u8>>) -> VijeoResult<Arc<Vec<u8>>> {
        let key = Self::norm_key(path);
        let stamp = Self::stamp(path);
        if let Some((size, mtime_nanos)) = stamp {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = entries.iter_mut().find(|e| e.key == key && e.size == size && e.mtime_nanos == mtime_nanos) {
                hit.last_used = self.clock.fetch_add(1, Ordering::Relaxed);
                return Ok(hit.bytes.clone());
            }
        }
        let bytes = Arc::new(loader(path)?);
        if let Some((size, mtime_nanos)) = stamp {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let tick = self.clock.fetch_add(1, Ordering::Relaxed);
            if let Some(existing) = entries.iter_mut().find(|e| e.key == key) {
                existing.size = size;
                existing.mtime_nanos = mtime_nanos;
                existing.bytes = bytes.clone();
                existing.last_used = tick;
            } else {
                if entries.len() >= SWX_CACHE_CAP {
                    if let Some((idx, _)) = entries.iter().enumerate().min_by_key(|(_, e)| e.last_used) {
                        entries.remove(idx);
                    }
                }
                entries.push(SwxCacheEntry { key, size, mtime_nanos, bytes: bytes.clone(), last_used: tick });
            }
        }
        Ok(bytes)
    }

    pub(super) fn open_vdz(&self, vdz: &Path) -> VijeoResult<Cfb> {
        let bytes = self.get_or_load(vdz, vdz::read_swx_bytes)?;
        cfb::CompoundFile::open(Cursor::new(bytes.as_ref().clone()))
            .map_err(|e| VijeoError::io(vdz, format!("el .SwxCF dentro del .vdz no es un compound file válido: {e}")))
    }

    pub(super) fn open_swx(&self, swx_path: &Path) -> VijeoResult<Cfb> {
        let bytes = self.get_or_load(swx_path, |p| std::fs::read(p).map_err(|e| VijeoError::io(p, e)))?;
        cfb::CompoundFile::open(Cursor::new(bytes.as_ref().clone()))
            .map_err(|e| VijeoError::io(swx_path, format!("no es un compound file válido: {e}")))
    }

    pub(super) fn invalidate(&self, path: &Path) {
        let key = Self::norm_key(path);
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|e| e.key != key);
    }

    pub(super) fn clear(&self) {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Nombre temporal único junto a `dest` (`<dest>.mcp-tmp-<pid>-<n>`) para evitar colisiones concurrentes.
pub(super) fn unique_tmp_path(dest: &Path) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{base}.mcp-tmp-{}-{n}", std::process::id()))
}
