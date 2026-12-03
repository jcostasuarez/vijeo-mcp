//! Animations on a Vijeo-Designer 6.3 graphical object (clipboard format, `ObjectData`).
//!
//! Stored in the common header **extension** (`BaseObject.dll`): after the flags byte (bit 0 = extension present)
//! and before the `0x1CED50DA` marker. Written by `AnimationMgrObject` (`AnimationManager.dll`, `IPersistStream::Save`):
//!
//! ```text
//! u32 3                                   manager version
//! { u32 n · class GUID (16 B) · n B }*    one per animation, in slot order (see `Kind`)
//! u32 0                                   terminator
//! ```
//!
//! Each animation's `n` bytes are produced by the MFC control's (`.ocx`) `DoPropExchange` over a `CArchive`
//! (`CArchivePropExchange`): u32 version (`ExchangeVersion`), `PX_Bool` = u8, `PX_Short` = i16, `PX_Long` = u32,
//! `PX_Double` = f64, `PX_String` = MFC CString, and `CExpression::DoExpressionPropExchange` (see `Expr`).
//! Controls that call `COleControl::DoPropExchange` prepend the OLE extent (see `Extent`).
//! The manager does not skip to the end of the block after loading an animation, so the payload must be exact.
//!
//! Std-only; uses `super::bin` (Reader/Writer).

use std::collections::BTreeMap;

use super::bin::{Reader, Writer, R};
use super::expr::{compile_cond_parts, compile_value_parts_with, extract_raw_vars, format_raw_ui, is_valid_var_path, replace_in_raw_links, ValueKind};
use crate::objects::Node;

pub const MANAGER_VERSION: u32 = 3;
pub const EXPR_VERSION: u32 = 0x3F3;
pub const MARKER: u32 = 0x1CED50DA;
/// Extension with no animations (manager present and empty), the usual form on unanimated objects.
pub const EMPTY_EXT: [u8; 8] = [3, 0, 0, 0, 0, 0, 0, 0];

pub type Guid = [u8; 16];

/// Converts `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` to its 16 stream bytes (Data1, Data2, Data3 little-endian).
pub fn guid(s: &str) -> Guid {
    let h: Vec<u8> = s
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_digit(16).unwrap() as u8)
        .collect();
    assert_eq!(h.len(), 32, "malformed GUID: {s}");
    let mut b = [0u8; 16];
    for i in 0..16 {
        b[i] = h[2 * i] << 4 | h[2 * i + 1];
    }
    let mut g = b;
    g[0..4].copy_from_slice(&[b[3], b[2], b[1], b[0]]);
    g[4..6].copy_from_slice(&[b[5], b[4]]);
    g[6..8].copy_from_slice(&[b[7], b[6]]);
    g
}

pub fn guid_str(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        u32::from_le_bytes([g[0], g[1], g[2], g[3]]),
        u16::from_le_bytes([g[4], g[5]]),
        u16::from_le_bytes([g[6], g[7]]),
        g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

// ---------------------------------------------------------------------------------------------------------------
// Classes (manager slots)
// ---------------------------------------------------------------------------------------------------------------

/// The 10 manager slots, in serialized order (`AnimationManager.dll` table, names from
/// `HKLM\SOFTWARE\[WOW6432Node\]Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Vijeo-Designer63\GraphicalEditor\Animations`).
/// At most one animation of each kind per object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Color = 0,
    Fill = 1,
    Size = 2,
    /// No class registered in 6.3.
    Slider = 3,
    Position = 4,
    Rotate = 5,
    Touch = 6,
    Value = 7,
    Visibility = 8,
    SmartObject = 9,
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Kind::Color,
        Kind::Fill,
        Kind::Size,
        Kind::Slider,
        Kind::Position,
        Kind::Rotate,
        Kind::Touch,
        Kind::Value,
        Kind::Visibility,
        Kind::SmartObject,
    ];

    pub fn slot(self) -> usize {
        self as usize
    }

    /// GUID as written in the stream (already mapped by `CPFUtility::CLSIDReverseLookup`).
    pub fn guid_str(self) -> Option<&'static str> {
        Some(match self {
            Kind::Color => "{67888E8D-9486-4065-A5D5-31B725501695}",
            Kind::Fill => "{5626009D-9182-495C-B817-1164423C2A7C}",
            Kind::Size => "{11CC3AEA-E3EC-41F2-BBA3-A3DF553DFDAC}",
            Kind::Slider => return None,
            Kind::Position => "{23FFD5F6-7A66-4F71-99BA-66404EC9D0F3}",
            Kind::Rotate => "{372D2B71-1692-49E5-AB9B-49E320D6F8D6}",
            Kind::Touch => "{765B4F06-4A94-400A-85A7-20BC624D09BB}",
            Kind::Value => "{49B52EE2-DAB7-4D8A-BC69-417CD9037A61}",
            Kind::Visibility => "{521E8F5F-A2C3-4814-A903-A78A52A9C720}",
            Kind::SmartObject => "{ED248C23-F5AE-4FBB-BD00-811BA61B3B05}",
        })
    }

    pub fn guid(self) -> Option<Guid> {
        self.guid_str().map(guid)
    }

    pub fn from_guid(g: &Guid) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.guid().as_ref() == Some(g))
    }

    /// Version written by Vijeo 6.3 (`ExchangeVersion`); `None` if untyped.
    pub fn version(self) -> Option<u32> {
        Some(match self {
            Kind::Color => 9,
            Kind::Fill => 5,
            Kind::Size => 4,
            Kind::Position => 4,
            Kind::Rotate => 4,
            Kind::Value => 7,
            Kind::Visibility => 4,
            Kind::SmartObject => 1,
            _ => return None,
        })
    }

    /// Closest XML element name (`public.xsd`).
    pub fn xml_name(self) -> &'static str {
        match self {
            Kind::Color => "ForeColorAnimation/BackColorAnimation/LineColorAnimation/StateColorAnimation",
            Kind::Fill => "FillAnimation",
            Kind::Size => "SizeAnimation",
            Kind::Slider => "-",
            Kind::Position => "PositionAnimation",
            Kind::Rotate => "RotateAnimation",
            Kind::Touch => "TouchAnimation",
            Kind::Value => "ValueAnimation",
            Kind::Visibility => "VisibilityAnimation",
            Kind::SmartObject => "SmartObject",
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// PX_* primitives over CArchive
// ---------------------------------------------------------------------------------------------------------------

fn rbool(r: &mut Reader) -> R<bool> {
    let at = r.p;
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        v => Err(format!("PX_Bool unexpected value {v} at {at:#x}")),
    }
}

fn wbool(w: &mut Writer, v: bool) {
    w.u8(v as u8);
}

/// OLE extent written by controls that call `COleControl::DoPropExchange` (Color, Size, Position,
/// Value): `PX_Long _ExtentX`, `PX_Long _ExtentY` (HIMETRIC), and `PX_ULong _StockProps` (always 0: no stock
/// properties; if non-zero, the animation is kept as raw bytes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    pub cx: i32,
    pub cy: i32,
}

impl Extent {
    /// 100 x 50 px: default control size, present on every sample in the corpus.
    pub const DEFAULT: Extent = Extent { cx: 2646, cy: 1323 };

    fn read(r: &mut Reader) -> R<Extent> {
        let cx = r.i32()?;
        let cy = r.i32()?;
        let at = r.p;
        let stock = r.u32()?;
        if stock != 0 {
            return Err(format!("non-zero stock properties {stock:#x} at {at:#x}"));
        }
        Ok(Extent { cx, cy })
    }

    fn write(&self, w: &mut Writer) {
        w.i32(self.cx);
        w.i32(self.cy);
        w.u32(0);
    }
}

impl Default for Extent {
    fn default() -> Self {
        Extent::DEFAULT
    }
}

// ---------------------------------------------------------------------------------------------------------------
// CExpression in CArchive form (CExpression::DoExpressionPropExchange, version 0x3F3)
// ---------------------------------------------------------------------------------------------------------------

/// Variable reference or expression as serialized by `CExpression::DoExpressionPropExchange` into a CArchive.
/// Same fields as `CExpression::Save` (BSTR), but using CString, with `PlaceHolderFlagValue` and the
/// placeholder map length stored as i16.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// `RawString`: `{F,2:2.<id>,Folder}.{T,2:2.<id>,Var}` (with `$...$` around struct placeholders).
    pub raw: String,
    /// `BuildString`: compiled form, e.g. `(TagDB.X.getIntValue(0) != 0)`.
    pub build: String,
    /// `CfgBuildString`: normally identical to `build` (for constants, sometimes leftover from another expression).
    pub cfg_build: String,
    /// `ValidBuild`: 0 compiled; -1 (and 1) uncompiled/unused.
    pub valid_build: i16,
    /// `ExpressionDataType`: 0x02 bit, 0x10, 0x20 boolean, 0x40 integer, 0x80 float, ...
    pub data_type: u32,
    /// `ExpressionType`: 2 destination, 4 value, 5 constant, 8 condition, 0x1005 display value, ...
    pub expr_type: u32,
    /// `LiteralExprType`: 2 variable ref, 1 compiled literal, 0x20 empty or uncompiled literal.
    pub literal_type: u32,
    /// `m_mUsedTagName`: referenced variables (`Folder.Var\n`).
    pub used_tags: String,
    /// `m_mTagListForCGDependence` (`TagDB.Folder.Var\n`).
    pub cg_dependence: String,
    /// `m_mArrayTagListForCGDataQuality`.
    pub cg_array_quality: String,
    /// `m_mSingleTagListForCGDataQuality` (`TagDB.Folder.Var\n`).
    pub cg_single_quality: String,
    /// `m_mArrayTagNameList`.
    pub array_tags: String,
    /// `m_mRealArrayTagNameList`.
    pub real_array_tags: String,
    /// `m_mArrayIndexStringList`.
    pub array_index: String,
    /// `LastValidatedExprDataType`.
    pub last_validated_type: u32,
    /// `PlaceHolderFlagValue` (expression flags byte; 0x06 / 0x26 / 0x36 / 0x46 / 0x66 / 0x76 / 0x86 in the corpus).
    pub ph_flags: u16,
    /// Placeholder map (`$...$`): `(raw_placeholder, description)`.
    pub placeholders: Vec<(String, String)>,
}

