use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Features that a Vijeo version may or may not offer through its backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Create, open, save, and close `.vdz` projects.
    ProjectLifecycle,
    /// List, add, and delete targets.
    TargetManage,
    /// Build a project or target.
    Build,
    /// Export Project (`.vxml`) and read variables, panels, and actions from that XML.
    Reports,
    /// Variable existence and type lookup from the project XML.
    VariableLookup,
    /// HMI family and model catalog decrypted from the installation.
    ModelCatalog,
    /// Installed communication drivers (`HMI IO\*_PDL.dll`).
    DriverCatalog,
    /// Target drivers, equipment, and properties read from the `.vdz`.
    ProjectConfig,
    /// Target download IP and equipment addresses written to the `.vdz`.
    ConfigEdit,
    /// Variables, folders, UDTs, cross-references, and CSV import/export directly in the `.vdz`, without Vijeo.
    OfflineVariables,
    /// Panels, popups, folders, and graphical objects read/edited directly in the `.vdz`, without Vijeo.
    OfflinePanels,
    /// Offline rendering of panels from a `.vdz`/`.SwxCF` to SVG/PNG with layout issue detection.
    OfflineRender,
    /// Global/panel actions and target scripts read, edited, or recompiled directly in the `.vdz`.
    OfflineActions,
    /// Offline I/O Manager editing (drivers, equipment, scan groups, PLC Dialog Table) in the `.vdz`.
    OfflineIo,
    /// Offline subsystems (languages, resources, Toolchest, data files, function keys, peripherals, alarms, security, recipes, data logging).
    OfflineSubsystems,
    /// Offline static validation, diagnostics, diffing, unused audit, and rename/type/migration impact previews.
    OfflineValidation,
    /// Offline heartbeat/state simulation and invariant diagnosis (`vdz_simulate`).
    OfflineSimulation,
    /// Offline legacy project repair (`vdz_repair`).
    OfflineRepair,
    /// Offline target listing, cloning, and deletion (`vdz_target_lifecycle`).
    OfflineTargets,
    /// Offline executive overview, semantic diff, and Markdown documentation export.
    OfflineAnalysis,
    /// Atomic multi-step transactional offline batching (`vdz_batch`).
    OfflineBatch,
    /// Copy, rename, and send `.vdz` files to the Recycle Bin, without Vijeo.
    VdzFiles,
    /// Validate a `.vxml` file against the installation's `public.xsd`, without Vijeo.
    XmlValidate,
    /// Check project scripts (or a standalone snippet) against target variables and the script API.
    ScriptLint,
    /// Write a variable CSV for Vijeo's "Import Variables".
    VariableCsv,
    /// Convert recipes and data logs using `DataConverter.exe`.
    DataConvert,
    /// Open a panel in the Vijeo window of an open project (Navigator).
    PanelOpen,
    /// Create new base panels in an open project (New Panel in the Navigator).
    PanelCreate,
    /// Add communication drivers and equipment to a target in an open project (New Driver in the Navigator).
    EquipmentAdd,
    /// Rename and delete base panels and popup windows in an open project (Navigator).
    PanelManage,
    /// Import variables from a CSV into a target of an open project (Variables › Import Variables).
    VariableImport,
    /// Read, edit, and insert objects in base panels of an open project (via the Vijeo clipboard).
    PanelObjects,
    /// Parts from the installation's Toolchest.
    Toolchest,
}

impl Capability {
    /// Granular offline `.vdz`/`.SwxCF` domain capabilities.
    pub const OFFLINE_CAPABILITIES: [Capability; 12] = [
        Capability::OfflineVariables,
        Capability::OfflinePanels,
        Capability::OfflineRender,
        Capability::OfflineActions,
        Capability::OfflineIo,
        Capability::OfflineSubsystems,
        Capability::OfflineValidation,
        Capability::OfflineSimulation,
        Capability::OfflineRepair,
        Capability::OfflineTargets,
        Capability::OfflineAnalysis,
        Capability::OfflineBatch,
    ];

