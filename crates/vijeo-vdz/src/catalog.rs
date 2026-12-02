//! Catalog of HMI families and models, decrypted at runtime from `TargetInfo\*.dat`.
//!
//! Creatability rule (D5, inventory §12.7): the family is active in `Targets.dat` and the model's
//! `RequiredKey` is covered by the license. The MCP cannot read the license; the standard license is
//! assumed ([`ASSUMED_LICENSE_MASK`]). Targets are created via the UI wizard (normal mode): the
//! `<SoMachine>` (`somachine`) block was only required by the COM API, which runs in SoMachine mode.
//! Results from `--probe-models` (actually creating each model, [`crate::probe`]) override this rule.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use vijeo_core::{
    FamilyInfo, Installation, ModelFilter, ModelInfo, ModelProbe, ModelRef, ModelSelector, ProbeOutcome, ResolvedModel, VijeoError, VijeoResult,
};

const CACHE_SCHEMA_VERSION: u32 = 2;

/// License bits assumed to be present: all except separate products (e.g., Easy iPC, `0x10000000`).
/// SCU models require `0x200` and are creatable.
pub const ASSUMED_LICENSE_MASK: u64 = 0x0FFF_FFFF;

/// Resolved target parameters needed to migrate `PrimaryTarget/Document` to a new hardware model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationTargetSpec {
    pub family: String,
    pub model: String,
    pub hmi_type: String,
    pub screen_width: u16,
    pub screen_height: u16,
    /// `0..N` for modular models (e.g. HMIGTU/HMISTU), or `0xFFFF` for fixed-display models.
    pub display_unit_index: u16,
    /// `CTargetColorMode` enum value (`3`=24-bit, `7`=64K, `6`=16-gray, etc.).
    pub color_mode: Option<u16>,
    pub dual_ethernet: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub families: Vec<FamilyInfo>,
    pub models: Vec<ModelInfo>,
    /// Reason why a model is not creatable, keyed by `internal_name`.
    not_creatable: HashMap<String, String>,
    /// Default `CTargetColorMode` enum value (`0..=12`), keyed by `internal_name` or `internal_name:display_unit`.
    color_modes: HashMap<String, u16>,
}

struct Family {
    internal_name: String,
    name: String,
    default_model: Option<String>,
    model_list: Option<String>,
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}

fn path<'a, 'i>(n: Node<'a, 'i>, p: &str) -> Option<Node<'a, 'i>> {
    p.split('/').try_fold(n, |cur, seg| child(cur, seg))
}

fn text(n: Node, p: &str) -> Option<String> {
    path(n, p).and_then(|c| c.text()).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

fn parse_err(what: &str, e: roxmltree::Error) -> VijeoError {
    VijeoError::Internal(format!("catalog {what} is not valid XML: {e}"))
}

fn parse_families(xml: &str) -> VijeoResult<Vec<Family>> {
    let doc = Document::parse(xml).map_err(|e| parse_err("Targets", e))?;
    Ok(doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name("Target"))
        .filter_map(|t| {
            Some(Family {
                internal_name: text(t, "Identity/InternalName")?,
                name: text(t, "Identity/Name").unwrap_or_default(),
                default_model: text(t, "DefaultModel"),
                model_list: text(t, "ModelList"),
            })
        })
        .collect())
}

/// Maps Vijeo `<ColorModes>` XML element names to `CTargetColorMode` enum values (`TaylorWBCOM.dll` `DAT_637741b8`),
/// returning the highest-fidelity color mode supported by the node.
fn parse_default_color_mode(parent: Node) -> Option<u16> {
    let cm = child(parent, "ColorModes")?;
    const PRIORITY: &[(&str, u16)] = &[
        ("TiColor16M", 3),     // 24 Bit Color Support
        ("TiColor65536", 7),   // 64K Colors
        ("TiColor16384B", 4),  // 16K Colors w/ Blink
        ("TiColor4096B", 5),   // 4K Colors w/ Blink
        ("TiColor256", 1),     // 256 Colors
        ("TiColor64B", 0),     // 64 Colors w/ Blink
        ("TiColor16GB", 6),    // 16 Level Gray Scale w/ Blink
        ("TiColor16GBI", 9),   // Reverse - 16 Level Gray Scale w/ Blink
        ("TiColor8B", 11),     // 8 Level Gray Scale w/ Blink
        ("TiColor8BI", 12),    // Reverse - 8 Level Gray Scale w/ Blink
        ("TiColor2", 2),       // Monochrome
        ("TiColor2I", 8),      // Reverse - Monochrome
    ];
    for &(tag, code) in PRIORITY {
        if text(cm, tag).is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            return Some(code);
        }
    }
    None
}