impl Expr {
    pub fn read(r: &mut Reader) -> R<Expr> {
        r.expect_u32(EXPR_VERSION, "CExpression")?;
        let raw = r.cstring()?;
        let build = r.cstring()?;
        let cfg_build = r.cstring()?;
        let valid_build = r.i16()?;
        let data_type = r.u32()?;
        let expr_type = r.u32()?;
        let literal_type = r.u32()?;
        let used_tags = r.cstring()?;
        let cg_dependence = r.cstring()?;
        let cg_array_quality = r.cstring()?;
        let cg_single_quality = r.cstring()?;
        let array_tags = r.cstring()?;
        let real_array_tags = r.cstring()?;
        let array_index = r.cstring()?;
        let last_validated_type = r.u32()?;
        let ph_flags = r.u16()?;
        let at = r.p;
        let n = r.i16()?;
        if !(0..=256).contains(&n) {
            return Err(format!("placeholder map has {n} entries at {at:#x}"));
        }
        let mut placeholders = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let k = r.cstring()?;
            let v = r.cstring()?;
            placeholders.push((k, v));
        }
        Ok(Expr {
            raw,
            build,
            cfg_build,
            valid_build,
            data_type,
            expr_type,
            literal_type,
            used_tags,
            cg_dependence,
            cg_array_quality,
            cg_single_quality,
            array_tags,
            real_array_tags,
            array_index,
            last_validated_type,
            ph_flags,
            placeholders,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(EXPR_VERSION);
        w.cstring(&self.raw);
        w.cstring(&self.build);
        w.cstring(&self.cfg_build);
        w.i16(self.valid_build);
        w.u32(self.data_type);
        w.u32(self.expr_type);
        w.u32(self.literal_type);
        for s in [
            &self.used_tags,
            &self.cg_dependence,
            &self.cg_array_quality,
            &self.cg_single_quality,
            &self.array_tags,
            &self.real_array_tags,
            &self.array_index,
        ] {
            w.cstring(s);
        }
        w.u32(self.last_validated_type);
        w.u16(self.ph_flags);
        w.i16(self.placeholders.len() as i16);
        for (k, v) in &self.placeholders {
            w.cstring(k);
            w.cstring(v);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    // --- Constructors (values copied from corpus expressions; see NOTAS) ---------------------------------------

    /// Unused slot, as written by Vijeo: only data type and usage (`ValidBuild` -1, `LiteralExprType`
    /// and `LastValidatedExprDataType` 0x20). `PlaceHolderFlagValue` 0x06: high nibble varies randomly in the corpus.
    pub fn unused(data_type: u32, expr_type: u32) -> Expr {
        Expr {
            raw: String::new(),
            build: String::new(),
            cfg_build: String::new(),
            valid_build: -1,
            data_type,
            expr_type,
            literal_type: 0x20,
            used_tags: String::new(),
            cg_dependence: String::new(),
            cg_array_quality: String::new(),
            cg_single_quality: String::new(),
            array_tags: String::new(),
            real_array_tags: String::new(),
            array_index: String::new(),
            last_validated_type: 0x20,
            ph_flags: 0x06,
            placeholders: Vec::new(),
        }
    }

    /// Unused condition (blink disabled, `InterlockTag`, ...): dt 0x20, et 8.
    pub fn unused_cond() -> Expr {
        Expr::unused(0x20, 8)
    }

    /// Unused numeric control (disabled position/size/fill axis): dt 0x40, et 4.
    pub fn unused_value() -> Expr {
        Expr::unused(0x40, 4)
    }

    /// Compiled numeric constant (active axis ranges, angles): `ValidBuild` 0, dt 0x40, et 5, lt 1,
    /// raw = build = `CfgBuildString` (in the corpus the latter is often leftover from a previous expression).
    pub fn number(v: f64) -> Expr {
        let s = fmt_num(v);
        let mut e = Expr::unused(0x40, 5);
        e.raw = s.clone();
        e.build = s.clone();
        e.cfg_build = s;
        e.valid_build = 0;
        e.literal_type = 1;
        e.last_validated_type = 0x40;
        e
    }

    /// Uncompiled constant (disabled axis ranges: "0", "100"): raw only, `ValidBuild` -1, lt 0x20.
    pub fn number_unbuilt(v: f64) -> Expr {
        let mut e = Expr::unused(0x40, 5);
        e.raw = fmt_num(v);
        e
    }

    /// State value for a color animation ("0", "1", ...): raw only, `ValidBuild` -1, lt 1, lv 0x40.
    pub fn state_value(v: f64) -> Expr {
        let mut e = Expr::unused(0x40, 5);
        e.raw = fmt_num(v);
        e.literal_type = 1;
        e.last_validated_type = 0x40;
        e
    }

    /// Reference to a variable (`Folder.Sub.Var`) for the given usage. IDs in raw form are 0: Vijeo
    /// re-links by name on paste (verified on switch BSTR expressions, not yet on these).
    pub fn var(path: &str, u: Use) -> Expr {
        Expr::var_raw(&raw_ref(path), path, u)
    }

    /// Like `var`, with an already-built raw string (e.g. `raw_ref_member`); `path` is the dotted name.
    pub fn var_raw(raw: &str, path: &str, u: Use) -> Expr {
        let tag = format!("TagDB.{path}");
        let (build, dt, et) = match u {
            Use::Cond => (format!("({tag}.getIntValue(0) != 0)"), 0x20, 8),
            Use::Int => (format!("({tag}.getIntValue(0))"), 0x40, 4),
            Use::Float => (format!("({tag}.getFloatValue(0))"), 0x80, 4),
            Use::Range => (format!("({tag}.getIntValue(0))"), 0x40, 5),
        };
        let mut e = Expr::unused(dt, et);
        e.raw = raw.to_string();
        e.cfg_build = build.clone();
        e.build = build;
        e.valid_build = 0;
        e.literal_type = 2;
        e.used_tags = format!("{path}\n");
        e.cg_dependence = format!("{tag}\n");
        e.cg_single_quality = format!("{tag}\n");
        e.last_validated_type = dt;
        e
    }

    /// Bit destination reference for `TouchAnimation` bit operations (`Touch.ocx`):
    /// `build = "TagDB.<path>"`, `data_type = 0x406`, `expr_type = 2`, `literal_type = 2`,
    /// `last_validated_type = 2` (verified byte-for-byte against real Vijeo 6.3 `.vdz` corpus).
    pub fn bit_dest(path: &str) -> Expr {
        let tag = format!("TagDB.{path}");
        let mut e = Expr::unused(0x406, 2);
        e.raw = raw_ref(path);
        e.build = tag.clone();
        e.cfg_build = tag.clone();
        e.valid_build = 0;
        e.literal_type = 2;
        e.used_tags = format!("{path}\n");
        e.cg_dependence = format!("{tag}\n");
        e.cg_single_quality = format!("{tag}\n");
        e.last_validated_type = 2;
        e
    }

    /// Word destination reference for `TouchAnimation` word operations (`Touch.ocx`):
    /// `build = "TagDB.<path>"`, `data_type = 0x40`, `expr_type = 2`, `literal_type = 2`,
    /// `last_validated_type = 0x40`.
    pub fn word_dest(path: &str) -> Expr {
        let tag = format!("TagDB.{path}");
        let mut e = Expr::unused(0x40, 2);
        e.raw = raw_ref(path);
        e.build = tag.clone();
        e.cfg_build = tag.clone();
        e.valid_build = 0;
        e.literal_type = 2;
        e.used_tags = format!("{path}\n");
        e.cg_dependence = format!("{tag}\n");
        e.cg_single_quality = format!("{tag}\n");
        e.last_validated_type = 0x40;
        e
    }

    /// Pre-compiled composite expression (`LiteralExprType` 8), matching corpus examples: `raw` with variables as
    /// `{T,2:2.0,Var}`, `build` compiled (`(TagDB.X.getIntValue(0) != 0)` for boolean,
    /// `(TagDB.X.getIntValue(0))` inside a comparison, leading `!` for negation), and `vars` listing each used
    /// variable (`Folder.Var`) once. Corpus example: raw `{F,..}.{T,..,iPopupControl}==1`,
    /// build `(TagDB.MyController.LXM28.iPopupControl.getIntValue(0))==1`.
    pub fn composite(raw: &str, build: &str, vars: &[&str], data_type: u32, expr_type: u32) -> Expr {
        let mut e = Expr::unused(data_type, expr_type);
        e.raw = raw.to_string();
        e.build = build.to_string();
        e.cfg_build = build.to_string();
        e.valid_build = 0;
        e.literal_type = 8;
        e.used_tags = vars.iter().map(|v| format!("{v}\n")).collect();
        e.cg_dependence = vars.iter().map(|v| format!("TagDB.{v}\n")).collect();
        e.cg_single_quality = e.cg_dependence.clone();
        e.last_validated_type = data_type;
        e
    }

    /// Free-form uncompiled expression (`raw` in editor syntax, with variables as `{T,2:2.0,Var}`;
    /// see `raw_ref`). Matches slots Vijeo has not validated yet (`ValidBuild` -1, no build string).
    /// Unverified in Vijeo whether it compiles on paste or on project build.
    pub fn expression(raw: &str, data_type: u32, expr_type: u32) -> Expr {
        let mut e = Expr::unused(data_type, expr_type);
        e.raw = raw.to_string();
        e
    }

    /// Parses and compiles a boolean/comparison condition expression (`"HMI_Local_SET == 3"`,
    /// `"!Folder.xErr"`, `"(A && B == 0) || C"`) into an `anim::Expr` (`dt 0x20, et 8, lt 2|8`).
    pub fn parse_cond(input: &str) -> R<Expr> {
        let c = compile_cond_parts(input)?;
        let mut e = Expr::unused_cond();
        e.raw = c.raw;
        e.build = c.compiled.clone();
        e.cfg_build = c.compiled;
        e.valid_build = 0;
        e.literal_type = if c.is_single_var { 2 } else { 8 };
        e.used_tags = c.vars.iter().map(|v| format!("{v}\n")).collect();
        e.cg_dependence = c.vars.iter().map(|v| format!("TagDB.{v}\n")).collect();
        e.cg_single_quality = e.cg_dependence.clone();
        e.last_validated_type = 0x20;
        Ok(e)
    }

    /// Parses and compiles a value expression (`Int`, `Float`, or `String`) into an `anim::Expr`
    /// (`et = 4`, `dt = 0x40|0x80|0x100`, `lt = 2|1|8`, `valid_build = 0`).
    pub fn parse_value(input: &str, kind: ValueKind) -> R<Expr> {
        Self::parse_value_with(input, kind, |_| kind == ValueKind::Float)
    }

    /// Like [`Expr::parse_value`], accepting `is_float_var` so mixed integer/real expressions
    /// compile each variable with `.getFloatValue(0)` / `.getIntValue(0)`.
    pub fn parse_value_with(input: &str, kind: ValueKind, is_float_var: impl Fn(&str) -> bool) -> R<Expr> {
        let c = compile_value_parts_with(input, kind, is_float_var)?;
        let dt = match kind {
            ValueKind::Int => 0x40,
            ValueKind::Float => 0x80,
            ValueKind::String => 0x100,
        };
        let mut e = Expr::unused(dt, 4);
        e.raw = c.raw;
        e.build = c.compiled.clone();
        e.cfg_build = c.compiled;
        e.valid_build = 0;
        e.literal_type = if c.is_single_var {
            2
        } else if c.vars.is_empty() {
            1
        } else {
            8
        };
        e.used_tags = c.vars.iter().map(|v| format!("{v}\n")).collect();
        e.cg_dependence = c.vars.iter().map(|v| format!("TagDB.{v}\n")).collect();
        e.cg_single_quality = e.cg_dependence.clone();
        e.last_validated_type = dt;
        Ok(e)
    }

    /// Human-readable UI form of this expression (strips `{F,...}.{T,...}` wrappers from `raw`).
    pub fn ui_string(&self) -> String {
        format_raw_ui(&self.raw)
    }

    /// Distinct variables referenced by this expression (`Folder.Var`).
    pub fn referenced_vars(&self) -> Vec<String> {
        let mut out = Vec::new();
        for line in self.used_tags.lines() {
            let v = line.trim();
            if !v.is_empty() && !out.iter().any(|x| x == v) {
                out.push(v.to_owned());
            }
        }
        if out.is_empty() {
            for v in extract_raw_vars(&self.raw) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Replaces `old` with `new` in the human-readable UI form of this expression and recompiles
    /// condition (`expr_type == 8`) and value (`expr_type == 4`) expressions so `raw`, `build`,
    /// `cfg_build`, and tag lists stay consistent.
    pub fn replace_expr(&mut self, old: &str, new: &str) -> R<bool> {
        if old.is_empty() || self.raw.is_empty() {
            return Ok(false);
        }
        let ui = self.ui_string();
        if !ui.contains(old) {
            return Ok(false);
        }
        let new_ui = ui.replace(old, new);
        if self.expr_type == 8 && self.placeholders.is_empty() {
            let mut rebuilt = Expr::parse_cond(&new_ui)?;
            rebuilt.ph_flags = self.ph_flags;
            *self = rebuilt;
            return Ok(true);
        }
        if self.expr_type == 4 && self.placeholders.is_empty() {
            let vk = match self.data_type {
                0x80 => ValueKind::Float,
                0x100 => ValueKind::String,
                _ => ValueKind::Int,
            };
            if let Ok(mut rebuilt) = Expr::parse_value(&new_ui, vk) {
                rebuilt.ph_flags = self.ph_flags;
                *self = rebuilt;
                return Ok(true);
            }
        }
        self.raw = replace_in_raw_links(&self.raw, old, new);
        self.build = self.build.replace(old, new);
        self.cfg_build = self.cfg_build.replace(old, new);
        self.used_tags = self.used_tags.replace(old, new);
        self.cg_dependence = self.cg_dependence.replace(old, new);
        self.cg_single_quality = self.cg_single_quality.replace(old, new);
        Ok(true)
    }
}

/// Usage of a variable reference inside an animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Boolean condition (visibility, blink, discrete color): `(TagDB.X.getIntValue(0) != 0)`, dt 0x20, et 8.
    Cond,
    /// Integer value (position, size, fill, rotation control; integer value): `(TagDB.X.getIntValue(0))`,
    /// dt 0x40, et 4. Position uses `getIntValue` even for float variables.
    Int,
    /// Floating-point value (value animation of a float variable): `(TagDB.X.getFloatValue(0))`, dt 0x80, et 4.
    Float,
    /// Variable used as a range bound (`...ValueRangeFromExpr`): like `Int` but et 5.
    Range,
}

/// `Folder.Sub.Var` → `{F,2:2.0,Folder}.{F,2:2.0,Sub}.{T,2:2.0,Var}` (folders `F`, variable `T`).
pub fn raw_ref(path: &str) -> String {
    let parts: Vec<&str> = path.split('.').collect();
    let n = parts.len();
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{{{},2:2.0,{p}}}", if i + 1 == n { "T" } else { "F" }))
        .collect::<Vec<_>>()
        .join(".")
}

/// Member of a struct variable: `Folder.Struct` + `member` →
/// `{F,2:2.0,Folder}.{T,2:2.0,Struct}.{T,3:2.0.0,member}` (member carries 3 ID components).
/// Format deduced from corpus (`{T,2:1.30,IpWdgtPara}.{T,3:1.30.10,rLvl4}`); with zero IDs, unverified in Vijeo.
pub fn raw_ref_member(struct_path: &str, member: &str) -> String {
    format!("{}.{{T,3:2.0.0,{member}}}", raw_ref(struct_path))
}

/// Number formatted as written by the editor (`40`, `-200`, `0.5`).
pub fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Visibility (Visib.ocx, version 4)
// ---------------------------------------------------------------------------------------------------------------

/// SmartObject animation (`SmartObj.ocx`, v1): attached to groups that are smart objects. `DoPropExchange`:
/// OLE extent, `PX_Bool SmartObject`, and `PX_String SOItemID` (the part ID, e.g.
/// `DATEDISP220804184201`; XML exports it as `<SmartObject SOItem=...>`).
#[derive(Debug, Clone, PartialEq)]
pub struct SmartObjectAnim {
    pub extent: Extent,
    pub enabled: bool,
    pub item_id: String,
}

impl SmartObjectAnim {
    fn read(r: &mut Reader) -> R<Self> {
        Ok(SmartObjectAnim { extent: Extent::read(r)?, enabled: rbool(r)?, item_id: r.cstring()? })
    }

    fn write(&self, w: &mut Writer) {
        self.extent.write(w);
        wbool(w, self.enabled);
        w.cstring(&self.item_id);
    }
}

/// `VisibilityAnimation`. No invert flag: invert via the expression itself (`!X`, `X == 0`).
#[derive(Debug, Clone, PartialEq)]
pub struct Visibility {
    /// `VisibBlk` (XML: `BlinkControl` present).
    pub blink: bool,
    /// XML `BlinkControl`.
    pub blink_expr: Expr,
    /// `VisibSpeed` (XML `BlinkSpeed`): 0 `Fast`, 1 `Slow` (default; also when blink is off).
    pub blink_speed: i16,
    /// `VisibVisib` (XML: `VisibilityControl` present).
    pub visible: bool,
    /// XML `VisibilityControl`: visible while true.
    pub visible_expr: Expr,
}

impl Visibility {
    pub const VERSION: u32 = 4;

    fn read(r: &mut Reader) -> R<Self> {
        Ok(Visibility {
            blink: rbool(r)?,
            blink_expr: Expr::read(r)?,
            blink_speed: r.i16()?,
            visible: rbool(r)?,
            visible_expr: Expr::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        wbool(w, self.blink);
        self.blink_expr.write(w);
        w.i16(self.blink_speed);
        wbool(w, self.visible);
        self.visible_expr.write(w);
    }

    /// Visible while `cond` is true.
    pub fn when(cond: Expr) -> Self {
        Visibility { blink: false, blink_expr: Expr::unused_cond(), blink_speed: 1, visible: true, visible_expr: cond }
    }

    /// Visible while the boolean variable is 1 (or 0 if `invert`).
    pub fn by_var(path: &str, invert: bool) -> Self {
        let mut e = Expr::var(path, Use::Cond);
        if invert {
            invert_cond(&mut e);
        }
        Visibility::when(e)
    }

    /// Adds blinking while `cond` is true (`fast`: `BlinkSpeed="Fast"`, otherwise `Slow`).
    pub fn with_blink(mut self, cond: Expr, fast: bool) -> Self {
        self.blink = true;
        self.blink_expr = cond;
        self.blink_speed = if fast { 0 } else { 1 };
        self
    }
}

/// Negates a condition created with `Expr::var(.., Use::Cond)`, matching corpus negations
/// (`!{F,...}.{T,...,xStatError}` / `!(TagDB....getIntValue(0) != 0)`, `LiteralExprType` 8 = composite expression).
pub fn invert_cond(e: &mut Expr) {
    e.raw = format!("!{}", e.raw);
    e.build = format!("!{}", e.build);
    e.cfg_build = e.build.clone();
    e.literal_type = 8;
}

// ---------------------------------------------------------------------------------------------------------------
// Position (PosAnimation.ocx, version 4)
// ---------------------------------------------------------------------------------------------------------------

/// One axis of `PositionAnimation` (`Vertical`/`Horizontal`).
#[derive(Debug, Clone, PartialEq)]
pub struct PosAxis {
    /// `PosVerticanEnable` / `PosHorizontalEnable` (XML: `Vertical`/`Horizontal` element present).
    pub enable: bool,
    /// XML `VerticalPositionControl`.
    pub control: Expr,
    /// XML `VerticalValueRangeFromExpr`.
    pub value_from: Expr,
    /// XML `VerticalValueRangeToExpr`.
    pub value_to: Expr,
    /// XML `VerticalPositionRangeStartExpr` (offset in px).
    pub pos_start: Expr,
    /// XML `VerticalPositionRangeEndExpr`.
    pub pos_end: Expr,
}

impl PosAxis {
    /// Disabled axis, as left by Vijeo (empty control, ranges 0..100 → 0..100).
    pub fn off() -> Self {
        PosAxis {
            enable: false,
            control: Expr::unused_value(),
            value_from: Expr::number_unbuilt(0.0),
            value_to: Expr::number_unbuilt(100.0),
            pos_start: Expr::number_unbuilt(0.0),
            pos_end: Expr::number_unbuilt(100.0),
        }
    }

    /// Variable `var` in [`v_from`, `v_to`] shifts the object from `p_start` to `p_end` px.
    pub fn by_var(var: Expr, v_from: f64, v_to: f64, p_start: f64, p_end: f64) -> Self {
        PosAxis {
            enable: true,
            control: var,
            value_from: Expr::number(v_from),
            value_to: Expr::number(v_to),
            pos_start: Expr::number(p_start),
            pos_end: Expr::number(p_end),
        }
    }
}

/// `PositionAnimation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub extent: Extent,
    pub vertical: PosAxis,
    pub horizontal: PosAxis,
}

impl Position {
    pub const VERSION: u32 = 4;

    fn read(r: &mut Reader) -> R<Self> {
        let extent = Extent::read(r)?;
        let v_enable = rbool(r)?;
        let v_control = Expr::read(r)?;
        let h_enable = rbool(r)?;
        let h_control = Expr::read(r)?;
        let mut e: Vec<Expr> = Vec::with_capacity(8);
        for _ in 0..8 {
            e.push(Expr::read(r)?);
        }
        let mut it = e.into_iter();
        let mut n = || it.next().unwrap();
        let vertical = PosAxis { enable: v_enable, control: v_control, value_from: n(), value_to: n(), pos_start: n(), pos_end: n() };
        let horizontal = PosAxis { enable: h_enable, control: h_control, value_from: n(), value_to: n(), pos_start: n(), pos_end: n() };
        Ok(Position { extent, vertical, horizontal })
    }

    fn write(&self, w: &mut Writer) {
        self.extent.write(w);
        let (v, h) = (&self.vertical, &self.horizontal);
        wbool(w, v.enable);
        v.control.write(w);
        wbool(w, h.enable);
        h.control.write(w);
        for e in [&v.value_from, &v.value_to, &v.pos_start, &v.pos_end, &h.value_from, &h.value_to, &h.pos_start, &h.pos_end] {
            e.write(w);
        }
    }

    pub fn new(vertical: PosAxis, horizontal: PosAxis) -> Self {
        Position { extent: Extent::DEFAULT, vertical, horizontal }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Size (SizeAnimation.ocx, version 4) — no corpus examples
// ---------------------------------------------------------------------------------------------------------------

/// One axis of `SizeAnimation`.
#[derive(Debug, Clone, PartialEq)]
pub struct SizeAxis {
    /// `SizeVerticalEnable` (XML `VerticalSizeEnabled`).
    pub enable: bool,
    /// XML `VerticalSizeControl`.
    pub control: Expr,
    /// `SizeVerticalFrom` (XML `VerticalValueRangeFromExpr`).
    pub value_from: Expr,
    /// `SizeVerticalTo` (XML `VerticalValueRangeToExpr`).
    pub value_to: Expr,
    /// `SizeVerticalMin` (XML `VerticalDisplayRangeMinExpr`, %).
    pub size_min: Expr,
    /// `SizeVerticalMax` (XML `VerticalDisplayRangeMaxExpr`, %).
    pub size_max: Expr,
    /// `SizeVerticalAnchor` (XML `VerticalAnchor`; default 1).
    pub anchor: i16,
}

impl SizeAxis {
    pub fn off() -> Self {
        SizeAxis {
            enable: false,
            control: Expr::unused_value(),
            value_from: Expr::number_unbuilt(0.0),
            value_to: Expr::number_unbuilt(100.0),
            size_min: Expr::number_unbuilt(0.0),
            size_max: Expr::number_unbuilt(100.0),
            anchor: 1,
        }
    }

    /// Variable in [`v_from`, `v_to`] scales the size from `pct_min` to `pct_max` % of original.
    pub fn by_var(var: Expr, v_from: f64, v_to: f64, pct_min: f64, pct_max: f64, anchor: i16) -> Self {
        SizeAxis {
            enable: true,
            control: var,
            value_from: Expr::number(v_from),
            value_to: Expr::number(v_to),
            size_min: Expr::number(pct_min),
            size_max: Expr::number(pct_max),
            anchor,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Size {
    pub extent: Extent,
    pub vertical: SizeAxis,
    pub horizontal: SizeAxis,
}

impl Size {
    pub const VERSION: u32 = 4;

    fn read(r: &mut Reader) -> R<Self> {
        let extent = Extent::read(r)?;
        let v_enable = rbool(r)?;
        let h_enable = rbool(r)?;
        let v_control = Expr::read(r)?;
        let h_control = Expr::read(r)?;
        let v_from = Expr::read(r)?;
        let v_to = Expr::read(r)?;
        let v_max = Expr::read(r)?;
        let v_min = Expr::read(r)?;
        let v_anchor = r.i16()?;
        let h_from = Expr::read(r)?;
        let h_to = Expr::read(r)?;
        let h_max = Expr::read(r)?;
        let h_min = Expr::read(r)?;
        let h_anchor = r.i16()?;
        Ok(Size {
            extent,
            vertical: SizeAxis { enable: v_enable, control: v_control, value_from: v_from, value_to: v_to, size_min: v_min, size_max: v_max, anchor: v_anchor },
            horizontal: SizeAxis { enable: h_enable, control: h_control, value_from: h_from, value_to: h_to, size_min: h_min, size_max: h_max, anchor: h_anchor },
        })
    }

    fn write(&self, w: &mut Writer) {
        let (v, h) = (&self.vertical, &self.horizontal);
        self.extent.write(w);
        wbool(w, v.enable);
        wbool(w, h.enable);
        v.control.write(w);
        h.control.write(w);
        v.value_from.write(w);
        v.value_to.write(w);
        v.size_max.write(w);
        v.size_min.write(w);
        w.i16(v.anchor);
        h.value_from.write(w);
        h.value_to.write(w);
        h.size_max.write(w);
        h.size_min.write(w);
        w.i16(h.anchor);
    }

    pub fn new(vertical: SizeAxis, horizontal: SizeAxis) -> Self {
        Size { extent: Extent::DEFAULT, vertical, horizontal }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Fill (FillAnimation.ocx, version 5; no OLE extent)
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct FillAxis {
    /// `FillVerticalEnabled` (XML `VerticalFillEnabled`).
    pub enable: bool,
    /// XML `VerticalFillControl`.
    pub control: Expr,
    /// `FillVerticalAnchor` (XML `VerticalAnchor`; default 3 for vertical and 0 for horizontal).
    pub anchor: i16,
    /// `FillVerticalMinPercent` (XML `VerticalDisplayRangeMinExpr`).
    pub fill_min: Expr,
    /// `FillVerticalMaxPercent` (XML `VerticalDisplayRangeMaxExpr`).
    pub fill_max: Expr,
    /// `FillVerticalFromRange` (XML `VerticalValueRangeFromExpr`).
    pub value_from: Expr,
    /// `FillVerticalToRange` (XML `VerticalValueRangeToExpr`).
    pub value_to: Expr,
}

impl FillAxis {
    fn read(r: &mut Reader) -> R<Self> {
        Ok(FillAxis {
            enable: rbool(r)?,
            control: Expr::read(r)?,
            anchor: r.i16()?,
            fill_min: Expr::read(r)?,
            fill_max: Expr::read(r)?,
            value_from: Expr::read(r)?,
            value_to: Expr::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        wbool(w, self.enable);
        self.control.write(w);
        w.i16(self.anchor);
        self.fill_min.write(w);
        self.fill_max.write(w);
        self.value_from.write(w);
        self.value_to.write(w);
    }

    pub fn off(anchor: i16) -> Self {
        FillAxis {
            enable: false,
            control: Expr::unused_value(),
            anchor,
            fill_min: Expr::number_unbuilt(0.0),
            fill_max: Expr::number_unbuilt(100.0),
            value_from: Expr::number_unbuilt(0.0),
            value_to: Expr::number_unbuilt(100.0),
        }
    }

    pub fn by_var(var: Expr, v_from: f64, v_to: f64, pct_min: f64, pct_max: f64, anchor: i16) -> Self {
        FillAxis {
            enable: true,
            control: var,
            anchor,
            fill_min: Expr::number(pct_min),
            fill_max: Expr::number(pct_max),
            value_from: Expr::number(v_from),
            value_to: Expr::number(v_to),
        }
    }
}

/// `FillAnimation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fill {
    pub vertical: FillAxis,
    pub horizontal: FillAxis,
    /// `FillPpgForeColor` = XML `BackAreaColor` (unfilled area color; COLORREF 0x00BBGGRR, bit
    /// 0x08000000 = transparent: `0800FF00` in the corpus).
    pub area_color: u32,
    /// `FillPpgBackColor` (no XML attribute; 0x0000FF00 in the corpus).
    pub ppg_back_color: u32,
    /// `FillBackAreaPattern` (1 in the corpus).
    pub area_pattern: u32,
    /// `Fillforeblk`.
    pub fore_blink: i16,
    /// `Fillbackblk`.
    pub back_blink: i16,
}

impl Fill {
    pub const VERSION: u32 = 5;
    /// Transparency bit on Vijeo colors (`08` prefix in XML).
    pub const TRANSPARENT: u32 = 0x0800_0000;

    fn read(r: &mut Reader) -> R<Self> {
        Ok(Fill {
            vertical: FillAxis::read(r)?,
            horizontal: FillAxis::read(r)?,
            area_color: r.u32()?,
            ppg_back_color: r.u32()?,
            area_pattern: r.u32()?,
            fore_blink: r.i16()?,
            back_blink: r.i16()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        self.vertical.write(w);
        self.horizontal.write(w);
        w.u32(self.area_color);
        w.u32(self.ppg_back_color);
        w.u32(self.area_pattern);
        w.i16(self.fore_blink);
        w.i16(self.back_blink);
    }

    /// Vertical (bottom-up) or horizontal (left-to-right) fill driven by a variable: `v_from..v_to` fills
    /// 0 to 100%. Transparent unfilled area, matching the corpus (`Rectangle13`, `Rectangle18`).
    pub fn by_var(var: Expr, vertical: bool, v_from: f64, v_to: f64) -> Self {
        let on = |anchor| FillAxis::by_var(var.clone(), v_from, v_to, 0.0, 100.0, anchor);
        Fill {
            vertical: if vertical { on(3) } else { FillAxis::off(3) },
            horizontal: if vertical { FillAxis::off(0) } else { on(0) },
            area_color: Fill::TRANSPARENT | 0x00FF00,
            ppg_back_color: 0x00FF00,
            area_pattern: 1,
            fore_blink: 0,
            back_blink: 0,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Rotation (Rotate.ocx, version 4; no OLE extent)
// ---------------------------------------------------------------------------------------------------------------

/// `RotateAnimation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Rotate {
    /// `Rotation` (XML `RotateEnabled`).
    pub enable: bool,
    /// `Tag` (XML `RotateControl`).
    pub control: Expr,
    /// `StartAngle` (XML `AngleStartExpr`).
    pub angle_start: Expr,
    /// `EndAngle` (XML `AngleEndExpr`).
    pub angle_end: Expr,
    /// `From` (XML `ValueRangeFromExpr`).
    pub value_from: Expr,
    /// `To` (XML `ValueRangeToExpr`).
    pub value_to: Expr,
    /// `X` (XML `OffSetX`): relative pivot center.
    pub x: f64,
    /// `Y` (XML `OffSetY`).
    pub y: f64,
    /// `Angleunit`.
    pub angle_unit: i16,
}

impl Rotate {
    pub const VERSION: u32 = 4;

    fn read(r: &mut Reader) -> R<Self> {
        Ok(Rotate {
            enable: rbool(r)?,
            control: Expr::read(r)?,
            angle_start: Expr::read(r)?,
            angle_end: Expr::read(r)?,
            value_from: Expr::read(r)?,
            value_to: Expr::read(r)?,
            x: r.f64()?,
            y: r.f64()?,
            angle_unit: r.i16()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        wbool(w, self.enable);
        self.control.write(w);
        self.angle_start.write(w);
        self.angle_end.write(w);
        self.value_from.write(w);
        self.value_to.write(w);
        w.f64(self.x);
        w.f64(self.y);
        w.i16(self.angle_unit);
    }

    /// Variable in [`v_from`, `v_to`] rotates the object from `a_start` to `a_end` degrees.
    pub fn by_var(var: Expr, v_from: f64, v_to: f64, a_start: f64, a_end: f64) -> Self {
        Rotate {
            enable: true,
            control: var,
            angle_start: Expr::number(a_start),
            angle_end: Expr::number(a_end),
            value_from: Expr::number(v_from),
            value_to: Expr::number(v_to),
            x: 0.0,
            y: 0.0,
            angle_unit: -1,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Value (ValueAnimation.ocx, version 7): text displaying a variable
// ---------------------------------------------------------------------------------------------------------------

/// `ValueAnimation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub extent: Extent,
    /// `ValueEnable`.
    pub enable: bool,
    /// `DataType` (XML `DataType`): 0 `Discrete` (OnLabel/OffLabel), 1 `Integer`, 2 `Real`, 3 `String`.
    pub data_type: i16,
    pub on_label: String,
    pub off_label: String,
    pub align: i16,
    /// `InputMode` (XML `InputModeEnabled`).
    pub input_mode: bool,
    pub range_from: f64,
    pub range_to: f64,
    pub range_min: f64,
    pub range_max: f64,
    /// `Format` (XML `Format`, integers): 0 `Dec`.
    pub format: i16,
    pub display_digit: bool,
    /// `Integer` (XML `IntegerDigitRange`).
    pub integer: i16,
    /// `Fraction` (XML `DecimalDigitRange`).
    pub fraction: i16,
    /// `ZeroSuppress` (XML `ZeroSuppressCheck`).
    pub zero_suppress: bool,
    pub round_off: bool,
    pub trigger_redraw: i16,
    pub clear_mode: bool,
    pub barcode_input: bool,
    pub check_digit: bool,
    pub display_length_check: bool,
    /// `DisplayLength` (XML `DisplayLength`, strings).
    pub display_length: i16,
    /// `ShowHideKeypad` (XML `PopupKeypadEnabled`).
    pub show_hide_keypad: bool,
    /// XML `ValueExpr`.
    pub value_expr: Expr,
    pub popup_keypad: String,
    /// `InputStatus` (`InputStatusTag` present).
    pub input_status: bool,
    /// `KeypadBeep` (XML `BeepOnTouch`).
    pub keypad_beep: bool,
    /// XML `InputStatusTag` (bit destination).
    pub input_status_tag: Expr,
    /// Third control expression (no XML attribute; destination, type 0x10).
    pub expr4: Expr,
    /// `Interlock` (`InterlockTag` present).
    pub interlock: bool,
    /// XML `InterlockTag` (condition).
    pub interlock_tag: Expr,
}

impl Value {
    pub const VERSION: u32 = 7;

    fn read(r: &mut Reader) -> R<Self> {
        Ok(Value {
            extent: Extent::read(r)?,
            enable: rbool(r)?,
            data_type: r.i16()?,
            on_label: r.cstring()?,
            off_label: r.cstring()?,
            align: r.i16()?,
            input_mode: rbool(r)?,
            range_from: r.f64()?,
            range_to: r.f64()?,
            range_min: r.f64()?,
            range_max: r.f64()?,
            format: r.i16()?,
            display_digit: rbool(r)?,
            integer: r.i16()?,
            fraction: r.i16()?,
            zero_suppress: rbool(r)?,
            round_off: rbool(r)?,
            trigger_redraw: r.i16()?,
            clear_mode: rbool(r)?,
            barcode_input: rbool(r)?,
            check_digit: rbool(r)?,
            display_length_check: rbool(r)?,
            display_length: r.i16()?,
            show_hide_keypad: rbool(r)?,
            value_expr: Expr::read(r)?,
            popup_keypad: r.cstring()?,
            input_status: rbool(r)?,
            keypad_beep: rbool(r)?,
            input_status_tag: Expr::read(r)?,
            expr4: Expr::read(r)?,
            interlock: rbool(r)?,
            interlock_tag: Expr::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        self.extent.write(w);
        wbool(w, self.enable);
        w.i16(self.data_type);
        w.cstring(&self.on_label);
        w.cstring(&self.off_label);
        w.i16(self.align);
        wbool(w, self.input_mode);
        w.f64(self.range_from);
        w.f64(self.range_to);
        w.f64(self.range_min);
        w.f64(self.range_max);
        w.i16(self.format);
        wbool(w, self.display_digit);
        w.i16(self.integer);
        w.i16(self.fraction);
        wbool(w, self.zero_suppress);
        wbool(w, self.round_off);
        w.i16(self.trigger_redraw);
        wbool(w, self.clear_mode);
        wbool(w, self.barcode_input);
        wbool(w, self.check_digit);
        wbool(w, self.display_length_check);
        w.i16(self.display_length);
        wbool(w, self.show_hide_keypad);
        self.value_expr.write(w);
        w.cstring(&self.popup_keypad);
        wbool(w, self.input_status);
        wbool(w, self.keypad_beep);
        self.input_status_tag.write(w);
        self.expr4.write(w);
        wbool(w, self.interlock);
        self.interlock_tag.write(w);
    }

    /// Displays the value of an integer (`real` = false) or float variable, with `integer` whole digits and
    /// `fraction` decimal digits (floats only). Defaults copied from the corpus (`Number`, `TextL0..4`).
    pub fn by_var(path: &str, real: bool, integer: i16, fraction: i16, zero_suppress: bool) -> Self {
        Value {
            extent: Extent::DEFAULT,
            enable: true,
            data_type: if real { 2 } else { 1 },
            on_label: "On".into(),
            off_label: "Off".into(),
            align: 0,
            input_mode: false,
            range_from: 0.0,
            range_to: 1.0,
            range_min: 0.0,
            range_max: 1.0,
            format: 0,
            display_digit: true,
            integer,
            fraction,
            zero_suppress,
            round_off: false,
            trigger_redraw: 0,
            clear_mode: false,
            barcode_input: false,
            check_digit: false,
            display_length_check: true,
            display_length: 10,
            show_hide_keypad: false,
            value_expr: Expr::var(path, if real { Use::Float } else { Use::Int }),
            popup_keypad: String::new(),
            input_status: false,
            keypad_beep: false,
            input_status_tag: Expr::unused(2, 2),
            expr4: Expr::unused(0x10, 2),
            interlock: false,
            interlock_tag: Expr::unused_cond(),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Color (ColorAnimation.ocx, version 9)
// ---------------------------------------------------------------------------------------------------------------

/// One state (grid row) of a color animation: XML `ValueRange`.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorRow {
    /// `...GridColor%d` (COLORREF 0x00BBGGRR; XML writes it verbatim in hex, e.g. `4080FF`).
    pub color: u32,
    /// `...GridTran%d`: transparent (XML prepends `08` to the color: `08FFFFFF`).
    pub transparent: bool,
    /// `...GridOrig%d` (XML `OriginalColorChecked`).
    pub original: bool,
    /// `...GridBlink%d` (XML `Blink`, `g_blinkMap`): 0 `None`, 1 `Fast`, 2 `Mid`, 3 `Slow`.
    pub blink: i16,
    /// State value or condition (XML `ValueRangeExpr`).
    pub value: Expr,
    /// `InternalID` (XML `InternalID`): 1, 2, 3, ...
    pub internal_id: u32,
}

impl ColorRow {
    fn read(r: &mut Reader) -> R<Self> {
        Ok(ColorRow {
            color: r.u32()?,
            transparent: rbool(r)?,
            original: rbool(r)?,
            blink: r.i16()?,
            value: Expr::read(r)?,
            internal_id: r.u32()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.color);
        wbool(w, self.transparent);
        wbool(w, self.original);
        w.i16(self.blink);
        self.value.write(w);
        w.u32(self.internal_id);
    }
}

/// Foreground, background, or line color target.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorTarget {
    /// `ForeEnable`/`BackEnable`/`LineEnable`.
    pub enable: bool,
    /// `ForeDataType`... (XML `DataType`, `g_dataTypeMap`): 1 `Discrete` (condition; Vijeo saves at most
    /// 2 rows), 0 `Integer` (by value; control dt 0x40).
    pub data_type: i16,
    /// `ForeTag`... (XML `DataExpr`).
    pub control: Expr,
    pub rows: Vec<ColorRow>,
}

fn color_row(v: f64, c: Option<u32>, id: u32) -> ColorRow {
    ColorRow {
        color: c.unwrap_or(0xFFFFFF),
        transparent: c.is_none(),
        original: false,
        blink: 0,
        value: Expr::state_value(v),
        internal_id: id,
    }
}

impl ColorTarget {
    /// Unused target, as left by Vijeo (empty control with `ValidBuild` 1, `Discrete`, no rows).
    pub fn off() -> Self {
        let mut e = Expr::unused_cond();
        e.valid_build = 1;
        ColorTarget { enable: false, data_type: 1, control: e, rows: Vec::new() }
    }

    /// Discrete color driven by a boolean variable: `off` when 0 and `on` when 1 (COLORREF 0x00BBGGRR; `None` =
    /// transparent). Matches `Ellipse02`/`Ellipse04` in the corpus.
    pub fn discrete(path: &str, off: Option<u32>, on: Option<u32>) -> Self {
        ColorTarget { enable: true, data_type: 1, control: Expr::var(path, Use::Cond), rows: vec![color_row(0.0, off, 1), color_row(1.0, on, 2)] }
    }

    /// Value-based color driven by an integer variable: one row per (value, color). No corpus examples: layout
    /// deduced from ColorAnimation.ocx (control dt 0x40, rows et 5 / dt 0x40); unverified in Vijeo.
    pub fn by_value(path: &str, rows: &[(f64, Option<u32>)]) -> Self {
        let rows = rows.iter().enumerate().map(|(i, (v, c))| color_row(*v, *c, i as u32 + 1)).collect();
        ColorTarget { enable: true, data_type: 0, control: Expr::var(path, Use::Int), rows }
    }
}

/// `ForeColorAnimation` / `BackColorAnimation` / `LineColorAnimation` and `StateColorAnimation`: a single class
/// holding the three value-based targets and the state-color library block.
#[derive(Debug, Clone, PartialEq)]
pub struct Color {
    pub extent: Extent,
    pub fore: ColorTarget,
    pub back: ColorTarget,
    pub line: ColorTarget,
    /// `GridMode`.
    pub grid_mode: i16,
    /// `Enable`: `StateColorAnimation` active (per-state colors from a color library).
    pub enable: bool,
    /// `CtrlType` (XML `StateColorAnimation/@DataType`, `g_stateDataTypeMap`: 0 `Integer`, 1 `Discrete`, 2 `String`).
    pub ctrl_type: i16,
    /// `CtrlTag` (XML `StateExpression`).
    pub ctrl_tag: Expr,
    /// `ColorLibraryID` (XML `ColorResourceID`).
    pub color_library_id: String,
    /// State values (XML `Value` of each state; `NumOfStates` strings; "0".."4" by default).
    pub states: Vec<String>,
    /// `Invisible` (XML `StateColorAnimation/@InvisibleWhenInvalid`).
    pub invisible: bool,
    /// Present only if `color_library_id` is non-empty: `ColorLibrarySize` and, if > 0, `ColorLibraryData`
    /// (PX_Blob: u32 n + n bytes of `CColorLibrary::Save`).
    pub color_library: Option<(u32, Vec<u8>)>,
}

impl Color {
    pub const VERSION: u32 = 9;

    fn read(r: &mut Reader) -> R<Self> {
        let extent = Extent::read(r)?;
        let en = [rbool(r)?, rbool(r)?, rbool(r)?];
        let dt = [r.i16()?, r.i16()?, r.i16()?];
        let ctl = [Expr::read(r)?, Expr::read(r)?, Expr::read(r)?];
        let mut rows: Vec<Vec<ColorRow>> = Vec::new();
        for _ in 0..3 {
            let at = r.p;
            let n = r.i16()?;
            if !(0..=256).contains(&n) {
                return Err(format!("{n} color rows at {at:#x}"));
            }
            let mut v = Vec::new();
            for _ in 0..n {
                v.push(ColorRow::read(r)?);
            }
            rows.push(v);
        }
        let grid_mode = r.i16()?;
        let enable = rbool(r)?;
        let ctrl_type = r.i16()?;
        let at = r.p;
        let n_states = r.i16()?;
        if !(0..=1024).contains(&n_states) {
            return Err(format!("{n_states} color states at {at:#x}"));
        }
        let ctrl_tag = Expr::read(r)?;
        let color_library_id = r.cstring()?;
        let mut states = Vec::new();
        for _ in 0..n_states {
            states.push(r.cstring()?);
        }
        let invisible = rbool(r)?;
        let color_library = if color_library_id.is_empty() {
            None
        } else {
            let size = r.u32()?;
            let data = if size > 0 {
                let n = r.u32()? as usize;
                r.bytes(n)?.to_vec()
            } else {
                Vec::new()
            };
            Some((size, data))
        };
        let [fe, be, le] = en;
        let [fc, bc, lc] = ctl;
        let mut rows = rows.into_iter();
        Ok(Color {
            extent,
            fore: ColorTarget { enable: fe, data_type: dt[0], control: fc, rows: rows.next().unwrap() },
            back: ColorTarget { enable: be, data_type: dt[1], control: bc, rows: rows.next().unwrap() },
            line: ColorTarget { enable: le, data_type: dt[2], control: lc, rows: rows.next().unwrap() },
            grid_mode,
            enable,
            ctrl_type,
            ctrl_tag,
            color_library_id,
            states,
            invisible,
            color_library,
        })
    }

    fn write(&self, w: &mut Writer) {
        self.extent.write(w);
        let t = [&self.fore, &self.back, &self.line];
        for x in t {
            wbool(w, x.enable);
        }
        for x in t {
            w.i16(x.data_type);
        }
        for x in t {
            x.control.write(w);
        }
        for x in t {
            w.i16(x.rows.len() as i16);
            for row in &x.rows {
                row.write(w);
            }
        }
        w.i16(self.grid_mode);
        wbool(w, self.enable);
        w.i16(self.ctrl_type);
        w.i16(self.states.len() as i16);
        self.ctrl_tag.write(w);
        w.cstring(&self.color_library_id);
        for s in &self.states {
            w.cstring(s);
        }
        wbool(w, self.invisible);
        if !self.color_library_id.is_empty() {
            let (size, data) = self.color_library.clone().unwrap_or((0, Vec::new()));
            w.u32(size);
            if size > 0 {
                w.u32(data.len() as u32);
                w.bytes(&data);
            }
        }
    }

    /// Color animation with only foreground (`fore`), background (`back`), or line (`line`) active;
    /// the rest left as Vijeo defaults. State block copied from the corpus (`Ellipse02`).
    pub fn new(fore: Option<ColorTarget>, back: Option<ColorTarget>, line: Option<ColorTarget>) -> Self {
        let mut ctrl = Expr::unused(0x40, 4);
        ctrl.last_validated_type = 0x40;
        Color {
            extent: Extent::DEFAULT,
            fore: fore.unwrap_or_else(ColorTarget::off),
            back: back.unwrap_or_else(ColorTarget::off),
            line: line.unwrap_or_else(ColorTarget::off),
            grid_mode: 0,
            enable: false,
            ctrl_type: 0,
            ctrl_tag: ctrl,
            color_library_id: String::new(),
            states: (0..5).map(|i| i.to_string()).collect(),
            invisible: false,
            color_library: None,
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Animation (typed or raw) and full extension
// ---------------------------------------------------------------------------------------------------------------

/// One animation on an object. Untyped classes (Touch, older versions, non-empty stock properties, ...)
/// are preserved as raw bytes alongside their GUID.
#[derive(Debug, Clone, PartialEq)]
pub enum Animation {
    Color(Color),
    Fill(Fill),
    Size(Size),
    Position(Position),
    Rotate(Rotate),
    Value(Value),
    Visibility(Visibility),
    SmartObject(SmartObjectAnim),
    Raw { guid: Guid, data: Vec<u8> },
}

impl Animation {
    pub fn kind(&self) -> Option<Kind> {
        Some(match self {
            Animation::Color(_) => Kind::Color,
            Animation::Fill(_) => Kind::Fill,
            Animation::Size(_) => Kind::Size,
            Animation::Position(_) => Kind::Position,
            Animation::Rotate(_) => Kind::Rotate,
            Animation::Value(_) => Kind::Value,
            Animation::Visibility(_) => Kind::Visibility,
            Animation::SmartObject(_) => Kind::SmartObject,
            Animation::Raw { guid, .. } => return Kind::from_guid(guid),
        })
    }

    pub fn guid(&self) -> Guid {
        match self {
            Animation::Raw { guid, .. } => *guid,
            a => a.kind().and_then(Kind::guid).unwrap(),
        }
    }

    pub fn is_raw(&self) -> bool {
        matches!(self, Animation::Raw { .. })
    }

    /// Animation payload (bytes following the GUID).
    pub fn data(&self) -> Vec<u8> {
        let mut w = Writer::new();
        if let Some(v) = (!self.is_raw()).then(|| self.kind().and_then(Kind::version)).flatten() {
            w.u32(v);
        }
        match self {
            Animation::Color(a) => a.write(&mut w),
            Animation::Fill(a) => a.write(&mut w),
            Animation::Size(a) => a.write(&mut w),
            Animation::Position(a) => a.write(&mut w),
            Animation::Rotate(a) => a.write(&mut w),
            Animation::Value(a) => a.write(&mut w),
            Animation::Visibility(a) => a.write(&mut w),
            Animation::SmartObject(a) => a.write(&mut w),
            Animation::Raw { data, .. } => w.bytes(data),
        }
        w.o
    }

    /// Decodes an animation into a typed variant if its class and version are supported and all bytes are consumed;
    /// otherwise preserves it as `Raw`.
    pub fn from_data(guid: Guid, data: &[u8]) -> Animation {
        Animation::typed(&guid, data).unwrap_or_else(|_| Animation::Raw { guid, data: data.to_vec() })
    }

    /// Like `from_data`, but returns the reason if the animation cannot be typed.
    pub fn typed(guid: &Guid, data: &[u8]) -> R<Animation> {
        let kind = Kind::from_guid(guid).ok_or_else(|| format!("unknown animation class {}", guid_str(guid)))?;
        let want = kind.version().ok_or_else(|| format!("{kind:?} is untyped"))?;
        let mut r = Reader::new(data);
        let v = r.u32()?;
        if v != want {
            return Err(format!("{kind:?} version {v} (expected {want})"));
        }
        let a = match kind {
            Kind::Color => Animation::Color(Color::read(&mut r)?),
            Kind::Fill => Animation::Fill(Fill::read(&mut r)?),
            Kind::Size => Animation::Size(Size::read(&mut r)?),
            Kind::Position => Animation::Position(Position::read(&mut r)?),
            Kind::Rotate => Animation::Rotate(Rotate::read(&mut r)?),
            Kind::Value => Animation::Value(Value::read(&mut r)?),
            Kind::Visibility => Animation::Visibility(Visibility::read(&mut r)?),
            Kind::SmartObject => Animation::SmartObject(SmartObjectAnim::read(&mut r)?),
            _ => unreachable!(),
        };
        if r.left() != 0 {
            return Err(format!("{kind:?}: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(a)
    }
}

/// Reads the full extension (from the leading u32 3 through the trailing u32 0 inclusive).
pub fn read_ext(r: &mut Reader) -> R<Vec<Animation>> {
    r.expect_u32(MANAGER_VERSION, "animation manager version")?;
    let mut out = Vec::new();
    loop {
        let at = r.p;
        let n = r.u32()? as usize;
        if n == 0 {
            break;
        }
        if n > r.left() {
            return Err(format!("animation of {n} B at {at:#x} exceeds remaining {} B", r.left()));
        }
        let g: Guid = r.bytes(16)?.try_into().unwrap();
        let data = r.bytes(n)?;
        out.push(Animation::from_data(g, data));
    }
    Ok(out)
}

/// Parses a complete extension; all bytes must be consumed.
pub fn parse_ext(b: &[u8]) -> R<Vec<Animation>> {
    let mut r = Reader::new(b);
    let v = read_ext(&mut r)?;
    if r.left() != 0 {
        return Err(format!("{} trailing bytes after extension", r.left()));
    }
    Ok(v)
}

/// Serializes the extension. Sorts by slot (matching the manager) and rejects duplicate animation classes.
pub fn write_ext(anims: &[Animation]) -> R<Vec<u8>> {
    let mut v: Vec<&Animation> = anims.iter().collect();
    v.sort_by_key(|a| a.kind().map(Kind::slot).unwrap_or(usize::MAX));
    for p in v.windows(2) {
        if p[0].guid() == p[1].guid() {
            return Err(format!("duplicate animation class {}", guid_str(&p[0].guid())));
        }
    }
    let mut w = Writer::new();
    w.u32(MANAGER_VERSION);
    for a in v {
        let d = a.data();
        w.u32(d.len() as u32);
        w.bytes(&a.guid());
        w.bytes(&d);
    }
    w.u32(0);
    Ok(w.o)
}

/// Inserts (or replaces) the animation for its class in the list.
pub fn set(anims: &mut Vec<Animation>, a: Animation) {
    let g = a.guid();
    anims.retain(|x| x.guid() != g);
    anims.push(a);
    anims.sort_by_key(|a| a.kind().map(Kind::slot).unwrap_or(usize::MAX));
}

/// Removes the animation of the given class; returns whether one was present.
pub fn remove(anims: &mut Vec<Animation>, k: Kind) -> bool {
    let n = anims.len();
    anims.retain(|x| x.kind() != Some(k));
    anims.len() != n
}

// ---------------------------------------------------------------------------------------------------------------
// Operations on raw object bytes (class GUID + common header + class data)
// ---------------------------------------------------------------------------------------------------------------

/// Extension positions inside an object: flags byte offset, extension start, and extension end (the
/// `0x1CED50DA` marker sits at `end`). When bit 0 is clear, `start == end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExtSpan {
    pub flags_at: usize,
    pub start: usize,
    pub end: usize,
}

/// Locates the extension: GUID (16) · u8 3 · u32 id · 4×i16 · name (u32 bytes + UTF-16 with NUL) · u8 flags.
pub fn ext_span(obj: &[u8]) -> R<ExtSpan> {
    let mut r = Reader::at(obj, 16);
    let v = r.u8()?;
    if v != 3 {
        return Err(format!("unsupported common header version {v}"));
    }
    r.bytes(4 + 8)?;
    let n = r.u32()? as usize;
    r.bytes(n)?;
    let flags_at = r.p;
    let flags = r.u8()?;
    let start = r.p;
    if flags & 1 != 0 {
        read_ext(&mut r)?;
    }
    let end = r.p;
    let m = r.u32()?;
    if m != MARKER {
        return Err(format!("missing 0x1CED50DA marker at {end:#x} (found {m:#x})"));
    }
    Ok(ExtSpan { flags_at, start, end })
}

/// Reads an object's animations.
pub fn get_animations(obj: &[u8]) -> R<Vec<Animation>> {
    let s = ext_span(obj)?;
    if s.start == s.end {
        return Ok(Vec::new());
    }
    parse_ext(&obj[s.start..s.end])
}

/// Returns the object with these animations (empty list = empty extension `03 00 00 00 00 00 00 00`, matching Vijeo).
/// If the object is inside a length-prefixed container (groups), the caller updates the container size.
pub fn set_animations(obj: &[u8], anims: &[Animation]) -> R<Vec<u8>> {
    let s = ext_span(obj)?;
    let ext = write_ext(anims)?;
    let mut o = Vec::with_capacity(obj.len() + ext.len());
    o.extend_from_slice(&obj[..s.flags_at]);
    o.push(obj[s.flags_at] | 1);
    o.extend_from_slice(&ext);
    o.extend_from_slice(&obj[s.end..]);
    Ok(o)
}

// ---------------------------------------------------------------------------------------------------------------
// Node-level interlock & expression helpers (ValueAnimation / VisibilityAnimation / ColorAnimation)
// ---------------------------------------------------------------------------------------------------------------

/// Returns the human-readable interlock expression on a node's `ValueAnimation`, if enabled.
pub fn value_interlock(node: &Node) -> Option<String> {
    let ext = node.extension()?;
    let anims = parse_ext(ext).ok()?;
    anims.into_iter().find_map(|a| match a {
        Animation::Value(v) if v.interlock && !v.interlock_tag.is_empty() => Some(v.interlock_tag.ui_string()),
        _ => None,
    })
}

/// Sets or clears (`None` / empty) the interlock condition on a node's `ValueAnimation`.
/// Returns `(change_description, referenced_variables)`.
pub fn set_value_interlock(node: &mut Node, expr: Option<&str>) -> R<(String, Vec<String>)> {
    let ext = node.extension().ok_or_else(|| format!("'{}' has no ValueAnimation", node.name()))?;
    let mut anims = parse_ext(ext)?;
    let Some(Animation::Value(v)) = anims.iter_mut().find(|a| matches!(a, Animation::Value(_))) else {
        return Err(format!("'{}' has no ValueAnimation: cannot set ValueAnimation interlock", node.name()));
    };
    let (change, vars) = match expr.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let compiled = Expr::parse_cond(s)?;
            let vars = compiled.referenced_vars();
            let ui = compiled.ui_string();
            v.interlock = true;
            v.interlock_tag = compiled;
            (format!("interlock = {ui}"), vars)
        }
        None => {
            v.interlock = false;
            v.interlock_tag = Expr::unused_cond();
            ("interlock = (cleared)".into(), Vec::new())
        }
    };
    node.set_extension(&write_ext(&anims)?)?;
    Ok((change, vars))
}

/// Sets or clears (`None` / empty) a composite visibility condition on any non-group node's
/// `VisibilityAnimation` (preserving any existing blink animation).
/// Returns `(change_description, referenced_variables)`.
pub fn set_visibility_expr(node: &mut Node, expr: Option<&str>) -> R<(String, Vec<String>)> {
    if node.is_group() {
        return Err(format!("'{}' is a group: set visibility on its child objects instead", node.name()));
    }
    let mut anims = match node.extension() {
        Some(ext) => parse_ext(ext)?,
        None => Vec::new(),
    };
    let (change, vars) = match expr.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let compiled = Expr::parse_cond(s)?;
            let vars = compiled.referenced_vars();
            let ui = compiled.ui_string();
            let mut vis = anims
                .iter()
                .find_map(|a| if let Animation::Visibility(v) = a { Some(v.clone()) } else { None })
                .unwrap_or_else(|| {
                    let mut v = Visibility::when(Expr::unused_cond());
                    v.visible = false;
                    v
                });
            vis.visible = true;
            vis.visible_expr = compiled;
            set(&mut anims, Animation::Visibility(vis));
            (format!("visibility = {ui}"), vars)
        }
        None => {
            if let Some(Animation::Visibility(vis)) = anims.iter_mut().find(|a| matches!(a, Animation::Visibility(_))) {
                vis.visible = false;
                vis.visible_expr = Expr::unused_cond();
                if !vis.blink {
                    remove(&mut anims, Kind::Visibility);
                }
            }
            ("visibility = (cleared)".into(), Vec::new())
        }
    };
    node.set_extension(&write_ext(&anims)?)?;
    Ok((change, vars))
}

/// Sets the displayed value expression (`value_expr`) on a node's existing `ValueAnimation`,
/// compiling according to its configured `data_type` (0 = Discrete, 1 = Integer, 2 = Real,
/// 3 = String). Returns `(change_description, referenced_variables)`.
pub fn set_value_expr(node: &mut Node, expr: &str) -> R<(String, Vec<String>)> {
    let ext = node.extension().ok_or_else(|| format!("'{}' has no ValueAnimation", node.name()))?;
    let mut anims = parse_ext(ext)?;
    let Some(Animation::Value(v)) = anims.iter_mut().find(|a| matches!(a, Animation::Value(_))) else {
        return Err(format!("'{}' has no ValueAnimation: cannot set 'variable' on {}", node.name(), node.kind()));
    };
    let s = expr.trim();
    if s.is_empty() {
        return Err(format!("'{}': ValueAnimation variable/expression cannot be empty", node.name()));
    }
    let mut compiled = match v.data_type {
        0 => Expr::parse_cond(s)?,
        1 => Expr::parse_value(s, ValueKind::Int)?,
        2 => Expr::parse_value(s, ValueKind::Float)?,
        3 => Expr::parse_value(s, ValueKind::String)?,
        other => return Err(format!("'{}': unsupported ValueAnimation data_type {other}", node.name())),
    };
    if v.value_expr.ph_flags != 0 {
        compiled.ph_flags = v.value_expr.ph_flags;
    }
    let vars = compiled.referenced_vars();
    let ui = compiled.ui_string();
    v.enable = true;
    v.value_expr = compiled;
    node.set_extension(&write_ext(&anims)?)?;
    Ok((format!("variable = {ui}"), vars))
}

/// Sets or clears (`None` / empty) the `input_status_tag` bit destination on a node's existing
/// `ValueAnimation`. Returns `(change_description, referenced_variables)`.
pub fn set_value_input_status(node: &mut Node, expr: Option<&str>) -> R<(String, Vec<String>)> {
    let ext = node.extension().ok_or_else(|| format!("'{}' has no ValueAnimation", node.name()))?;
    let mut anims = parse_ext(ext)?;
    let Some(Animation::Value(v)) = anims.iter_mut().find(|a| matches!(a, Animation::Value(_))) else {
        return Err(format!("'{}' has no ValueAnimation: cannot set input_status", node.name()));
    };
    let (change, vars) = match expr.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            if !is_valid_var_path(s) {
                return Err(format!("'{}': invalid input_status variable '{s}'", node.name()));
            }
            let tag = format!("TagDB.{s}");
            let mut e = Expr::unused(2, 2);
            e.raw = raw_ref(s);
            e.build = tag.clone();
            e.cfg_build = tag.clone();
            e.valid_build = 0;
            e.literal_type = 2;
            e.used_tags = format!("{s}\n");
            e.cg_dependence = format!("{tag}\n");
            e.cg_single_quality = format!("{tag}\n");
            e.last_validated_type = 2;
            if v.input_status_tag.ph_flags != 0 {
                e.ph_flags = v.input_status_tag.ph_flags;
            }
            v.input_status = true;
            v.input_status_tag = e;
            (format!("input_status = {s}"), vec![s.to_owned()])
        }
        None => {
            v.input_status = false;
            v.input_status_tag = Expr::unused(2, 2);
            ("input_status = (cleared)".into(), Vec::new())
        }
    };
    node.set_extension(&write_ext(&anims)?)?;
    Ok((change, vars))
}

fn parse_anim_bool(key: &str, v: &str) -> R<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "si" | "sí" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!("'{key}' expects a boolean (true/false), got '{v}'")),
    }
}

fn parse_anim_i16_range(key: &str, v: &str, min: i16, max: i16) -> R<i16> {
    let n: i16 = v
        .trim()
        .parse()
        .map_err(|_| format!("'{key}' expects an integer in {min}..={max}, got '{v}'"))?;
    if !(min..=max).contains(&n) {
        return Err(format!("'{key}' must be between {min} and {max}, got {n}"));
    }
    Ok(n)
}

/// Compact summary of numeric or string formatting on a node's `ValueAnimation`, if enabled.
pub fn value_numeric_summary(node: &Node) -> Option<String> {
    let ext = node.extension()?;
    let anims = parse_ext(ext).ok()?;
    anims.into_iter().find_map(|a| match a {
        Animation::Value(v) if v.enable => match v.data_type {
            1 => {
                let fmt = match v.format {
                    0 => "Dec",
                    1 => "Hex",
                    2 => "Oct",
                    3 => "Bin",
                    _ => "Dec",
                };
                Some(format!("numeric=Integer/{fmt} whole={} decimals={}", v.integer, v.fraction))
            }
            2 => Some(format!("numeric=Real whole={} decimals={}", v.integer, v.fraction)),
            3 => Some(format!("length={}", v.display_length)),
            _ => None,
        },
        _ => None,
    })
}

fn edit_value_anim<F>(node: &mut Node, op_name: &str, f: F) -> R<(String, Vec<String>)>
where
    F: FnOnce(&mut Value) -> R<(String, Vec<String>)>,
{
    let ext = node.extension().ok_or_else(|| format!("'{}' has no ValueAnimation", node.name()))?;
    let mut anims = parse_ext(ext)?;
    let Some(Animation::Value(v)) = anims.iter_mut().find(|a| matches!(a, Animation::Value(_))) else {
        return Err(format!(
            "'{}' has no ValueAnimation: cannot set '{op_name}' on {}",
            node.name(),
            node.kind()
        ));
    };
    let out = f(v)?;
    node.set_extension(&write_ext(&anims)?)?;
    Ok(out)
}

/// Updates animation-backed properties on a leaf node (`variable`, `data_type`, `format`,
/// `whole_digits`, `decimal_digits`, `zero_suppress`, `round_off`, `display_length`,
/// `input_status`, `interlock` on `ValueAnimation`; `visibility` on `VisibilityAnimation`).
/// Returns `(changes, referenced_variables)`.
pub fn set_node_anim_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut add_vars = |vs: Vec<String>| {
        for var in vs {
            if !vars.contains(&var) {
                vars.push(var);
            }
        }
    };
    let has_variable_prop = props.keys().any(|k| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "variable" | "var" | "tag" | "value" | "value_expr" | "valueexpr"
        )
    });
    let mut ordered: Vec<(&String, &String)> = props.iter().collect();
    ordered.sort_by_key(|(k, _)| match k.to_ascii_lowercase().as_str() {
        "data_type" | "numeric_type" | "variable_type" | "datatype" | "numerictype" | "type" => 0u8,
        "variable" | "var" | "tag" | "value" | "value_expr" | "valueexpr" => 1u8,
        _ => 2u8,
    });
    for (key, value) in ordered {
        match key.to_ascii_lowercase().as_str() {
            "data_type" | "numeric_type" | "variable_type" | "datatype" | "numerictype" | "type" => {
                let v_str = value.trim();
                let (new_dt, label) = match v_str.to_ascii_lowercase().as_str() {
                    "discrete" | "bool" | "boolean" | "0" => (0i16, "Discrete"),
                    "integer" | "int" | "1" => (1i16, "Integer"),
                    "real" | "float" | "2" => (2i16, "Real"),
                    "string" | "3" => (3i16, "String"),
                    _ => {
                        return Err(format!(
                            "'{}' property '{key}' expects discrete/integer/real/string, got '{v_str}'",
                            node.name()
                        ));
                    }
                };
                let (ch, vs) = edit_value_anim(node, key, |v| {
                    let old_dt = v.data_type;
                    v.data_type = new_dt;
                    let mut recompiled_vars = Vec::new();
                    if old_dt != new_dt && !has_variable_prop && v.enable && !v.value_expr.is_empty() {
                        let ui_src = v.value_expr.ui_string();
                        let mut compiled = match new_dt {
                            0 => Expr::parse_cond(&ui_src)?,
                            1 => Expr::parse_value(&ui_src, ValueKind::Int)?,
                            2 => Expr::parse_value(&ui_src, ValueKind::Float)?,
                            3 => Expr::parse_value(&ui_src, ValueKind::String)?,
                            _ => unreachable!(),
                        };
                        if v.value_expr.ph_flags != 0 {
                            compiled.ph_flags = v.value_expr.ph_flags;
                        }
                        recompiled_vars = compiled.referenced_vars();
                        v.value_expr = compiled;
                    }
                    Ok((format!("data_type = {label}"), recompiled_vars))
                })?;
                changes.push(ch);
                add_vars(vs);
            }
            "format" | "numeric_format" | "display_format" => {
                let v_str = value.trim();
                let (code, label) = match v_str.to_ascii_lowercase().as_str() {
                    "dec" | "decimal" | "0" => (0i16, "Dec"),
                    "hex" | "hexadecimal" | "1" => (1i16, "Hex"),
                    "oct" | "octal" | "2" => (2i16, "Oct"),
                    "bin" | "binary" | "3" => (3i16, "Bin"),
                    _ => {
                        return Err(format!(
                            "'{}' ValueAnimation property '{key}' expects dec/hex/oct/bin, got '{v_str}'",
                            node.name()
                        ));
                    }
                };
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.format = code;
                    Ok((format!("format = {label}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "whole_digits" | "digits" | "integer_digits" | "wholedigits" | "integerdigits" => {
                let n = parse_anim_i16_range(key, value, 1, 32)?;
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.integer = n;
                    v.display_digit = true;
                    Ok((format!("whole_digits = {n}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "decimal_digits" | "decimals" | "decimal_places" | "decimaldigits" | "decimalplaces" | "fraction"
            | "precision" => {
                let n = parse_anim_i16_range(key, value, 0, 15)?;
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.fraction = n;
                    v.display_digit = true;
                    Ok((format!("decimal_digits = {n}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "zero_suppress" | "zerosuppress" | "suppress_leading_zeros" => {
                let on = parse_anim_bool(key, value)?;
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.zero_suppress = on;
                    Ok((format!("zero_suppress = {on}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "round_off" | "roundoff" => {
                let on = parse_anim_bool(key, value)?;
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.round_off = on;
                    Ok((format!("round_off = {on}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "display_length" | "length" | "displaylength" => {
                let n = parse_anim_i16_range(key, value, 1, 300)?;
                let (ch, _) = edit_value_anim(node, key, |v| {
                    v.display_length = n;
                    v.display_length_check = true;
                    Ok((format!("display_length = {n}"), Vec::new()))
                })?;
                changes.push(ch);
            }
            "variable" | "var" | "tag" | "value" | "value_expr" | "valueexpr" => {
                let (ch, vs) = set_value_expr(node, value)?;
                changes.push(ch);
                add_vars(vs);
            }
            "input_status" | "inputstatustag" | "input_status_tag" => {
                let v = value.trim();
                let (ch, vs) = set_value_input_status(node, (!v.is_empty()).then_some(v))?;
                changes.push(ch);
                add_vars(vs);
            }
            "interlock" | "interlock_tag" | "interlocktag" => {
                let v = value.trim();
                let (ch, vs) = set_value_interlock(node, (!v.is_empty()).then_some(v))?;
                changes.push(ch);
                add_vars(vs);
            }
            "visibility" | "visibility_control" | "visibilitycontrol" => {
                let v = value.trim();
                let (ch, vs) = set_visibility_expr(node, (!v.is_empty()).then_some(v))?;
                changes.push(ch);
                add_vars(vs);
            }
            _ => {
                return Err(format!(
                    "'{}' ({}) does not support property '{key}' (supported animation properties: variable, data_type, format, whole_digits, decimal_digits, zero_suppress, round_off, display_length, input_status, interlock, visibility)",
                    node.name(),
                    node.kind()
                ));
            }
        }
    }
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside expressions of all typed animations on `node`
/// (`Visibility`, `Color`, `Value`, `Fill`, `Position`, `Size`, `Rotate`), recompiling each
/// matched expression so `raw`, `build`, `cfg_build`, and tag lists stay consistent.
/// Returns how many expressions were updated.
pub fn replace_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    let Some(ext) = node.extension() else {
        return Ok(0);
    };
    let Ok(mut anims) = parse_ext(ext) else {
        return Ok(0);
    };
    let mut hits = 0;
    for a in &mut anims {
        match a {
            Animation::Visibility(v) => {
                if v.visible && v.visible_expr.replace_expr(old, new)? {
                    hits += 1;
                }
                if v.blink && v.blink_expr.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Color(c) => {
                for t in [&mut c.fore, &mut c.back, &mut c.line] {
                    if t.enable && t.control.replace_expr(old, new)? {
                        hits += 1;
                    }
                }
                if c.enable && c.ctrl_tag.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Value(v) => {
                if v.enable && v.value_expr.replace_expr(old, new)? {
                    hits += 1;
                }
                if v.input_status && v.input_status_tag.replace_expr(old, new)? {
                    hits += 1;
                }
                if v.interlock && v.interlock_tag.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Fill(f) => {
                if f.vertical.enable && f.vertical.control.replace_expr(old, new)? {
                    hits += 1;
                }
                if f.horizontal.enable && f.horizontal.control.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Position(p) => {
                if p.vertical.enable && p.vertical.control.replace_expr(old, new)? {
                    hits += 1;
                }
                if p.horizontal.enable && p.horizontal.control.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Size(s) => {
                if s.vertical.enable && s.vertical.control.replace_expr(old, new)? {
                    hits += 1;
                }
                if s.horizontal.enable && s.horizontal.control.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            Animation::Rotate(r) => {
                if r.enable && r.control.replace_expr(old, new)? {
                    hits += 1;
                }
            }
            _ => {}
        }
    }
    if hits > 0 {
        node.set_extension(&write_ext(&anims)?)?;
    }
    Ok(hits)
}

// ---------------------------------------------------------------------------------------------------------------
// TouchAnimation editing (Touch.ocx v12 on Image and graphical shapes)
// ---------------------------------------------------------------------------------------------------------------

/// Bit operation kind for `TouchAnimation` (`TouchOp::Bit.op`, values `0..=4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchBitOp {
    Set = 0,
    Reset = 1,
    Toggle = 2,
    MomentaryOn = 3,
    MomentaryOff = 4,
}

impl TouchBitOp {
    pub fn to_i16(self) -> i16 {
        self as i16
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TouchBitOp::Set => "BitSet",
            TouchBitOp::Reset => "Reset",
            TouchBitOp::Toggle => "Toggle",
            TouchBitOp::MomentaryOn => "MomentaryOn",
            TouchBitOp::MomentaryOff => "MomentaryOff",
        }
    }
}

/// Script trigger timing for `TouchAnimation` (`TouchOp::Script.script_type`, values `0..=2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchScriptTrigger {
    #[default]
    WhenTouch = 0,
    WhileTouch = 1,
    WhenRelease = 2,
}

impl TouchScriptTrigger {
    pub fn to_i16(self) -> i16 {
        self as i16
    }

    pub fn parse_str(raw: &str) -> R<TouchScriptTrigger> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "when_touch" | "whentouch" | "on_touch" | "touch" => Ok(TouchScriptTrigger::WhenTouch),
            "1" | "while_touch" | "whiletouch" | "while_pressed" => Ok(TouchScriptTrigger::WhileTouch),
            "2" | "when_release" | "whenrelease" | "on_release" | "release" => Ok(TouchScriptTrigger::WhenRelease),
            other => Err(format!(
                "invalid touch_script_trigger '{other}' (expected when_touch, while_touch, or when_release)"
            )),
        }
    }
}

/// Special operation kind for `TouchAnimation` (`TouchOp::Special`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TouchSpecialSpec {
    ChangePanel { panel: String },
    PreviousPanel,
    RestartRuntime,
    Configuration,
    ExitRuntime,
    ChangeSystemLang { lang_id: i16 },
    ChangeUserLang { lang_id: i16 },
    PlaySound { file: String, #[serde(default)] repeat: bool },
    StopSound,
}

/// A single row to attach to a `TouchAnimation`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TouchActionSpec {
    Bit {
        op: TouchBitOp,
        variable: String,
        #[serde(default)]
        condition: Option<String>,
    },
    Word {
        variable: String,
        value: String,
        #[serde(default)]
        condition: Option<String>,
    },
    Script {
        script: String,
        #[serde(default)]
        trigger: TouchScriptTrigger,
        #[serde(default)]
        condition: Option<String>,
    },
    Special {
        function: TouchSpecialSpec,
        #[serde(default)]
        condition: Option<String>,
    },
    OpenPopup {
        popup: String,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
        #[serde(default)]
        condition: Option<String>,
    },
    ClosePopup {
        /// Popup name/PanelID, or `None` / `"self"` to close the popup containing the object (`0xFFFF`).
        #[serde(default)]
        popup: Option<String>,
        #[serde(default)]
        condition: Option<String>,
    },
}

/// High-level edit specification for a `TouchAnimation` on an `Image` or graphical shape.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TouchAnimationSpec {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub touch_buzzer: Option<bool>,
    #[serde(default)]
    pub output_buzzer: Option<bool>,
    #[serde(default)]
    pub reverse: Option<bool>,
    /// When `Some`, replaces all touch rows; when `None`, preserves existing rows.
    #[serde(default)]
    pub actions: Option<Vec<TouchActionSpec>>,
}

/// Returns `true` if `node` supports `TouchAnimation` (`Image` and graphical shapes).
pub fn supports_touch_animation(node: &Node) -> bool {
    if node.is_group() {
        return false;
    }
    matches!(
        node.kind().as_str(),
        "Image" | "Rectangle" | "Circle" | "Line" | "Polyline" | "Polygon" | "Arc" | "Pie" | "Dot" | "BezierCurve" | "Text"
    )
}

/// Returns `true` if `key` is a `TouchAnimation` property key handled by [`set_touch_properties`].
pub fn is_touch_property_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "touch"
            | "touch_enable"
            | "touch_enabled"
            | "touchenable"
            | "touchenabled"
            | "touch_buzzer"
            | "touchbuzzer"
            | "touch_output_buzzer"
            | "output_buzzer"
            | "outputbuzzer"
            | "touch_reverse"
            | "reverse_on_touch"
            | "reverseontouch"
            | "touch_action"
            | "touch_actions"
            | "touch_op"
            | "touch_script"
            | "touch_script_trigger"
            | "touch_condition"
    )
}

/// Removes `TouchAnimation` (`Kind::Touch`) from `node`'s animation extension.
/// Returns `Ok(true)` if a `TouchAnimation` was present and removed, `Ok(false)` otherwise.
pub fn remove_touch_animation(node: &mut Node) -> R<bool> {
    let Some(ext) = node.extension() else {
        return Ok(false);
    };
    let mut anims = parse_ext(ext)?;
    let before = anims.len();
    remove(&mut anims, Kind::Touch);
    if anims.len() == before {
        return Ok(false);
    }
    node.set_extension(&write_ext(&anims)?)?;
    Ok(true)
}

/// Parses a single `TouchAnimation` action shorthand string (e.g. `"bit_toggle:Folder.xCmd"`,
/// `"word_set:Folder.iMode=2"`, `"change_panel:Main"`, `"open_popup:Confirm"`,
/// `"open_popup:Confirm@100,50"`, `"close_popup:self"`, `"previous_panel"`, `"script:Sys.beep();"`).
pub fn parse_touch_action_shorthand(raw: &str, condition: Option<&str>) -> R<TouchActionSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("touch_action cannot be empty".into());
    }
    let cond = condition.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    if trimmed.starts_with('{') {
        let mut spec: TouchActionSpec = serde_json::from_str(trimmed)
            .map_err(|e| format!("invalid JSON touch_action: {e}"))?;
        if cond.is_some() {
            match &mut spec {
                TouchActionSpec::Bit { condition, .. }
                | TouchActionSpec::Word { condition, .. }
                | TouchActionSpec::Script { condition, .. }
                | TouchActionSpec::Special { condition, .. }
                | TouchActionSpec::OpenPopup { condition, .. }
                | TouchActionSpec::ClosePopup { condition, .. } => {
                    if condition.is_none() {
                        *condition = cond;
                    }
                }
            }
        }
        return Ok(spec);
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "previous_panel" | "previouspanel" => {
            return Ok(TouchActionSpec::Special { function: TouchSpecialSpec::PreviousPanel, condition: cond });
        }
        "restart_runtime" | "restartruntime" => {
            return Ok(TouchActionSpec::Special { function: TouchSpecialSpec::RestartRuntime, condition: cond });
        }
        "configuration" => {
            return Ok(TouchActionSpec::Special { function: TouchSpecialSpec::Configuration, condition: cond });
        }
        "exit_runtime" | "exitruntime" => {
            return Ok(TouchActionSpec::Special { function: TouchSpecialSpec::ExitRuntime, condition: cond });
        }
        "stop_sound" | "stopsound" => {
            return Ok(TouchActionSpec::Special { function: TouchSpecialSpec::StopSound, condition: cond });
        }
        "close_popup" | "closepopup" => {
            return Ok(TouchActionSpec::ClosePopup { popup: None, condition: cond });
        }
        _ => {}
    }
    let Some((verb, arg)) = trimmed.split_once(':') else {
        return Err(format!(
            "invalid touch_action '{trimmed}' (expected verb:arg such as bit_set:Var, bit_reset:Var, bit_toggle:Var, bit_momentary_on:Var, bit_momentary_off:Var, word_set:Var=Value, change_panel:Panel, open_popup:Popup[@x,y], close_popup:Popup|self, script:Code, or previous_panel)"
        ));
    };
    let arg = arg.trim();
    match verb.trim().to_ascii_lowercase().as_str() {
        "bit_set" | "set" => Ok(TouchActionSpec::Bit { op: TouchBitOp::Set, variable: arg.to_owned(), condition: cond }),
        "bit_reset" | "reset" => Ok(TouchActionSpec::Bit { op: TouchBitOp::Reset, variable: arg.to_owned(), condition: cond }),
        "bit_toggle" | "toggle" => Ok(TouchActionSpec::Bit { op: TouchBitOp::Toggle, variable: arg.to_owned(), condition: cond }),
        "bit_momentary_on" | "momentary_on" => {
            Ok(TouchActionSpec::Bit { op: TouchBitOp::MomentaryOn, variable: arg.to_owned(), condition: cond })
        }
        "bit_momentary_off" | "momentary_off" => {
            Ok(TouchActionSpec::Bit { op: TouchBitOp::MomentaryOff, variable: arg.to_owned(), condition: cond })
        }
        "word_set" | "word" => {
            let Some((var, val)) = arg.split_once('=') else {
                return Err(format!("word_set expects 'word_set:Variable=Value', got '{trimmed}'"));
            };
            Ok(TouchActionSpec::Word {
                variable: var.trim().to_owned(),
                value: val.trim().to_owned(),
                condition: cond,
            })
        }
        "script" => Ok(TouchActionSpec::Script {
            script: arg.to_owned(),
            trigger: TouchScriptTrigger::WhenTouch,
            condition: cond,
        }),
        "change_panel" | "changepanel" => {
            if arg.is_empty() {
                return Err("change_panel requires a panel name or PanelID".into());
            }
            Ok(TouchActionSpec::Special {
                function: TouchSpecialSpec::ChangePanel { panel: arg.to_owned() },
                condition: cond,
            })
        }
        "open_popup" | "openpopup" => {
            if arg.is_empty() {
                return Err("open_popup requires a popup name or PanelID".into());
            }
            if let Some((pop, coords)) = arg.split_once('@') {
                let Some((xs, ys)) = coords.split_once(',') else {
                    return Err(format!("open_popup position expects '@x,y', got '{trimmed}'"));
                };
                let x: i32 = xs.trim().parse().map_err(|_| format!("invalid popup X '{xs}'"))?;
                let y: i32 = ys.trim().parse().map_err(|_| format!("invalid popup Y '{ys}'"))?;
                Ok(TouchActionSpec::OpenPopup { popup: pop.trim().to_owned(), x: Some(x), y: Some(y), condition: cond })
            } else {
                Ok(TouchActionSpec::OpenPopup { popup: arg.to_owned(), x: None, y: None, condition: cond })
            }
        }
        "close_popup" | "closepopup" => {
            let popup = if arg.is_empty() || arg.eq_ignore_ascii_case("self") || arg == "-1" {
                None
            } else {
                Some(arg.to_owned())
            };
            Ok(TouchActionSpec::ClosePopup { popup, condition: cond })
        }
        "play_sound" | "playsound" => {
            if arg.is_empty() {
                return Err("play_sound requires a sound file alias".into());
            }
            Ok(TouchActionSpec::Special {
                function: TouchSpecialSpec::PlaySound { file: arg.to_owned(), repeat: false },
                condition: cond,
            })
        }
        other => Err(format!("unsupported touch_action verb '{other}'")),
    }
}

/// Configures or updates the `TouchAnimation` (`Touch.ocx` v12) on an `Image` or graphical shape.
///
/// `resolve_panel(is_popup, query)` resolves a base panel (`is_popup == false`) or popup window
/// (`is_popup == true`) name/path/ID to its numeric 16-bit `PanelID`.
///
/// Returns `(change_descriptions, referenced_variables)`.
pub fn set_touch_animation(
    node: &mut Node,
    spec: &TouchAnimationSpec,
    resolve_panel: &dyn Fn(bool, &str) -> R<u16>,
) -> R<(Vec<String>, Vec<String>)> {
    use super::action::touch::{
        popup_action, popup_position, special_fn, TouchAnimation, TouchOp, TouchPopupPosition, TouchPopupTarget,
        TouchRow, TouchSpecial, TouchWordSource, VERSION as TOUCH_VERSION,
    };

    if !supports_touch_animation(node) {
        return Err(format!(
            "'{}' ({}) does not support TouchAnimation (supported on Image and graphical shapes; for Switch use set_actions)",
            node.name(),
            node.kind()
        ));
    }

    let mut ta = match TouchAnimation::from_node(node) {
        Some(Ok(existing)) => existing,
        Some(Err(e)) => return Err(format!("failed to parse existing TouchAnimation on '{}': {e}", node.name())),
        None => TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: Vec::new(),
        },
    };
    ta.version = TOUCH_VERSION;

    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut push_var = |v: &str| {
        let v = v.trim();
        if !v.is_empty() && !vars.iter().any(|x| x == v) {
            vars.push(v.to_owned());
        }
    };

    if let Some(en) = spec.enabled {
        ta.enable_touch = en;
        changes.push(format!("touch_enable = {en}"));
    }
    if let Some(tb) = spec.touch_buzzer {
        ta.touch_buzzer = tb;
        changes.push(format!("touch_buzzer = {tb}"));
    }
    if let Some(ob) = spec.output_buzzer {
        ta.output_buzzer = ob;
        changes.push(format!("touch_output_buzzer = {ob}"));
    }
    if let Some(rev) = spec.reverse {
        ta.reverse = rev;
        changes.push(format!("touch_reverse = {rev}"));
    }

    if let Some(actions) = &spec.actions {
        let mut rows = Vec::with_capacity(actions.len());
        for (idx, act) in actions.iter().enumerate() {
            let cond_str = match act {
                TouchActionSpec::Bit { condition, .. }
                | TouchActionSpec::Word { condition, .. }
                | TouchActionSpec::Script { condition, .. }
                | TouchActionSpec::Special { condition, .. }
                | TouchActionSpec::OpenPopup { condition, .. }
                | TouchActionSpec::ClosePopup { condition, .. } => condition.as_deref(),
            };
            let (always_condition, condition) = match cond_str.map(str::trim).filter(|s| !s.is_empty()) {
                Some(cs) => {
                    let ce = Expr::parse_cond(cs)?;
                    for v in ce.referenced_vars() {
                        push_var(&v);
                    }
                    (1i16, Some(ce))
                }
                None => (0i16, None),
            };

            let (op, desc) = match act {
                TouchActionSpec::Bit { op, variable, .. } => {
                    let v = variable.trim();
                    if !is_valid_var_path(v) {
                        return Err(format!("TouchAnimation bit destination '{v}' is not a valid variable path"));
                    }
                    push_var(v);
                    (TouchOp::Bit { op: op.to_i16(), dest: Expr::bit_dest(v) }, format!("{}({v})", op.as_str()))
                }
                TouchActionSpec::Word { variable, value, .. } => {
                    let v = variable.trim();
                    if !is_valid_var_path(v) {
                        return Err(format!("TouchAnimation word destination '{v}' is not a valid variable path"));
                    }
                    push_var(v);
                    let val = value.trim();
                    if val.is_empty() {
                        return Err("TouchAnimation word value cannot be empty".into());
                    }
                    let (src_type, source) = if val.parse::<f64>().is_ok() {
                        (0i16, TouchWordSource::Constant(val.to_owned()))
                    } else {
                        let expr = Expr::parse_value(val, ValueKind::Int)?;
                        for rv in expr.referenced_vars() {
                            push_var(&rv);
                        }
                        (1i16, TouchWordSource::Expr(expr))
                    };
                    (
                        TouchOp::Word { src_type, dest: Expr::word_dest(v), source },
                        format!("Word({v} = {val})"),
                    )
                }
                TouchActionSpec::Script { script, trigger, .. } => {
                    let src = crate::script::normalize(script);
                    if src.trim().is_empty() {
                        return Err("TouchAnimation script cannot be empty".into());
                    }
                    (
                        TouchOp::Script { script_type: trigger.to_i16(), source: src },
                        format!("Script({trigger:?})"),
                    )
                }
                TouchActionSpec::Special { function, .. } => {
                    let (sp, label) = match function {
                        TouchSpecialSpec::ChangePanel { panel } => {
                            let id = resolve_panel(false, panel)?;
                            (TouchSpecial::ChangePanel(id), format!("ChangePanel(P{id})"))
                        }
                        TouchSpecialSpec::PreviousPanel => {
                            (TouchSpecial::Simple(special_fn::PREVIOUS_PANEL), "PreviousPanel".into())
                        }
                        TouchSpecialSpec::RestartRuntime => {
                            (TouchSpecial::Simple(special_fn::RESTART_RUNTIME), "RestartRuntime".into())
                        }
                        TouchSpecialSpec::Configuration => {
                            (TouchSpecial::Simple(special_fn::CONFIGURATION), "Configuration".into())
                        }
                        TouchSpecialSpec::ExitRuntime => {
                            (TouchSpecial::Simple(special_fn::EXIT_RUNTIME), "ExitRuntime".into())
                        }
                        TouchSpecialSpec::ChangeSystemLang { lang_id } => {
                            (TouchSpecial::ChangeSystemLang(*lang_id), format!("ChangeSystemLang({lang_id})"))
                        }
                        TouchSpecialSpec::ChangeUserLang { lang_id } => {
                            (TouchSpecial::ChangeUserLang(*lang_id), format!("ChangeUserLang({lang_id})"))
                        }
                        TouchSpecialSpec::PlaySound { file, repeat } => (
                            TouchSpecial::PlaySound { play_mode: i16::from(*repeat), file: file.clone() },
                            format!("PlaySound({file})"),
                        ),
                        TouchSpecialSpec::StopSound => {
                            (TouchSpecial::Simple(special_fn::STOP_SOUND), "StopSound".into())
                        }
                    };
                    (TouchOp::Special(sp), label)
                }
                TouchActionSpec::OpenPopup { popup, x, y, .. } => {
                    let id = resolve_panel(true, popup)?;
                    let (position, pos_desc) = match (x, y) {
                        (Some(px), Some(py)) => (
                            Some(TouchPopupPosition::AtPosition {
                                x: Expr::number(*px as f64),
                                y: Expr::number(*py as f64),
                            }),
                            format!("@{px},{py}"),
                        ),
                        (None, None) => (
                            Some(TouchPopupPosition::Mode(popup_position::CENTERED)),
                            "Centered".into(),
                        ),
                        _ => return Err("TouchAnimation open_popup requires both x and y, or neither".into()),
                    };
                    (
                        TouchOp::PopupPanel {
                            action: popup_action::OPEN,
                            target: TouchPopupTarget::ByPanelId(id),
                            position,
                        },
                        format!("OpenPopup(P{id}, {pos_desc})"),
                    )
                }
                TouchActionSpec::ClosePopup { popup, .. } => {
                    let (id, label) = match popup.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        None => (u16::MAX, "self".into()),
                        Some(p) if p.eq_ignore_ascii_case("self") || p == "-1" => (u16::MAX, "self".into()),
                        Some(p) => {
                            let id = resolve_panel(true, p)?;
                            (id, format!("P{id}"))
                        }
                    };
                    (
                        TouchOp::PopupPanel {
                            action: popup_action::CLOSE,
                            target: TouchPopupTarget::ByPanelId(id),
                            position: None,
                        },
                        format!("ClosePopup({label})"),
                    )
                }
            };

            rows.push(TouchRow { always_condition, condition, op, internal_id: idx as i16 });
            changes.push(format!("touch += {desc}"));
        }
        ta.rows = rows;
    }

    if changes.is_empty() {
        return Err("no TouchAnimation changes specified".into());
    }

    ta.set_on_node(node)?;
    // Verify strict binary round-trip immediately.
    let reparsed = TouchAnimation::from_node(node)
        .ok_or("internal verification failed: TouchAnimation missing after write")??;
    if reparsed != ta {
        return Err("internal verification failed: TouchAnimation round-trip mismatch".into());
    }
    Ok((changes, vars))
}

/// Applies string-map `TouchAnimation` properties (for `SetProperties`) on an `Image` or graphical shape.
///
/// Supported keys:
/// - `touch` (`clear`/`remove`/`none` to remove, or boolean to toggle enable)
/// - `touch_enable` / `touch_enabled` (`true`/`false`)
/// - `touch_buzzer` (`true`/`false`)
/// - `touch_output_buzzer` / `output_buzzer` (`true`/`false`)
/// - `touch_reverse` / `reverse_on_touch` (`true`/`false`)
/// - `touch_action` / `touch_op` (`clear`/`remove`/`none`, shorthand like `bit_toggle:Var`,
///   `word_set:Var=1`, `change_panel:Main`, `open_popup:Pop[@x,y]`, `close_popup:Pop|self`,
///   `script:...`, or JSON `TouchActionSpec`)
/// - `touch_actions` (JSON array of `TouchActionSpec`)
/// - `touch_script` (raw script source) + optional `touch_script_trigger` (`when_touch`/`while_touch`/`when_release`)
/// - `touch_condition` (optional boolean condition expression applied to `touch_action` / `touch_script`)
pub fn set_touch_properties(
    node: &mut Node,
    props: &BTreeMap<String, String>,
    resolve_panel: &dyn Fn(bool, &str) -> R<u16>,
) -> R<(Vec<String>, Vec<String>)> {
    if props.is_empty() {
        return Err("no touch properties specified".into());
    }
    let get = |keys: &[&str]| -> Option<&str> {
        props
            .iter()
            .find(|(k, _)| keys.iter().any(|want| k.eq_ignore_ascii_case(want)))
            .map(|(_, v)| v.as_str())
    };

    if let Some(raw) = get(&["touch", "touch_action", "touch_op", "touch_actions"]) {
        let low = raw.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "clear" | "remove" | "none" | "") && props.len() == 1 {
            let removed = remove_touch_animation(node)?;
            return Ok((
                vec![if removed { "touch = (removed)".into() } else { "touch = (none)".into() }],
                Vec::new(),
            ));
        }
    }

    let mut spec = TouchAnimationSpec::default();
    let condition = get(&["touch_condition"]).map(str::trim).filter(|s| !s.is_empty());
    let script_trigger = match get(&["touch_script_trigger"]) {
        Some(t) => TouchScriptTrigger::parse_str(t)?,
        None => TouchScriptTrigger::WhenTouch,
    };

    for (k, v) in props {
        match k.to_ascii_lowercase().as_str() {
            "touch" => {
                let low = v.trim().to_ascii_lowercase();
                if matches!(low.as_str(), "clear" | "remove" | "none") {
                    remove_touch_animation(node)?;
                    return Ok((vec!["touch = (removed)".into()], Vec::new()));
                }
                spec.enabled = Some(parse_anim_bool(k, v)?);
            }
            "touch_enable" | "touch_enabled" | "touchenable" | "touchenabled" => {
                spec.enabled = Some(parse_anim_bool(k, v)?);
            }
            "touch_buzzer" | "touchbuzzer" => {
                spec.touch_buzzer = Some(parse_anim_bool(k, v)?);
            }
            "touch_output_buzzer" | "output_buzzer" | "outputbuzzer" => {
                spec.output_buzzer = Some(parse_anim_bool(k, v)?);
            }
            "touch_reverse" | "reverse_on_touch" | "reverseontouch" => {
                spec.reverse = Some(parse_anim_bool(k, v)?);
            }
            "touch_action" | "touch_op" => {
                let low = v.trim().to_ascii_lowercase();
                if matches!(low.as_str(), "clear" | "remove" | "none" | "") {
                    spec.actions = Some(Vec::new());
                } else {
                    let act = parse_touch_action_shorthand(v, condition)?;
                    spec.actions.get_or_insert_with(Vec::new).push(act);
                }
            }
            "touch_actions" => {
                let list: Vec<TouchActionSpec> = serde_json::from_str(v.trim())
                    .map_err(|e| format!("invalid JSON touch_actions: {e}"))?;
                spec.actions.get_or_insert_with(Vec::new).extend(list);
            }
            "touch_script" => {
                let act = TouchActionSpec::Script {
                    script: v.clone(),
                    trigger: script_trigger,
                    condition: condition.map(str::to_owned),
                };
                spec.actions.get_or_insert_with(Vec::new).push(act);
            }
            "touch_script_trigger" | "touch_condition" => {}
            other => return Err(format!("unsupported touch property '{other}'")),
        }
    }

    set_touch_animation(node, &spec, resolve_panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::guid_bytes;
    use crate::widgets::shapes::{self, Text};

    #[test]
    fn anim_expr_parse_cond_and_roundtrip() {
        let e = Expr::parse_cond("HMI_Local_SET == 3").unwrap();
        assert_eq!(e.raw, "{T,2:2.0,HMI_Local_SET} == 3");
        assert_eq!(e.build, "(TagDB.HMI_Local_SET.getIntValue(0)) ==3");
        assert_eq!(e.cfg_build, e.build);
        assert_eq!((e.valid_build, e.data_type, e.expr_type, e.literal_type, e.last_validated_type), (0, 0x20, 8, 8, 0x20));
        assert_eq!(e.referenced_vars(), vec!["HMI_Local_SET"]);
        assert_eq!(e.ui_string(), "HMI_Local_SET == 3");

        let mut w = Writer::new();
        e.write(&mut w);
        let back = Expr::read(&mut Reader::new(&w.o)).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn sets_and_replaces_value_animation_interlock_and_visibility() {
        let txt = Text::default_text("000");
        let guid = guid_bytes(shapes::GUID_TEXT).unwrap();
        let val = Value::by_var("SET3_Val", false, 5, 0, true);
        let ext = write_ext(&[Animation::Value(val)]).unwrap();
        let mut node = Node::new_leaf(guid, "TxtDisp01", [10, 10, 60, 20], &ext, &txt.write()).unwrap();

        assert_eq!(value_interlock(&node), None);
        let (ch, vars) = set_value_interlock(&mut node, Some("HMI_Local_SET == 3")).unwrap();
        assert_eq!(ch, "interlock = HMI_Local_SET == 3");
        assert_eq!(vars, vec!["HMI_Local_SET"]);
        assert_eq!(value_interlock(&node).as_deref(), Some("HMI_Local_SET == 3"));

        // Verify strict extension roundtrip.
        let parsed = parse_ext(node.extension().unwrap()).unwrap();
        assert_eq!(write_ext(&parsed).unwrap(), node.extension().unwrap());

        // Replace interlock expression via `replace_expressions`.
        assert_eq!(replace_expressions(&mut node, "HMI_Local_SET == 3", "HMI_Local_SET == 5").unwrap(), 1);
        assert_eq!(value_interlock(&node).as_deref(), Some("HMI_Local_SET == 5"));
        let parsed2 = parse_ext(node.extension().unwrap()).unwrap();
        let Animation::Value(v) = &parsed2[0] else { panic!() };
        assert_eq!(v.interlock_tag.build, "(TagDB.HMI_Local_SET.getIntValue(0)) ==5");

        // Composite visibility expression on the same node.
        let (vch, vvars) = set_visibility_expr(&mut node, Some("HMI_Local_SET == 5 && !SET5_Hide")).unwrap();
        assert_eq!(vch, "visibility = HMI_Local_SET == 5 && !SET5_Hide");
        assert_eq!(vvars, vec!["HMI_Local_SET", "SET5_Hide"]);

        // Clear interlock.
        let (cch, cvars) = set_value_interlock(&mut node, None).unwrap();
        assert_eq!(cch, "interlock = (cleared)");
        assert!(cvars.is_empty());
        assert_eq!(value_interlock(&node), None);
    }

    #[test]
    fn rebind_value_animation_variable_input_status_and_replace_all_anim_kinds() {
        let txt = Text::default_text("000");
        let guid = guid_bytes(shapes::GUID_TEXT).unwrap();
        let val = Value::by_var("SET3_Val", true, 5, 2, true);
        let fill = Fill::by_var(Expr::var("SET3_Lvl", Use::Int), true, 0.0, 100.0);
        let rot = Rotate::by_var(Expr::var("SET3_Ang", Use::Int), 0.0, 100.0, 0.0, 360.0);
        let ext = write_ext(&[Animation::Value(val), Animation::Fill(fill), Animation::Rotate(rot)]).unwrap();
        let mut node = Node::new_leaf(guid, "TxtDisp02", [10, 10, 80, 20], &ext, &txt.write()).unwrap();

        let props: BTreeMap<String, String> = [
            ("variable".into(), "SET5_Val".into()),
            ("input_status".into(), "SET5_InStat".into()),
        ]
        .into();
        let (ch, vars) = set_node_anim_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 2);
        assert!(vars.contains(&"SET5_Val".to_owned()));
        assert!(vars.contains(&"SET5_InStat".to_owned()));

        let anims = parse_ext(node.extension().unwrap()).unwrap();
        assert_eq!(write_ext(&anims).unwrap(), node.extension().unwrap());
        let Animation::Value(v) = anims.iter().find(|a| matches!(a, Animation::Value(_))).unwrap() else { unreachable!() };
        assert_eq!(v.value_expr.build, "(TagDB.SET5_Val.getFloatValue(0))");
        assert!(v.input_status);
        assert_eq!(v.input_status_tag.build, "TagDB.SET5_InStat");

        // replace_expressions covers Fill, Rotate, and Value.
        assert_eq!(replace_expressions(&mut node, "SET3_", "SET5_").unwrap(), 2);
        let anims2 = parse_ext(node.extension().unwrap()).unwrap();
        let Animation::Fill(f) = anims2.iter().find(|a| matches!(a, Animation::Fill(_))).unwrap() else { unreachable!() };
        assert_eq!(f.vertical.control.build, "(TagDB.SET5_Lvl.getIntValue(0))");
        let Animation::Rotate(r) = anims2.iter().find(|a| matches!(a, Animation::Rotate(_))).unwrap() else { unreachable!() };
        assert_eq!(r.control.build, "(TagDB.SET5_Ang.getIntValue(0))");

        // Clear input_status.
        set_value_input_status(&mut node, None).unwrap();
        let anims3 = parse_ext(node.extension().unwrap()).unwrap();
        let Animation::Value(v3) = anims3.iter().find(|a| matches!(a, Animation::Value(_))).unwrap() else { unreachable!() };
        assert!(!v3.input_status);
    }

    #[test]
    fn edits_value_animation_numeric_formatting_and_summarizes() {
        let txt = Text::default_text("0.00");
        let guid = guid_bytes(shapes::GUID_TEXT).unwrap();
        let val = Value::by_var("SET5_PM1_FP", false, 4, 0, true);
        let ext = write_ext(&[Animation::Value(val)]).unwrap();
        let mut node = Node::new_leaf(guid, "TxtFP", [10, 10, 80, 20], &ext, &txt.write()).unwrap();

        assert_eq!(value_numeric_summary(&node).as_deref(), Some("numeric=Integer/Dec whole=4 decimals=0"));

        let props: BTreeMap<String, String> = [
            ("data_type".into(), "real".into()),
            ("whole_digits".into(), "1".into()),
            ("decimal_digits".into(), "2".into()),
            ("zero_suppress".into(), "false".into()),
            ("round_off".into(), "true".into()),
        ]
        .into();
        let (ch, vars) = set_node_anim_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 5);
        assert_eq!(vars, vec!["SET5_PM1_FP"]);

        let anims = parse_ext(node.extension().unwrap()).unwrap();
        assert_eq!(write_ext(&anims).unwrap(), node.extension().unwrap());
        let Animation::Value(v) = &anims[0] else { panic!() };
        assert_eq!((v.data_type, v.integer, v.fraction, v.zero_suppress, v.round_off), (2, 1, 2, false, true));
        assert_eq!(v.value_expr.build, "(TagDB.SET5_PM1_FP.getFloatValue(0))");
        assert_eq!(value_numeric_summary(&node).as_deref(), Some("numeric=Real whole=1 decimals=2"));
    }

    #[test]
    fn touch_animation_crud_on_image_and_shapes() {
        use crate::objects::EMPTY_EXTENSION;
        use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
        use crate::widgets::shapes::{Color, Rectangle, GUID_RECTANGLE};

        let img = Image {
            version: 15,
            original_path: "btn.bmp".into(),
            trans_flags: 0,
            mode_flags: 0x18,
            format_flags: 0x84,
            extra_flags: 0x0C,
            reserved: 0,
            color_depth: 8,
            transparent_color: Color(0),
            save_flags: 0,
            payload: ImagePayload::None,
            tail_flags: 0,
            tail_byte: 0,
            emf_transparent_color: Color(0),
        };
        let mut img_node = Node::new_leaf(
            guid_bytes(GUID_IMAGE).unwrap(),
            "ImgTouch01",
            [10, 10, 64, 64],
            &EMPTY_EXTENSION,
            &img.write(),
        )
        .unwrap();
        let resolve_panel = |is_popup: bool, q: &str| -> Result<u16, String> {
            match (is_popup, q) {
                (false, "Main") => Ok(5),
                (true, "PopAlarm") => Ok(10002),
                _ => q.parse::<u16>().map_err(|_| format!("unknown panel {q}")),
            }
        };

        // 1. Structured TouchAnimationSpec with Bit + Word + Script + ChangePanel + OpenPopup.
        let spec = TouchAnimationSpec {
            enabled: Some(true),
            reverse: Some(false),
            touch_buzzer: Some(true),
            output_buzzer: Some(true),
            actions: Some(vec![
                TouchActionSpec::Bit { variable: "CmdStart".into(), op: TouchBitOp::Toggle, condition: None },
                TouchActionSpec::Word { variable: "SetPt".into(), value: "42".into(), condition: Some("Mode == 1".into()) },
                TouchActionSpec::Script {
                    script: "Counter.write(1);".into(),
                    trigger: TouchScriptTrigger::WhenTouch,
                    condition: None,
                },
                TouchActionSpec::Special {
                    function: TouchSpecialSpec::ChangePanel { panel: "Main".into() },
                    condition: None,
                },
                TouchActionSpec::OpenPopup {
                    popup: "PopAlarm".into(),
                    x: Some(100),
                    y: Some(50),
                    condition: None,
                },
            ]),
        };
        let (ch, vars) = set_touch_animation(&mut img_node, &spec, &resolve_panel).unwrap();
        assert!(!ch.is_empty());
        assert!(vars.contains(&"CmdStart".to_owned()));
        assert!(vars.contains(&"Mode".to_owned()));
        assert!(vars.contains(&"SetPt".to_owned()));

        let parsed = crate::widgets::image::touch_animation(&img_node).unwrap().unwrap();
        assert!(parsed.enable_touch);
        assert_eq!(parsed.rows.len(), 5);
        assert_eq!(parsed.rows[0].internal_id, 0);
        assert_eq!(parsed.rows[4].internal_id, 4);
        assert!(parsed.rows[1].condition.is_some());
        assert_eq!(parsed.rows[1].always_condition, 1);
        // Byte-exact roundtrip through extension serialization.
        let ext = img_node.extension().unwrap();
        assert_eq!(write_ext(&parse_ext(ext).unwrap()).unwrap(), ext);

        // 2. Property-map editing on a Rectangle shape: disable, set bit shorthand, and remove.
        let mut rect = Node::new_leaf(
            guid_bytes(GUID_RECTANGLE).unwrap(),
            "RectTouch01",
            [0, 0, 80, 40],
            &EMPTY_EXTENSION,
            &Rectangle::default_rectangle(80, 40).write(),
        )
        .unwrap();
        let props: BTreeMap<String, String> = [
            ("touch_action".into(), "bit_set:PumpRun".into()),
            ("touch_condition".into(), "InterlockOk".into()),
            ("touch_buzzer".into(), "false".into()),
        ]
        .into();
        let (ch, tvars) = set_touch_properties(&mut rect, &props, &resolve_panel).unwrap();
        assert!(!ch.is_empty());
        assert!(tvars.contains(&"PumpRun".to_owned()));
        assert!(tvars.contains(&"InterlockOk".to_owned()));
        let ta = crate::widgets::action::touch::TouchAnimation::from_node(&rect).unwrap().unwrap();
        assert!(ta.enable_touch);
        assert!(!ta.touch_buzzer);
        assert_eq!(ta.rows.len(), 1);
        assert!(ta.rows[0].condition.is_some());

        // Disable via touch_enabled=false preserves existing rows.
        let disable: BTreeMap<String, String> = [("touch_enabled".into(), "false".into())].into();
        set_touch_properties(&mut rect, &disable, &resolve_panel).unwrap();
        let ta2 = crate::widgets::action::touch::TouchAnimation::from_node(&rect).unwrap().unwrap();
        assert!(!ta2.enable_touch);
        assert_eq!(ta2.rows.len(), 1);

        // Remove via touch_action=none.
        let remove: BTreeMap<String, String> = [("touch_action".into(), "none".into())].into();
        set_touch_properties(&mut rect, &remove, &resolve_panel).unwrap();
        assert!(crate::widgets::action::touch::TouchAnimation::from_node(&rect).is_none());

        // Unsupported widget kind (Switch) is rejected.
        let mut sw_node = Node::new_leaf(
            guid_bytes("{B99F2DF4-4412-4A42-9A63-BE9B444042EB}").unwrap(),
            "Sw01",
            [0, 0, 80, 40],
            &EMPTY_EXTENSION,
            &[],
        )
        .unwrap();
        assert!(set_touch_animation(&mut sw_node, &spec, &resolve_panel).is_err());
    }
}
