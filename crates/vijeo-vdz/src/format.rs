//! `.SwxCF` binary format inspection and centralized schema-version registry for Vijeo-Designer 6.x.
//!
//! Every `.SwxCF` OLE compound file carries a root `/Version` stream recording the exact
//! Vijeo-Designer version that created and last saved the project:
//!
//! ```text
//! /Version (68 bytes, little-endian)
//!   0x00  u32   record_version (4)
//!   0x04  4×u32 created_version (major, minor, patch, build)
//!   0x14  4×u32 saved_version   (major, minor, patch, build)
//!   0x24  u32   save_counter
//!   0x28  u32   timestamp_count (2)
//!   0x2C  ...   created / modified timestamps
//! ```
//!
//! This module decodes `/Version` and centralizes the binary stream and widget class versions
//! verified against Vijeo-Designer 6.3 so future 6.2 / 6.4 integrations can dispatch or report
//! exact schema-version deltas cleanly.

use serde::{Deserialize, Serialize};
use vijeo_core::Version;

use crate::swx::{self, Cfb};

/// Known Vijeo-Designer 6.x file-format families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatFamily {
    Vd61,
    Vd62,
    Vd63,
    Vd64,
    Other,
}

impl FormatFamily {
    pub const fn from_version(v: Version) -> Self {
        match (v.major, v.minor) {
            (6, 1) => Self::Vd61,
            (6, 2) => Self::Vd62,
            (6, 3) => Self::Vd63,
            (6, 4) => Self::Vd64,
            _ => Self::Other,
        }
    }
}

/// Binary stream and widget class versions expected by a Vijeo-Designer 6.x format family.
///
/// Each field corresponds to the leading `u32` serialization version stored in `.SwxCF`
/// compound-file streams or MFC `CObject` widget payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BinarySchemaVersions {
    pub label: &'static str,
    // Project / target streams
    pub version_record: u32,
    pub tagdb_header: u32,
    pub driver_config: u32,
    pub protocol_config: u32,
    pub scan_group: u32,
    pub action_record: u32,
    // Widget class versions
    pub switch: u32,
    pub lamp: u32,
    pub data_display: u32,
    pub widget_action: u32,
    pub anim_manager: u32,
    pub anim_expr: u32,
    pub bar_graph: u32,
    pub meter: u32,
    pub trend_graph: u32,
    pub trend_channel: u32,
    pub trend_axis_style: u32,
    pub alarm_summary: u32,
    pub image: u32,
    pub native_list: u32,
    pub smart_item: u32,
    pub smart_placeholder: u32,
    pub smart_prop: u32,
}

/// Binary schema versions verified against Vijeo-Designer 6.3 (`6.3.0.103`).
pub const VD63_SCHEMA: BinarySchemaVersions = BinarySchemaVersions {
    label: "6.3",
    version_record: 4,
    tagdb_header: 8,
    driver_config: 6,
    protocol_config: 10,
    scan_group: 4,
    action_record: 6,
    switch: 6,
    lamp: 2,
    data_display: 8,
    widget_action: 7,
    anim_manager: 3,
    anim_expr: 0x3F3,
    bar_graph: 3,
    meter: 3,
    trend_graph: 3,
    trend_channel: 3,
    trend_axis_style: 4,
    alarm_summary: 34,
    image: 15,
    native_list: 3,
    smart_item: 10,
    smart_placeholder: 9,
    smart_prop: 5,
};

/// Decoded root `/Version` stream from a `.SwxCF` compound file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwxVersionStream {
    pub record_version: u32,
    pub created_version: Version,
    pub saved_version: Version,
    pub save_counter: Option<u32>,
}

/// Decodes the raw bytes of a `.SwxCF` `/Version` stream.
pub fn parse_version_stream(bytes: &[u8]) -> Option<SwxVersionStream> {
    if bytes.len() < 36 {
        return None;
    }
    let u = |off: usize| -> u32 { u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) };
    let ver = |off: usize| -> Option<Version> {
        let major = u16::try_from(u(off)).ok()?;
        let minor = u16::try_from(u(off + 4)).ok()?;
        let patch = u16::try_from(u(off + 8)).ok()?;
        let build = u16::try_from(u(off + 12)).ok()?;
        (major > 0 && major < 100).then_some(Version::new(major, minor, patch, build))
    };
    let record_version = u(0);
    let created_version = ver(4)?;
    let saved_version = ver(20)?;
    let save_counter = (bytes.len() >= 40).then(|| u(36));
    Some(SwxVersionStream {
        record_version,
        created_version,
        saved_version,
        save_counter,
    })
}

/// Format/version metadata extracted from a `.SwxCF` without opening Vijeo-Designer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwxFormatInfo {
    /// Decoded `/Version` stream (`created_version` and `saved_version`), if present.
    pub version_stream: Option<SwxVersionStream>,
    /// Vijeo-Designer version that last saved the project (`version_stream.saved_version`).
    pub saved_version: Option<Version>,
    /// Vijeo-Designer version that originally created the project (`version_stream.created_version`).
    pub created_version: Option<Version>,
    /// Format family derived from `saved_version`.
    pub family: Option<FormatFamily>,
    /// Leading `u32` header version of `/Services/TagDatabase` (8 in VD 6.2/6.3).
    pub tagdb_version: Option<u32>,
    /// Number of target storages found under `/Targets`.
    pub target_count: usize,
}

