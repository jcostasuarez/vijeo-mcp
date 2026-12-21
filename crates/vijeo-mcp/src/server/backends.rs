//! Multi-backend pool for managing multiple Vijeo-Designer versions in one MCP server process.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

use vijeo_core::{
    Backend, BackendConfig, BackendInfo, BackendRegistry, CapabilitySet, Installation, Version,
    VijeoError, VijeoResult,
};

/// Result of switching the active backend via `vijeo_select_version`.
pub struct SwitchOutcome {
    pub previous: Option<BackendInfo>,
    pub current: BackendInfo,
    pub capabilities: CapabilitySet,
    pub reused: bool,
    pub loaded: Vec<BackendInfo>,
}

struct PoolInner {
    active_key: Option<String>,
    backends: BTreeMap<String, Arc<dyn Backend>>,
    last_error: Option<String>,
}

/// Manages one or more initialized Vijeo backends (installed and/or pure offline) and tracks the active one.
pub struct BackendPool {
    registry: BackendRegistry,
    installations: Vec<Installation>,
    backend_cfg: BackendConfig,
    inner: RwLock<PoolInner>,
}

fn inst_key(frame_dir: &Path) -> String {
    let norm = frame_dir.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    format!("inst:{norm}")
}

fn offline_key(factory_id: &str) -> String {
    format!("offline:{factory_id}")
}

impl BackendPool {
    /// Initializes the pool and selects the initial backend (matching `initial_version`, falling back to pure offline).
    pub fn new(
        registry: BackendRegistry,
        installations: Vec<Installation>,
        backend_cfg: BackendConfig,
        initial_version: Option<&str>,
    ) -> Self {
        let mut backends: BTreeMap<String, Arc<dyn Backend>> = BTreeMap::new();
        let (active_key, last_error) = match registry.select(&installations, initial_version) {
            None => {
                let msg = if installations.is_empty() {
                    "no Vijeo-Designer installation found".to_owned()
                } else {
                    let found: Vec<String> = installations.iter().map(|i| i.product_version.to_string()).collect();
                    format!("no backend supports the installed versions ({})", found.join(", "))
                };
                match registry.create_offline(initial_version, &backend_cfg) {
                    Some((id, Ok(b))) => {
                        tracing::warn!("{msg}; starting in pure offline mode via '{id}' (.vdz/.SwxCF)");
                        let key = offline_key(id);
                        backends.insert(key.clone(), b);
                        (Some(key), Some(format!("{msg}; using pure offline mode (.vdz/.SwxCF)")))
                    }
                    Some((id, Err(e))) => (None, Some(format!("{msg} (offline fallback '{id}' failed: {e})"))),
                    None => (None, Some(format!("{msg} (no offline backend available)"))),
                }
            }
            Some(sel) => {
                tracing::info!(
                    version = %sel.installation.product_version,
                    backend = sel.factory.id(),
                    support = ?sel.support,
                    "selected installation"
                );
                match sel.factory.create(&sel.installation, sel.support, &backend_cfg) {
                    Ok(b) => {
                        let key = inst_key(&sel.installation.frame_dir);
                        backends.insert(key.clone(), b);
                        (Some(key), None)
                    }
                    Err(e) => (None, Some(e.to_string())),
                }
            }
        };
        if active_key.is_none() {
            if let Some(e) = &last_error {
                tracing::error!("{e}");
            }
        }
        Self {
            registry,
            installations,
            backend_cfg,
            inner: RwLock::new(PoolInner { active_key, backends, last_error }),
        }
    }

    #[cfg(test)]
    pub fn from_backend(
        registry: BackendRegistry,
        installations: Vec<Installation>,
        backend_cfg: BackendConfig,
        backend: Option<Arc<dyn Backend>>,
        last_error: Option<String>,
    ) -> Self {
        let mut backends = BTreeMap::new();
        let active_key = backend.map(|b| {
            let info = b.info();
            let key = if info.frame_dir.as_os_str().is_empty() {
                offline_key(&info.id)
            } else {
                inst_key(&info.frame_dir)
            };
            backends.insert(key.clone(), b);
            key
        });
        Self {
            registry,
            installations,
            backend_cfg,
            inner: RwLock::new(PoolInner { active_key, backends, last_error }),
        }
    }

    pub fn registry(&self) -> &BackendRegistry {
        &self.registry
    }

    pub fn installations(&self) -> &[Installation] {
        &self.installations
    }