    pub const ALL: [Capability; 33] = [
        Capability::ProjectLifecycle,
        Capability::TargetManage,
        Capability::Build,
        Capability::Reports,
        Capability::VariableLookup,
        Capability::ModelCatalog,
        Capability::DriverCatalog,
        Capability::ProjectConfig,
        Capability::ConfigEdit,
        Capability::OfflineVariables,
        Capability::OfflinePanels,
        Capability::OfflineRender,
        Capability::OfflineActions,
        Capability::OfflineIo,
        Capability::OfflineSubsystems,
        Capability::OfflineValidation,
        Capability::OfflineSimulation,
        Capability::OfflineRepair,
        Capability::OfflineTargets,
        Capability::OfflineAnalysis,
        Capability::OfflineBatch,
        Capability::VdzFiles,
        Capability::XmlValidate,
        Capability::ScriptLint,
        Capability::VariableCsv,
        Capability::DataConvert,
        Capability::PanelOpen,
        Capability::PanelCreate,
        Capability::EquipmentAdd,
        Capability::PanelManage,
        Capability::VariableImport,
        Capability::PanelObjects,
        Capability::Toolchest,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Capability::ProjectLifecycle => "project_lifecycle",
            Capability::TargetManage => "target_manage",
            Capability::Build => "build",
            Capability::Reports => "reports",
            Capability::VariableLookup => "variable_lookup",
            Capability::ModelCatalog => "model_catalog",
            Capability::DriverCatalog => "driver_catalog",
            Capability::ProjectConfig => "project_config",
            Capability::ConfigEdit => "config_edit",
            Capability::OfflineVariables => "offline_variables",
            Capability::OfflinePanels => "offline_panels",
            Capability::OfflineRender => "offline_render",
            Capability::OfflineActions => "offline_actions",
            Capability::OfflineIo => "offline_io",
            Capability::OfflineSubsystems => "offline_subsystems",
            Capability::OfflineValidation => "offline_validation",
            Capability::OfflineSimulation => "offline_simulation",
            Capability::OfflineRepair => "offline_repair",
            Capability::OfflineTargets => "offline_targets",
            Capability::OfflineAnalysis => "offline_analysis",
            Capability::OfflineBatch => "offline_batch",
            Capability::VdzFiles => "vdz_files",
            Capability::XmlValidate => "xml_validate",
            Capability::ScriptLint => "script_lint",
            Capability::VariableCsv => "variable_csv",
            Capability::DataConvert => "data_convert",
            Capability::PanelOpen => "panel_open",
            Capability::PanelCreate => "panel_create",
            Capability::EquipmentAdd => "equipment_add",
            Capability::PanelManage => "panel_manage",
            Capability::VariableImport => "variable_import",
            Capability::PanelObjects => "panel_objects",
            Capability::Toolchest => "toolchest",
        }
    }
}

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CapabilityState {
    Supported,
    /// Exists but requires enabling a configuration option.
    Gated { option: String },
    Unsupported { reason: String },
}

/// State of each capability in a backend. Any omitted capability is considered unsupported.
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct CapabilitySet(BTreeMap<Capability, CapabilityState>);

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, cap: Capability, state: CapabilityState) -> Self {
        self.0.insert(cap, state);
        self
    }

    pub fn supported(self, cap: Capability) -> Self {
        self.with(cap, CapabilityState::Supported)
    }

    pub fn unsupported(self, cap: Capability, reason: impl Into<String>) -> Self {
        self.with(cap, CapabilityState::Unsupported { reason: reason.into() })
    }

    pub fn state(&self, cap: Capability) -> CapabilityState {
        self.0
            .get(&cap)
            .cloned()
            .unwrap_or_else(|| CapabilityState::Unsupported { reason: "not implemented in this backend".into() })
    }

    pub fn is_supported(&self, cap: Capability) -> bool {
        matches!(self.0.get(&cap), Some(CapabilityState::Supported))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Capability, &CapabilityState)> {
        self.0.iter().map(|(c, s)| (*c, s))
    }
}