/// Inspects format/version headers of an already-opened `.SwxCF` compound file.
pub fn inspect_swx_format(c: &mut Cfb) -> SwxFormatInfo {
    let target_count = swx::target_storages(c).len();
    let version_stream = swx::stream(c, "/Version").and_then(|b| parse_version_stream(&b));
    let saved_version = version_stream.map(|v| v.saved_version);
    let created_version = version_stream.map(|v| v.created_version);
    let family = saved_version.map(FormatFamily::from_version);

    let tagdb_version = swx::stream(c, "/Services/TagDatabase")
        .filter(|b| b.len() >= 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));

    SwxFormatInfo {
        version_stream,
        saved_version,
        created_version,
        family,
        tagdb_version,
        target_count,
    }
}

/// Formats an actionable error when a `.SwxCF` stream or widget class carries a binary version
/// not yet supported by the current schema table.
pub fn unsupported_binary_version(component: &str, found: u32, expected: u32) -> String {
    format!(
        "{component}: unsupported binary version {found} (expected {expected} for Vijeo-Designer {}); \
         this project may have been created with a different Vijeo-Designer version (e.g. 6.2 or 6.4)",
        VD63_SCHEMA.label
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn schema_constants_match_widget_modules() {
        assert_eq!(VD63_SCHEMA.switch, crate::widgets::switch::SWITCH_VERSION);
        assert_eq!(VD63_SCHEMA.lamp, crate::widgets::lamp::LAMP_VERSION);
        assert_eq!(VD63_SCHEMA.data_display, crate::widgets::display::DD_VERSION);
        assert_eq!(VD63_SCHEMA.widget_action, crate::widgets::action::ACTION_VERSION);
        assert_eq!(VD63_SCHEMA.anim_manager, crate::widgets::anim::MANAGER_VERSION);
        assert_eq!(VD63_SCHEMA.anim_expr, crate::widgets::anim::EXPR_VERSION);
        assert_eq!(VD63_SCHEMA.smart_item, crate::widgets::smartobj::ITEM_VERSION);
        assert_eq!(VD63_SCHEMA.smart_placeholder, crate::widgets::smartobj::PLACEHOLDER_VERSION);
        assert_eq!(VD63_SCHEMA.smart_prop, crate::widgets::smartobj::PROP_VERSION);
    }

    #[test]
    fn format_family_mapping() {
        assert_eq!(FormatFamily::from_version(Version::new(6, 1, 4, 257)), FormatFamily::Vd61);
        assert_eq!(FormatFamily::from_version(Version::new(6, 2, 2, 244)), FormatFamily::Vd62);
        assert_eq!(FormatFamily::from_version(Version::new(6, 3, 0, 103)), FormatFamily::Vd63);
        assert_eq!(FormatFamily::from_version(Version::new(6, 4, 0, 1)), FormatFamily::Vd64);
        assert_eq!(FormatFamily::from_version(Version::new(5, 1, 0, 0)), FormatFamily::Other);
    }

    #[test]
    fn parses_synthetic_version_stream() {
        let mut raw = Vec::new();
        for n in [4u32, 6, 2, 2, 244, 6, 4, 0, 12, 42] {
            raw.extend_from_slice(&n.to_le_bytes());
        }
        let parsed = parse_version_stream(&raw).expect("valid /Version");
        assert_eq!(parsed.record_version, 4);
        assert_eq!(parsed.created_version, Version::new(6, 2, 2, 244));
        assert_eq!(parsed.saved_version, Version::new(6, 4, 0, 12));
        assert_eq!(parsed.save_counter, Some(42));
        assert!(parse_version_stream(&raw[..20]).is_none());
    }

    #[test]
    fn inspect_corpus_vdz_headers() {
        let vd63_sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/McpAlarmas.vdz");
        if vd63_sample.is_file() {
            let mut c = swx::open_vdz(&vd63_sample).expect("open McpAlarmas.vdz");
            let info = inspect_swx_format(&mut c);
            assert_eq!(info.created_version, Some(Version::new(6, 3, 0, 103)));
            assert_eq!(info.saved_version, Some(Version::new(6, 3, 0, 103)));
            assert_eq!(info.family, Some(FormatFamily::Vd63));
            assert_eq!(info.tagdb_version, Some(VD63_SCHEMA.tagdb_header));
            assert_eq!(info.target_count, 1);
        }

        let vd62_sample = Path::new(r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz");
        if vd62_sample.is_file() {
            let mut c = swx::open_vdz(vd62_sample).expect("open Compact_Modbus.vdz");
            let info = inspect_swx_format(&mut c);
            assert_eq!(info.created_version, Some(Version::new(6, 1, 4, 257)));
            assert_eq!(info.saved_version, Some(Version::new(6, 2, 2, 244)));
            assert_eq!(info.family, Some(FormatFamily::Vd62));
            assert_eq!(info.tagdb_version, Some(VD63_SCHEMA.tagdb_header));
            assert_eq!(info.target_count, 1);
        }
    }
}