fn parse_models(xml: &str, catalog: &str, family: Option<&Family>) -> VijeoResult<(Vec<ModelInfo>, HashMap<String, u16>)> {
    let doc = Document::parse(xml).map_err(|e| parse_err(catalog, e))?;
    let mut out = Vec::new();
    let mut color_modes = HashMap::new();
    for m in doc.root_element().children().filter(|n| n.has_tag_name("Model")) {
        let Some(internal) = text(m, "Identity/InternalName") else { continue };
        let units: Vec<(String, Option<u32>, Option<u32>, Option<u16>)> = path(m, "Display/DisplayUnits")
            .map(|du| {
                du.children()
                    .filter(|c| c.has_tag_name("DisplayUnit"))
                    .filter_map(|u| {
                        Some((
                            text(u, "Name")?,
                            text(u, "ScreenWidth").and_then(|v| v.parse().ok()),
                            text(u, "ScreenHeight").and_then(|v| v.parse().ok()),
                            parse_default_color_mode(u),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (uname, _, _, cm) in &units {
            if let Some(code) = cm {
                color_modes.insert(format!("{internal}:{uname}"), *code);
            }
        }
        // DefaultDisplayUnit is a 0-based index (verified: 2 -> HMIDT651).
        let default_unit = text(m, "Display/DisplayUnits/DefaultDisplayUnit")
            .and_then(|i| i.parse::<usize>().ok())
            .and_then(|i| units.get(i))
            .or(units.first())
            .cloned();
        let model_color = default_unit
            .as_ref()
            .and_then(|u| u.3)
            .or_else(|| path(m, "Display").and_then(parse_default_color_mode));
        if let Some(code) = model_color {
            color_modes.insert(internal.clone(), code);
        }
        let (screen_width, screen_height) = match &default_unit {
            Some((_, w, h, _)) => (*w, *h),
            None => (text(m, "Display/ScreenWidth").and_then(|v| v.parse().ok()), text(m, "Display/ScreenHeight").and_then(|v| v.parse().ok())),
        };
        let download_types = path(m, "Download/DownloadTypes")
            .map(|d| d.children().filter(|c| c.is_element() && c.text().map(str::trim) == Some("true")).map(|c| c.tag_name().name().to_owned()).collect())
            .unwrap_or_default();
        let hmi_type = match &default_unit {
            Some((u, _, _, _)) => format!("{internal}:{u}"),
            None => internal.clone(),
        };
        out.push(ModelInfo {
            name: text(m, "Identity/Name").unwrap_or_else(|| internal.clone()),
            hmi_type,
            family: family.map(|f| f.internal_name.clone()).or_else(|| text(m, "Identity/Target")).unwrap_or_default(),
            family_name: family.map(|f| f.name.clone()),
            display_units: units.iter().map(|u| u.0.clone()).collect(),
            default_display: default_unit.map(|u| u.0),
            screen_width,
            screen_height,
            target_os: text(m, "Download/TargetOS"),
            download_types,
            somachine: child(m, "SoMachine").is_some(),
            dual_ethernet: text(m, "Ethernet/DualEthernetSupported").is_some_and(|v| v.eq_ignore_ascii_case("true")),
            required_key: text(m, "Registration/RequiredKey").and_then(|k| k.parse().ok()).unwrap_or(0),
            creatable: false,
            probe: None,
            internal_name: internal,
        });
    }
    Ok((out, color_modes))
}

fn creatable_reason(m: &ModelInfo, supported: bool) -> Option<String> {
    if !supported {
        Some("its family is disabled in Targets.dat".into())
    } else if m.required_key & !ASSUMED_LICENSE_MASK != 0 {
        Some(format!("requires a separate license (RequiredKey = 0x{:X})", m.required_key))
    } else {
        None
    }
}

fn norm(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

/// Alphanumeric tokens of a commercial name: `HMIS5T(HMIS65/S85)` -> `hmis5t`, `hmis65`, `s85`.
fn tokens(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(|t| t.to_ascii_lowercase())
}

impl Catalog {
    /// Decrypts and parses `TargetInfo\Targets.dat` and `TargetInfo\Models_*.dat`.
    pub fn load(frame_dir: &Path) -> VijeoResult<Self> {
        let dir = frame_dir.join("TargetInfo");
        let read = |p: &Path| -> VijeoResult<String> {
            let raw = std::fs::read(p).map_err(|e| VijeoError::io(p, e))?;
            vijeo_dat::decrypt_dat(&raw).map_err(|e| VijeoError::io(p, e))
        };
        let targets = read(&dir.join("Targets.dat"))?;
        let mut catalogs = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(|e| VijeoError::io(&dir, e))? {
            let p = entry.map_err(|e| VijeoError::io(&dir, e))?.path();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
            if stem.starts_with("Models_") && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dat")) {
                catalogs.push((stem, read(&p)?));
            }
        }
        catalogs.sort();
        Self::from_xml(&targets, &catalogs)
    }

    /// `catalogs`: pairs of (catalog name without extension, decrypted XML).
    pub fn from_xml(targets_xml: &str, catalogs: &[(String, String)]) -> VijeoResult<Self> {
        let families = parse_families(targets_xml)?;
        // Vijeo links family -> catalog via <ModelList>; the model's <Identity/Target> does not always match.
        let by_catalog: HashMap<&str, &Family> = families.iter().filter_map(|f| f.model_list.as_deref().map(|l| (l, f))).collect();
        let mut cat = Catalog::default();
        for (name, xml) in catalogs {
            let fam = by_catalog.get(name.as_str()).copied();
            let (models, cmodes) = parse_models(xml, name, fam)?;
            cat.color_modes.extend(cmodes);
            for mut m in models {
                match creatable_reason(&m, fam.is_some()) {
                    None => m.creatable = true,
                    Some(r) => {
                        cat.not_creatable.insert(m.internal_name.clone(), r);
                    }
                }
                cat.models.push(m);
            }
        }
        cat.models.sort_by(|a, b| (&a.family, &a.internal_name).cmp(&(&b.family, &b.internal_name)));
        cat.families = families
            .iter()
            .map(|f| FamilyInfo {
                internal_name: f.internal_name.clone(),
                name: f.name.clone(),
                default_model: f.default_model.clone(),
                model_count: cat.models.iter().filter(|m| m.family == f.internal_name).count(),
            })
            .collect();
        Ok(cat)
    }

    pub fn filter(&self, f: &ModelFilter) -> Vec<ModelInfo> {
        let fam = f.family.as_deref().map(norm);
        let txt = f.text.as_deref().map(norm);
        self.models
            .iter()
            .filter(|m| fam.as_ref().is_none_or(|x| norm(&m.family) == *x || m.family_name.as_deref().is_some_and(|n| norm(n) == *x)))
            .filter(|m| f.creatable.is_none_or(|c| m.creatable == c))
            .filter(|m| {
                txt.as_ref().is_none_or(|t| {
                    norm(&m.internal_name).contains(t.as_str())
                        || norm(&m.name).contains(t.as_str())
                        || m.display_units.iter().any(|u| norm(u).contains(t.as_str()))
                })
            })
            .cloned()
            .collect()
    }

    fn by_internal(&self, internal: &str) -> Option<&ModelInfo> {
        self.models.iter().find(|m| m.internal_name.eq_ignore_ascii_case(internal.trim()))
    }

    fn find(&self, query: &str) -> VijeoResult<&ModelInfo> {
        if let Some(m) = self.by_internal(query) {
            return Ok(m);
        }
        let q = norm(query);
        let exact: Vec<&ModelInfo> = self.models.iter().filter(|m| norm(&m.name) == q).collect();
        let candidates = if exact.is_empty() {
            self.models
                .iter()
                .filter(|m| {
                    tokens(&m.name).any(|t| t == q)
                        || m.internal_name.to_ascii_lowercase().strip_prefix("model_").is_some_and(|s| s == q)
                })
                .collect()
        } else {
            exact
        };
        match candidates.as_slice() {
            [m] => Ok(m),
            [] => Err(VijeoError::invalid("model", format!("no model '{query}' found in catalog; use catalog_list_models to see available models"))),
            many => {
                // If only one candidate is creatable, pick it.
                let creatable: Vec<_> = many.iter().filter(|m| m.creatable).collect();
                if let [m] = creatable.as_slice() {
                    return Ok(m);
                }
                let names: Vec<String> = many.iter().map(|m| format!("{} ({})", m.internal_name, m.name)).collect();
                Err(VijeoError::invalid("model", format!("'{query}' is ambiguous: {}", names.join(", "))))
            }
        }
    }

    pub fn resolve(&self, sel: &ModelSelector) -> VijeoResult<ResolvedModel> {
        let (model_q, inline_display) = match sel.model.split_once(':') {
            Some((m, d)) => (m, Some(d.trim())),
            None => (sel.model.as_str(), None),
        };
        let display_q = match (inline_display, sel.display.as_deref()) {
            (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b.trim()) => {
                return Err(VijeoError::invalid("display", format!("conflicts with display specified in model ('{a}')")));
            }
            (a, b) => a.or(b.map(str::trim)).filter(|d| !d.is_empty()),
        };
        let m = self.find(model_q)?;
        if !m.creatable {
            let why = self.not_creatable.get(&m.internal_name).cloned().unwrap_or_default();
            return Err(VijeoError::invalid("model", format!("{} ({}) cannot be created: {why}", m.internal_name, m.name)));
        }
        let hmi_type = if m.display_units.is_empty() {
            if let Some(d) = display_q {
                return Err(VijeoError::invalid("display", format!("{} is not modular and does not accept a display ('{d}')", m.internal_name)));
            }
            m.internal_name.clone()
        } else {
            let unit = match display_q {
                None => m.default_display.clone().unwrap_or_else(|| m.display_units[0].clone()),
                Some(d) => {
                    let dn = norm(d);
                    let matches: Vec<&String> = match m.display_units.iter().find(|u| norm(u) == dn) {
                        Some(u) => vec![u],
                        None => m.display_units.iter().filter(|u| norm(u).starts_with(&dn)).collect(),
                    };
                    match matches.as_slice() {
                        [u] => (*u).clone(),
                        _ => {
                            return Err(VijeoError::invalid(
                                "display",
                                format!("'{d}' does not uniquely identify a display for {}: {}", m.internal_name, m.display_units.join(", ")),
                            ))
                        }
                    }
                }
            };
            format!("{}:{unit}", m.internal_name)
        };
        Ok(ResolvedModel { model: m.clone(), hmi_type })
    }

    /// Parses the string returned by `Target.Type()`: `Model_X`, `Model_X:Display`, or
    /// `Target=Model_X[:Display],Control=True`.
    pub fn identify(&self, hmi_type: &str) -> Option<ModelRef> {
        let (internal, display) = split_hmi_type(hmi_type);
        let m = self.by_internal(internal)?;
        Some(ModelRef { internal_name: m.internal_name.clone(), name: m.name.clone(), display: display.map(str::to_owned) })
    }

    /// `hmi_type` of a saved target: the model from the file and, for modular targets, the unique display matching
    /// that resolution (`1280x800` is ambiguous between HMIDT651 and HMIDT652, so only the model is returned).
    pub fn hmi_type_of(&self, model: &str, resolution: Option<&str>) -> String {
        let Some(m) = self.by_internal(model) else { return model.to_owned() };
        let Some(res) = resolution.map(|r| format!("({})", r.replace(' ', ""))) else { return m.internal_name.clone() };
        let units: Vec<&String> = m.display_units.iter().filter(|u| u.replace(' ', "").ends_with(&res)).collect();
        match units.as_slice() {
            [u] => format!("{}:{u}", m.internal_name),
            _ => m.internal_name.clone(),
        }
    }

    /// Applies results from `--probe-models`, overriding the default rule. A `failed` probe does not change `creatable`.
    pub fn apply_probes(&mut self, probes: &[ModelProbe]) {
        for p in probes {
            let Some(m) = self.models.iter_mut().find(|m| m.internal_name.eq_ignore_ascii_case(&p.internal_name)) else { continue };
            m.probe = Some(p.outcome);
            match p.outcome {
                ProbeOutcome::Created => {
                    m.creatable = true;
                    self.not_creatable.remove(&m.internal_name);
                }
                ProbeOutcome::Rejected => {
                    m.creatable = false;
                    let why = p.detail.as_deref().unwrap_or("no detail");
                    self.not_creatable.insert(m.internal_name.clone(), format!("Vijeo rejected it during --probe-models ({why})"));
                }
                ProbeOutcome::Failed => {}
            }
        }
    }

    /// Whether the model (internal name) supports dual Ethernet; `None` if not in the catalog.
    pub fn dual_ethernet(&self, model: &str) -> Option<bool> {
        self.by_internal(model).map(|m| m.dual_ethernet)
    }

    /// Family display name as shown by the Vijeo wizard (`HMIGTU Series`).
    pub fn family_name(&self, m: &ModelInfo) -> String {
        m.family_name.clone().or_else(|| self.families.iter().find(|f| f.internal_name == m.family).map(|f| f.name.clone())).unwrap_or_else(|| m.family.clone())
    }

    /// Resolves a [`ModelSelector`] into full binary migration parameters (`family`, `model`,
    /// resolution, `display_unit_index`, and `color_mode`) for offline `PrimaryTarget/Document` migration.
    pub fn resolve_migration_target(&self, sel: &ModelSelector) -> VijeoResult<MigrationTargetSpec> {
        let resolved = self.resolve(sel)?;
        let m = &resolved.model;
        let (display_unit_index, unit_res) = if m.display_units.is_empty() {
            (u16::MAX, None)
        } else {
            let unit_name = resolved
                .hmi_type
                .split_once(':')
                .map(|(_, d)| d)
                .unwrap_or(&m.display_units[0]);
            let idx = m
                .display_units
                .iter()
                .position(|u| u.eq_ignore_ascii_case(unit_name))
                .unwrap_or(0) as u16;
            let parsed_res = parse_resolution_in_parens(unit_name);
            (idx, parsed_res)
        };
        let (w, h) = unit_res
            .or_else(|| Some((u16::try_from(m.screen_width?).ok()?, u16::try_from(m.screen_height?).ok()?)))
            .ok_or_else(|| {
                VijeoError::invalid(
                    "model",
                    format!("model '{}' ({}) has no fixed screen resolution in the catalog", m.internal_name, m.name),
                )
            })?;
        let color_mode = self
            .color_modes
            .get(&resolved.hmi_type)
            .or_else(|| self.color_modes.get(&m.internal_name))
            .copied();
        Ok(MigrationTargetSpec {
            family: m.family.clone(),
            model: m.internal_name.clone(),
            hmi_type: resolved.hmi_type,
            screen_width: w,
            screen_height: h,
            display_unit_index,
            color_mode,
            dual_ethernet: m.dual_ethernet,
        })
    }

    /// Loads the catalog using an on-disk JSON cache keyed by `probe::catalog_stamp`. If the cache is missing,
    /// stale, or corrupt, decrypts `TargetInfo\*.dat` via [`Catalog::load`] and writes the cache (without
    /// failing if writing is not possible).
    pub fn load_cached(frame_dir: &Path, cache_file: Option<&Path>, product_version: &str) -> VijeoResult<Self> {
        let stamp = crate::probe::catalog_stamp(frame_dir);
        if let Some(file) = cache_file {
            if !stamp.is_empty() {
                if let Some(cat) = read_catalog_cache(file, frame_dir, product_version, &stamp) {
                    tracing::debug!(file = %file.display(), models = cat.models.len(), "HMI catalog loaded from disk cache");
                    return Ok(cat);
                }
            }
        }
        let cat = Self::load(frame_dir)?;
        if let Some(file) = cache_file {
            if !stamp.is_empty() {
                if let Err(e) = write_catalog_cache(file, frame_dir, product_version, &stamp, &cat) {
                    tracing::warn!(file = %file.display(), "could not write catalog cache: {e}");
                }
            }
        }
        Ok(cat)
    }

    /// Variant of [`Catalog::load_cached`] that resolves the cache file from `inst` and `cache_dir`
    /// (default `%LOCALAPPDATA%\vijeo-mcp\catalog-<version>.json`).
    pub fn load_cached_for(inst: &Installation, cache_dir: Option<&Path>) -> VijeoResult<Self> {
        let file = cache_dir
            .map(Path::to_path_buf)
            .or_else(crate::probe::default_dir)
            .map(|d| crate::probe::catalog_cache_file(&d, inst));
        Self::load_cached(&inst.frame_dir, file.as_deref(), &inst.product_version.to_string())
    }
}

/// Thread-safe lazy catalog loader: defers decrypting/reading `TargetInfo` until the first query,
/// using the on-disk cache and automatically applying the `--probe-models` cache.
pub struct LazyCatalog {
    inst: Installation,
    cache_dir: Option<PathBuf>,
    cell: OnceLock<VijeoResult<Catalog>>,
}

impl LazyCatalog {
    pub fn new(inst: Installation, cache_dir: Option<PathBuf>) -> Self {
        Self { inst, cache_dir, cell: OnceLock::new() }
    }

    /// Returns the catalog, loading it (with disk cache + `--probe-models` probes) on the first call.
    pub fn get(&self) -> VijeoResult<&Catalog> {
        let res = self.cell.get_or_init(|| {
            let mut cat = Catalog::load_cached_for(&self.inst, self.cache_dir.as_deref())?;
            let probe_file = self
                .cache_dir
                .clone()
                .or_else(crate::probe::default_dir)
                .map(|d| crate::probe::cache_file(&d, &self.inst));
            if let Some(file) = probe_file {
                let probes = crate::probe::load(&file, &self.inst);
                if !probes.is_empty() {
                    cat.apply_probes(&probes);
                }
            }
            Ok(cat)
        });
        match res {
            Ok(cat) => Ok(cat),
            Err(e) => Err(VijeoError::Internal(e.to_string())),
        }
    }

    /// Returns the catalog only if it is already loaded in memory.
    pub fn get_if_loaded(&self) -> Option<&Catalog> {
        self.cell.get().and_then(|r| r.as_ref().ok())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedFamily {
    internal_name: String,
    name: String,
    default_model: Option<String>,
    model_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedModel {
    internal_name: String,
    name: String,
    hmi_type: String,
    family: String,
    family_name: Option<String>,
    display_units: Vec<String>,
    default_display: Option<String>,
    screen_width: Option<u32>,
    screen_height: Option<u32>,
    target_os: Option<String>,
    download_types: Vec<String>,
    somachine: bool,
    dual_ethernet: bool,
    required_key: u64,
    creatable: bool,
    probe: Option<ProbeOutcome>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CatalogCacheFile {
    schema_version: u32,
    product_version: String,
    frame_dir: PathBuf,
    stamp: String,
    families: Vec<CachedFamily>,
    models: Vec<CachedModel>,
    not_creatable: HashMap<String, String>,
    #[serde(default)]
    color_modes: HashMap<String, u16>,
}

fn parse_resolution_in_parens(unit: &str) -> Option<(u16, u16)> {
    let start = unit.rfind('(')?;
    let end = unit[start + 1..].find(')')?;
    let inner = &unit[start + 1..start + 1 + end];
    let (w, h) = inner.split_once('x').or_else(|| inner.split_once('X'))?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn read_catalog_cache(file: &Path, frame_dir: &Path, product_version: &str, stamp: &str) -> Option<Catalog> {
    let text = std::fs::read_to_string(file).ok()?;
    match serde_json::from_str::<CatalogCacheFile>(&text) {
        Ok(c)
            if c.schema_version == CACHE_SCHEMA_VERSION
                && c.product_version == product_version
                && crate::probe::same_dir(&c.frame_dir, frame_dir)
                && c.stamp == stamp =>
        {
            Some(Catalog {
                families: c
                    .families
                    .into_iter()
                    .map(|f| FamilyInfo { internal_name: f.internal_name, name: f.name, default_model: f.default_model, model_count: f.model_count })
                    .collect(),
                models: c
                    .models
                    .into_iter()
                    .map(|m| ModelInfo {
                        internal_name: m.internal_name,
                        name: m.name,
                        hmi_type: m.hmi_type,
                        family: m.family,
                        family_name: m.family_name,
                        display_units: m.display_units,
                        default_display: m.default_display,
                        screen_width: m.screen_width,
                        screen_height: m.screen_height,
                        target_os: m.target_os,
                        download_types: m.download_types,
                        somachine: m.somachine,
                        dual_ethernet: m.dual_ethernet,
                        required_key: m.required_key,
                        creatable: m.creatable,
                        probe: m.probe,
                    })
                    .collect(),
                not_creatable: c.not_creatable,
                color_modes: c.color_modes,
            })
        }
        Ok(_) => {
            tracing::debug!(file = %file.display(), "catalog cache is stale or from another installation");
            None
        }
        Err(e) => {
            tracing::warn!(file = %file.display(), "corrupt catalog cache, rebuilding: {e}");
            None
        }
    }
}

fn write_catalog_cache(file: &Path, frame_dir: &Path, product_version: &str, stamp: &str, cat: &Catalog) -> Result<(), String> {
    let payload = CatalogCacheFile {
        schema_version: CACHE_SCHEMA_VERSION,
        product_version: product_version.to_owned(),
        frame_dir: frame_dir.to_path_buf(),
        stamp: stamp.to_owned(),
        families: cat
            .families
            .iter()
            .map(|f| CachedFamily { internal_name: f.internal_name.clone(), name: f.name.clone(), default_model: f.default_model.clone(), model_count: f.model_count })
            .collect(),
        models: cat
            .models
            .iter()
            .map(|m| CachedModel {
                internal_name: m.internal_name.clone(),
                name: m.name.clone(),
                hmi_type: m.hmi_type.clone(),
                family: m.family.clone(),
                family_name: m.family_name.clone(),
                display_units: m.display_units.clone(),
                default_display: m.default_display.clone(),
                screen_width: m.screen_width,
                screen_height: m.screen_height,
                target_os: m.target_os.clone(),
                download_types: m.download_types.clone(),
                somachine: m.somachine,
                dual_ethernet: m.dual_ethernet,
                required_key: m.required_key,
                creatable: m.creatable,
                probe: m.probe,
            })
            .collect(),
        not_creatable: cat.not_creatable.clone(),
        color_modes: cat.color_modes.clone(),
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Splits internal model name and display unit from an `hmi_type` (any of its forms).
pub fn split_hmi_type(hmi_type: &str) -> (&str, Option<&str>) {
    let s = hmi_type.trim();
    let s = s.strip_prefix("Target=").map(|r| r.split(',').next().unwrap_or(r)).unwrap_or(s);
    match s.split_once(':') {
        Some((m, d)) => (m.trim(), Some(d.trim())),
        None => (s, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGETS: &str = r#"<?xml version="1.0"?>
<TargetList>
  <!-- <Target><Identity><InternalName>Old</InternalName></Identity><ModelList>Models_Old</ModelList></Target> -->
  <Target><Identity><InternalName>Target_HMIGTU</InternalName><Name>HMIGTU Series</Name></Identity>
    <DefaultModel>Model_HMIG3U</DefaultModel><ModelList>Models_HMIGTU</ModelList></Target>
  <Target><Identity><InternalName>Target_HMISTU</InternalName><Name>HMISTU Series</Name></Identity>
    <ModelList>Models_HMISTU</ModelList></Target>
</TargetList>"#;

    const GTU: &str = r#"<?xml version="1.0" encoding="utf-16"?>
<ModelList>
  <Model><Identity><InternalName>Model_HMIG3U</InternalName><Name>HMIG3U</Name><Target>Target_HMIGTU</Target></Identity>
    <SoMachine><TypeID>1</TypeID></SoMachine><Registration><RequiredKey>0</RequiredKey></Registration>
    <Display><DisplayUnits><DefaultDisplayUnit>1</DefaultDisplayUnit>
      <DisplayUnit><Name>HMIDT351 (800x480)</Name><ScreenWidth>800</ScreenWidth><ScreenHeight>480</ScreenHeight></DisplayUnit>
      <DisplayUnit><Name>HMIDT651 (1280x800)</Name><ScreenWidth>1280</ScreenWidth><ScreenHeight>800</ScreenHeight></DisplayUnit>
      <DisplayUnit><Name>HMIDT652 (1280x800)</Name><ScreenWidth>1280</ScreenWidth><ScreenHeight>800</ScreenHeight></DisplayUnit>
    </DisplayUnits></Display>
    <Ethernet><EthernetSupported>true</EthernetSupported><DualEthernetSupported>true</DualEthernetSupported></Ethernet>
    <Download><DownloadTypes><Ethernet>true</Ethernet><USB>false</USB></DownloadTypes><TargetOS>WinCE</TargetOS></Download></Model>
  <Model><Identity><InternalName>Model_HMIG5U</InternalName><Name>HMIG5U</Name></Identity>
    <Registration><RequiredKey>0</RequiredKey></Registration></Model>
</ModelList>"#;

    const STU: &str = r#"<ModelList>
  <!-- <Model><Identity><InternalName>Model_HMISTU855</InternalName></Identity></Model> -->
  <Model><Identity><InternalName>Model_HMIS5T</InternalName><Name>HMIS5T(HMIS65/S85)</Name></Identity><SoMachine/>
    <Registration><RequiredKey>512</RequiredKey></Registration><Display><ScreenWidth>800</ScreenWidth><ScreenHeight>480</ScreenHeight></Display></Model>
  <Model><Identity><InternalName>MODEL_EIPC</InternalName><Name>Easy iPC</Name></Identity><SoMachine/>
    <Registration><RequiredKey>268435456</RequiredKey></Registration></Model>
</ModelList>"#;

    const ORPHAN: &str = r#"<ModelList><Model><Identity><InternalName>Model_X</InternalName><Name>X</Name><Target>Target_X</Target></Identity><SoMachine/></Model></ModelList>"#;

    fn cat() -> Catalog {
        Catalog::from_xml(
            TARGETS,
            &[("Models_HMIGTU".into(), GTU.into()), ("Models_HMISTU".into(), STU.into()), ("Models_Orphan".into(), ORPHAN.into())],
        )
        .unwrap()
    }

    #[test]
    fn parses_families_and_models() {
        let c = cat();
        assert_eq!(c.families.len(), 2);
        assert_eq!(c.models.len(), 5);
        let g3u = c.by_internal("model_hmig3u").unwrap();
        assert_eq!(g3u.hmi_type, "Model_HMIG3U:HMIDT651 (1280x800)");
        assert_eq!(g3u.screen_width, Some(1280));
        assert_eq!(g3u.download_types, vec!["Ethernet"]);
        assert!(g3u.creatable);
        assert_eq!((c.dual_ethernet("Model_HMIG3U"), c.dual_ethernet("Model_HMIS5T"), c.dual_ethernet("Model_Nada")), (Some(true), Some(false), None));
        assert!(c.by_internal("Model_HMIG5U").unwrap().creatable, "no <SoMachine>: creatable via wizard");
        assert!(c.by_internal("Model_HMIS5T").unwrap().creatable, "512 covered by assumed license");
        assert!(!c.by_internal("MODEL_EIPC").unwrap().creatable, "separate license");
        let x = c.by_internal("Model_X").unwrap();
        assert!(!x.creatable && x.family == "Target_X", "disabled family");
        assert!(c.by_internal("Model_HMISTU855").is_none(), "commented out");
    }

    #[test]
    fn resolves_selectors() {
        let c = cat();
        let r = |m: &str, d: Option<&str>| c.resolve(&ModelSelector { model: m.into(), display: d.map(Into::into) });
        assert_eq!(r("Model_HMIS5T", None).unwrap().hmi_type, "Model_HMIS5T");
        assert_eq!(r("hmis65", None).unwrap().hmi_type, "Model_HMIS5T");
        assert_eq!(r("HMIG3U", Some("HMIDT351")).unwrap().hmi_type, "Model_HMIG3U:HMIDT351 (800x480)");
        assert_eq!(r("Model_HMIG3U:HMIDT351 (800x480)", None).unwrap().hmi_type, "Model_HMIG3U:HMIDT351 (800x480)");
        assert_eq!(r("HMIG3U", None).unwrap().hmi_type, "Model_HMIG3U:HMIDT651 (1280x800)");
        assert!(r("HMIG3U", Some("HMIDT65")).is_err(), "ambiguous prefix");
        assert!(r("HMIS5T", Some("X")).is_err(), "not modular");
        assert!(r("Easy iPC", None).is_err(), "not creatable");
        assert!(r("nada", None).is_err());
    }

    #[test]
    fn hmi_type_from_file() {
        let c = cat();
        assert_eq!(c.hmi_type_of("Model_HMIG3U", Some("800x480")), "Model_HMIG3U:HMIDT351 (800x480)");
        assert_eq!(c.hmi_type_of("Model_HMIG3U", Some("1280x800")), "Model_HMIG3U", "two displays with that resolution");
        assert_eq!(c.hmi_type_of("Model_HMIS5T", Some("800x480")), "Model_HMIS5T");
        assert_eq!(c.hmi_type_of("Model_Nope", None), "Model_Nope");
    }

    #[test]
    fn identifies_type_forms() {
        let c = cat();
        let m = c.identify("Target=Model_HMIS5T,Control=False").unwrap();
        assert_eq!(m.internal_name, "Model_HMIS5T");
        let m = c.identify("Model_HMIG3U:HMIDT351 (800x480)").unwrap();
        assert_eq!(m.display.as_deref(), Some("HMIDT351 (800x480)"));
        assert!(c.identify("Model_Nope").is_none());
    }

    #[test]
    fn probes_override_the_rule() {
        let mut c = cat();
        let probe = |name: &str, outcome, detail: Option<&str>| ModelProbe { internal_name: name.into(), hmi_type: name.into(), outcome, detail: detail.map(Into::into), duration_ms: 1 };
        c.apply_probes(&[
            probe("model_hmis5t", ProbeOutcome::Rejected, Some("not offered by wizard")),
            probe("MODEL_EIPC", ProbeOutcome::Created, None),
            probe("Model_HMIG5U", ProbeOutcome::Failed, Some("timeout")),
            probe("Model_Nada", ProbeOutcome::Created, None),
        ]);
        let m = |n: &str| c.by_internal(n).unwrap().clone();
        assert!(!m("Model_HMIS5T").creatable && m("Model_HMIS5T").probe == Some(ProbeOutcome::Rejected));
        assert!(m("MODEL_EIPC").creatable, "probe overrides assumed license");
        assert!(m("Model_HMIG5U").creatable && m("Model_HMIG5U").probe == Some(ProbeOutcome::Failed), "a failure does not change the rule");
        let err = c.resolve(&ModelSelector { model: "HMIS5T".into(), display: None }).unwrap_err().to_string();
        assert!(err.contains("--probe-models") && err.contains("not offered"), "{err}");
        assert!(c.resolve(&ModelSelector { model: "Easy iPC".into(), display: None }).is_ok());
    }

    #[test]
    fn filters() {
        let c = cat();
        assert_eq!(c.filter(&ModelFilter { creatable: Some(true), ..Default::default() }).len(), 3);
        assert_eq!(c.filter(&ModelFilter { family: Some("hmigtu series".into()), ..Default::default() }).len(), 2);
        assert_eq!(c.filter(&ModelFilter { text: Some("dt351".into()), ..Default::default() }).len(), 1);
    }

    #[test]
    fn disk_cache_roundtrip_and_invalidation() {
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-catcache-{}", std::process::id()));
        let frame = dir.join("Vijeo-Frame");
        let ti = frame.join("TargetInfo");
        std::fs::create_dir_all(&ti).unwrap();
        std::fs::write(ti.join("Targets.dat"), b"dummy-dat").unwrap();
        let stamp = crate::probe::catalog_stamp(&frame);
        assert!(!stamp.is_empty());

        let cache = dir.join("catalog-6.3.0.103.json");
        let original = cat();
        write_catalog_cache(&cache, &frame, "6.3.0.103", &stamp, &original).unwrap();

        // Cache hit with matching stamp, version, and directory.
        let loaded = Catalog::load_cached(&frame, Some(&cache), "6.3.0.103").unwrap();
        assert_eq!(loaded.families.len(), original.families.len());
        assert_eq!(loaded.models.len(), original.models.len());
        assert_eq!(loaded.by_internal("Model_HMIG3U").unwrap().hmi_type, "Model_HMIG3U:HMIDT651 (1280x800)");
        assert!(loaded.resolve(&ModelSelector { model: "Easy iPC".into(), display: None }).is_err());

        // Different version -> miss.
        assert!(read_catalog_cache(&cache, &frame, "6.3.0.104", &stamp).is_none());
        // Corrupt cache -> None (and load_cached falls back to Catalog::load).
        std::fs::write(&cache, "{corrupt json").unwrap();
        assert!(read_catalog_cache(&cache, &frame, "6.3.0.103", &stamp).is_none());

        // LazyCatalog with a valid cache does not require decryptable .dat files.
        write_catalog_cache(&cache, &frame, "6.3.0.103", &stamp, &original).unwrap();
        let inst = Installation { product_version: vijeo_core::Version::parse("6.3.0.103").unwrap(), frame_dir: frame.clone(), registry_key: String::new() };
        let lazy = LazyCatalog::new(inst, Some(dir.clone()));
        assert!(lazy.get_if_loaded().is_none());
        assert_eq!(lazy.get().unwrap().models.len(), original.models.len());
        assert!(lazy.get_if_loaded().is_some());

        // Change in TargetInfo invalidates the cache.
        std::fs::write(ti.join("Targets.dat"), b"changed-dat-content").unwrap();
        let new_stamp = crate::probe::catalog_stamp(&frame);
        assert_ne!(new_stamp, stamp);
        assert!(read_catalog_cache(&cache, &frame, "6.3.0.103", &new_stamp).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