    pub fn active(&self) -> Option<Arc<dyn Backend>> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let key = g.active_key.as_deref()?;
        g.backends.get(key).cloned()
    }

    pub fn error(&self) -> Option<String> {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).last_error.clone()
    }

    pub fn loaded(&self) -> Vec<BackendInfo> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.backends.values().map(|b| b.info()).collect()
    }

    /// Switches the active backend to the requested version (or `"auto"` / `None` for the best available),
    /// reusing an already-initialized backend if present in the pool.
    pub fn select_version(&self, version: Option<&str>, offline: bool) -> VijeoResult<SwitchOutcome> {
        let version_filter = match version.map(str::trim) {
            None | Some("") | Some("auto") | Some("default") => None,
            Some(v) => {
                if Version::parse(v).is_none() {
                    return Err(VijeoError::invalid(
                        "version",
                        format!("invalid Vijeo version '{v}' (expected e.g. '6.2', '6.3', '6.2.9', or 'auto')"),
                    ));
                }
                Some(v)
            }
        };

        if offline {
            let factory = self.registry.select_offline(version_filter).ok_or_else(|| {
                let target = version_filter.unwrap_or("default");
                VijeoError::NotInstalled(format!(
                    "no offline backend supports Vijeo version '{target}' (registered: {})",
                    self.registry.ids().join(", ")
                ))
            })?;
            let key = offline_key(factory.id());
            let cached = {
                let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
                g.backends.get(&key).cloned()
            };
            let (backend, reused) = match cached {
                Some(b) => (b, true),
                None => {
                    let created = factory.create_offline(&self.backend_cfg).ok_or_else(|| {
                        VijeoError::NotInstalled(format!("backend '{}' does not support pure offline mode", factory.id()))
                    })??;
                    (created, false)
                }
            };
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let previous = g.active_key.as_deref().and_then(|k| g.backends.get(k)).map(|b| b.info());
            let active_backend = g.backends.entry(key.clone()).or_insert_with(|| backend).clone();
            g.active_key = Some(key);
            g.last_error = None;
            let loaded = g.backends.values().map(|b| b.info()).collect();
            let current = active_backend.info();
            let capabilities = active_backend.capabilities().clone();
            tracing::info!(backend = %current.id, version = %current.product_version, reused, "switched active backend (offline)");
            return Ok(SwitchOutcome { previous, current, capabilities, reused, loaded });
        }

        let sel = self.registry.select(&self.installations, version_filter).ok_or_else(|| {
            if self.installations.is_empty() {
                VijeoError::NotInstalled(
                    "no Vijeo-Designer installation found (pass offline=true to switch to a pure offline backend)".into(),
                )
            } else {
                let found: Vec<String> = self.installations.iter().map(|i| i.product_version.to_string()).collect();
                let wanted = version_filter.unwrap_or("any");
                VijeoError::NotInstalled(format!(
                    "no installed Vijeo-Designer matches version '{wanted}' (installed: {}; pass offline=true for pure offline mode)",
                    found.join(", ")
                ))
            }
        })?;

        let key = inst_key(&sel.installation.frame_dir);
        let cached = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            g.backends.get(&key).cloned()
        };
        let (backend, reused) = match cached {
            Some(b) => (b, true),
            None => (sel.factory.create(&sel.installation, sel.support, &self.backend_cfg)?, false),
        };
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let previous = g.active_key.as_deref().and_then(|k| g.backends.get(k)).map(|b| b.info());
        let active_backend = g.backends.entry(key.clone()).or_insert_with(|| backend).clone();
        g.active_key = Some(key);
        g.last_error = None;
        let loaded = g.backends.values().map(|b| b.info()).collect();
        let current = active_backend.info();
        let capabilities = active_backend.capabilities().clone();
        tracing::info!(backend = %current.id, version = %current.product_version, reused, "switched active backend");
        Ok(SwitchOutcome { previous, current, capabilities, reused, loaded })
    }

    /// Shuts down every backend initialized in this pool (including inactive cached backends).
    pub fn shutdown_all(&self) -> Vec<(String, VijeoResult<()>)> {
        let backends: Vec<(String, Arc<dyn Backend>)> = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            g.backends.iter().map(|(k, b)| (k.clone(), b.clone())).collect()
        };
        backends
            .into_iter()
            .map(|(k, b)| {
                let res = b.shutdown();
                if let Err(ref e) = res {
                    tracing::warn!(backend = %k, "shutdown error: {e}");
                }
                (k, res)
            })
            .collect()
    }
}
