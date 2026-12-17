//! Smart objects ("smart" Toolchest parts: date, time, login, charts, ...): a group
//! (`GroupObject`, BaseGroup.dll) with bit 0 of its tail flags set to 1, plus the SmartObject animation
//! (`SmartObj.ocx`, slot 9) in the common header extension. Grammar in `docs/objetos/smartobject.md`.
//!
//! Group tail (following the children list and its `u32 0`), by group version `v`:
//! ```text
//! v == 1        u32
//! v > 2         u32 so_flags (save flags, 9; 0 if not a smart object)
//!               if so_flags & 1: CSOItem (the full definition, including its Java code)
//! v >= 4        u32 n + n × instance property (values: variables, colors, combos, ...)
//! 5 <= v <= 7   u8 has XML (only 0 is supported)
//! v > 5         [v > 8: u32 flags2 (9)] u32 x, u32 n + n × (BSTR key, [flags2 & 1: BSTR value])
//! ```
//! A plain v9 group has `0, 0, 9, 0, 0` (20 bytes).
//!
//! - `CSOItem::Save` (HMIManagers, v10): u32 version, u32 VersionNumber, 9 BSTRs (declarations and Java code
//!   with `$$Property$$` markers), u32 n + n × u32, u32 n + n × (BSTR id + `CPlaceholder`), min and max sizes,
//!   description, part version ("6.1.1.225"), base class ("CgpSmartObject"), ...
//! - `CPlaceholder::Save` (v9, in a `CArchive`): property definition: type, limits, names in 8 languages,
//!   connections, and combo items.
//! - Instance property (BaseGroup `FUN_606e646a`, v5): u32 5, u32 flags, u32 category, u32 type,
//!   BSTR id, and value by type (variables: BSTR + `CExpression`).
//!
//! Children are normal objects (initial drawing); properties are not substituted into them directly,
//! but into the part's Java code executed by the runtime.

use super::bin::{Reader, Writer, R};
use super::expr::{raw_ref, Expr};
use super::hmi::LanguageDataList;
use crate::objects::Node;

pub const ITEM_VERSION: u32 = 10;
pub const PLACEHOLDER_VERSION: u32 = 9;
pub const PROP_VERSION: u32 = 5;

// ---------------------------------------------------------------------------------------------------------------
// CArchive: counts and CStringArray
// ---------------------------------------------------------------------------------------------------------------

/// `CArchive::ReadCount`: u16, or 0xFFFF + u32.
fn read_count(r: &mut Reader) -> R<usize> {
    let n = r.u16()?;
    Ok(if n == 0xFFFF { r.u32()? as usize } else { n as usize })
}

fn write_count(w: &mut Writer, n: usize) {
    if n < 0xFFFF {
        w.u16(n as u16);
    } else {
        w.u16(0xFFFF);
        w.u32(n as u32);
    }
}

fn read_strings(r: &mut Reader) -> R<Vec<String>> {
    let at = r.p;
    let n = read_count(r)?;
    if n > 4096 {
        return Err(format!("CStringArray with {n} strings at {at:#x}"));
    }
    (0..n).map(|_| r.cstring()).collect()
}

fn write_strings(w: &mut Writer, v: &[String]) {
    write_count(w, v.len());
    for s in v {
        w.cstring(s);
    }
}

/// Nullable BSTR (`u32 0`, distinct from the empty string `u32 2 + NUL`).
fn bstr_or_null(r: &mut Reader) -> R<Option<String>> {
    if r.b.get(r.p..r.p + 4) == Some(&[0u8, 0, 0, 0][..]) {
        r.p += 4;
        return Ok(None);
    }
    r.bstr().map(Some)
}

fn f32_of(r: &mut Reader) -> R<f32> {
    Ok(f32::from_bits(r.u32()?))
}

/// Length-prefixed (u32) list of u32 values.
fn read_u32s(r: &mut Reader, what: &str) -> R<Vec<u32>> {
    let at = r.p;
    let n = r.u32()? as usize;
    if n > r.left() / 4 {
        return Err(format!("{what}: {n} elements at {at:#x}"));
    }
    (0..n).map(|_| r.u32()).collect()
}

fn write_u32s(w: &mut Writer, v: &[u32]) {
    w.u32(v.len() as u32);
    for x in v {
        w.u32(*x);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Property types
// ---------------------------------------------------------------------------------------------------------------

/// Property type (`CPlaceholder::GetXMLName`, `PH_*Type`).
pub fn type_name(t: u32) -> &'static str {
    match t {
        1 => "bool",
        2 => "byte",
        3 => "char",
        4 => "short",
        5 => "int",
        6 => "long",
        7 => "float",
        8 => "double",
        9 => "string",
        10 => "variable",
        0xb => "color",
        0xc => "text",
        0xd => "font",
        0x10 => "text_file",
        0x11 => "parent",
        0x12 => "pattern",
        0x13 => "style",
        0x14 => "line_width",
        0x15 => "alarm_group",
        0x16 => "recipe_control",
        0x17 => "block_variable",
        0x1b => "xy_graph_variable",
        0x1c => "parison_group",
        _ => "unknown",
    }
}

fn is_tag(t: u32) -> bool {
    matches!(t, 10 | 0x17 | 0x1b)
}

fn is_int(t: u32) -> bool {
    matches!(t, 2 | 4 | 5)
}

// ---------------------------------------------------------------------------------------------------------------
// Definition: CPlaceholder and CSOItem
// ---------------------------------------------------------------------------------------------------------------

/// Limits for a numeric or string property.
#[derive(Debug, Clone, PartialEq)]
pub enum Limits {
    None,
    Int(i32, i32),
    Float(f32, f32),
    Double(f64, f64),
    /// String: maximum length.
    MaxLen(u32),
}

/// `CComboItem::Save`: u32 1, u32 value, CStringArray (label in each language), u32 n + n × u32.
#[derive(Debug, Clone, PartialEq)]
pub struct ComboItem {
    pub value: u32,
    pub labels: Vec<String>,
    pub extra: Vec<u32>,
}

/// `CPropertyConnection::Save`: u32 1, CString, u32.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub name: String,
    pub value: u32,
}

/// Property definition (`CPlaceholder::Save`, v9).
#[derive(Debug, Clone, PartialEq)]
pub struct Placeholder {
    /// Type (`type_name`).
    pub ptype: u32,
    pub f8: u32,
    pub fc: u32,
    pub f10: u32,
    /// Variables: accepted kinds (1 LoggingGroup, 2 Integer, 4 Float, 8 Boolean, 0x10 String, 0x20 ...).
    pub tag_kinds: Option<u32>,
    pub limits: Limits,
    /// Display name in each language (8: English, French, German, Italian, Spanish, Portuguese, Chinese, ...).
    pub names: Vec<String>,
    /// Second CStringArray (descriptions or per-language values).
    pub texts: Vec<String>,
    pub connections: Vec<Connection>,
    pub combo: Vec<ComboItem>,
}

impl Placeholder {
    pub fn parse(r: &mut Reader) -> R<Placeholder> {
        r.expect_u32(PLACEHOLDER_VERSION, "CPlaceholder")?;
        let ptype = r.u32()?;
        let (f8, fc, f10) = (r.u32()?, r.u32()?, r.u32()?);
        let tag_kinds = if is_tag(ptype) { Some(r.u32()?) } else { None };
        let limits = match ptype {
            t if is_int(t) => Limits::Int(r.i32()?, r.i32()?),
            7 => Limits::Float(f32_of(r)?, f32_of(r)?),
            8 => Limits::Double(r.f64()?, r.f64()?),
            9 => Limits::MaxLen(r.u32()?),
            _ => Limits::None,
        };
        let names = read_strings(r)?;
        let texts = read_strings(r)?;
        let n = r.u32()?;
        let mut connections = Vec::new();
        for _ in 0..n {
            r.expect_u32(1, "CPropertyConnection")?;
            connections.push(Connection { name: r.cstring()?, value: r.u32()? });
        }
        let at = r.p;
        let n = r.u32()?;
        if n > 1024 {
            return Err(format!("{n} combo items at {at:#x}"));
        }
        let mut combo = Vec::new();
        for _ in 0..n {
            r.expect_u32(1, "CComboItem")?;
            let value = r.u32()?;
            let labels = read_strings(r)?;
            combo.push(ComboItem { value, labels, extra: read_u32s(r, "CComboItem")? });
        }
        Ok(Placeholder { ptype, f8, fc, f10, tag_kinds, limits, names, texts, connections, combo })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(PLACEHOLDER_VERSION);
        w.u32(self.ptype);
        w.u32(self.f8);
        w.u32(self.fc);
        w.u32(self.f10);
        if let Some(k) = self.tag_kinds {
            w.u32(k);
        }
        match self.limits {
            Limits::None => {}
            Limits::Int(a, b) => {
                w.i32(a);
                w.i32(b);
            }
            Limits::Float(a, b) => {
                w.u32(a.to_bits());
                w.u32(b.to_bits());
            }
            Limits::Double(a, b) => {
                w.f64(a);
                w.f64(b);
            }
            Limits::MaxLen(n) => w.u32(n),
        }
        write_strings(w, &self.names);
        write_strings(w, &self.texts);
        w.u32(self.connections.len() as u32);
        for c in &self.connections {
            w.u32(1);
            w.cstring(&c.name);
            w.u32(c.value);
        }
        w.u32(self.combo.len() as u32);
        for c in &self.combo {
            w.u32(1);
            w.u32(c.value);
            write_strings(w, &c.labels);
            write_u32s(w, &c.extra);
        }
    }

    /// Display name in English (or the first non-empty one).
    pub fn label(&self) -> Option<&str> {
        self.names.iter().find(|s| !s.is_empty()).map(String::as_str)
    }
}

/// Smart object definition (`CSOItem::Save`, v10). Parsed in full to reach the instance properties
/// that immediately follow without a length prefix.
#[derive(Debug, Clone, PartialEq)]
pub struct SoItem {
    pub version_number: u32,
    /// The 9 code strings (declarations, events, and drawing), in serialized order.
    pub code: Vec<String>,
    pub ints: Vec<u32>,
    pub placeholders: Vec<(String, Placeholder)>,
    pub min_width: u32,
    pub min_height: u32,
    pub component_objects_not_needed: u32,
    pub description: String,
    /// Part version ("6.1.1.225").
    pub item_version: String,
    pub f40: u32,
    pub f50: u32,
    /// Base Java class ("CgpSmartObject").
    pub base_class: String,
    pub only_bitmap_objects_needed: u32,
    pub max_width: u32,
    pub max_height: u32,
}

impl SoItem {
    pub fn parse(r: &mut Reader) -> R<SoItem> {
        r.expect_u32(ITEM_VERSION, "CSOItem")?;
        let version_number = r.u32()?;
        let code = (0..9).map(|_| r.bstr()).collect::<R<Vec<_>>>()?;
        let ints = read_u32s(r, "CSOItem")?;
        let at = r.p;
        let n = r.u32()?;
        if n > 1024 {
            return Err(format!("{n} properties in definition ({at:#x})"));
        }
        let mut placeholders = Vec::new();
        for _ in 0..n {
            let id = r.bstr()?;
            let p = Placeholder::parse(r).map_err(|e| format!("definition property '{id}': {e}"))?;
            placeholders.push((id, p));
        }
        Ok(SoItem {
            version_number,
            code,
            ints,
            placeholders,
            min_width: r.u32()?,
            min_height: r.u32()?,
            component_objects_not_needed: r.u32()?,
            description: r.bstr()?,
            item_version: r.bstr()?,
            f40: r.u32()?,
            f50: r.u32()?,
            base_class: r.bstr()?,
            only_bitmap_objects_needed: r.u32()?,
            max_width: r.u32()?,
            max_height: r.u32()?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(ITEM_VERSION);
        w.u32(self.version_number);
        for s in &self.code {
            w.bstr(s);
        }
        write_u32s(w, &self.ints);
        w.u32(self.placeholders.len() as u32);
        for (id, p) in &self.placeholders {
            w.bstr(id);
            p.write(w);
        }
        w.u32(self.min_width);
        w.u32(self.min_height);
        w.u32(self.component_objects_not_needed);
        w.bstr(&self.description);
        w.bstr(&self.item_version);
        w.u32(self.f40);
        w.u32(self.f50);
        w.bstr(&self.base_class);
        w.u32(self.only_bitmap_objects_needed);
        w.u32(self.max_width);
        w.u32(self.max_height);
    }

    pub fn placeholder(&self, id: &str) -> Option<&Placeholder> {
        self.placeholders.iter().find(|(k, _)| k == id).map(|(_, p)| p)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Instance properties
// ---------------------------------------------------------------------------------------------------------------

/// Value of an instance property, according to its type.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum PropValue {
    /// Text or font (`text`, `font`): string ID and, when `flags & 1 != 0`, the per-language text/font list.
    Texts { string_id: u32, texts: Option<LanguageDataList> },
    /// COLORREF 0x00BBGGRR.
    Color(u32),
    /// `parent`: no payload.
    Empty,
    /// `alarm_group`: id and, when `flags & 1 != 0`, the name (inner `None` = null BSTR for unconfigured parts).
    AlarmGroup { id: u32, name: Option<Option<String>> },
    /// Variable: BSTR (empty in the corpus) and the expression reference.
    Tag { value: String, expr: Expr },
    /// Everything else (combo, numbers, strings, booleans, ...) as text.
    Text(String),
}

/// Instance property (BaseGroup, version 5).
#[derive(Debug, Clone, PartialEq)]
pub struct Prop {
    pub flags: u32,
    /// Category (from XML: 1 Item, 2 Boolean, 3 Color, 4 Combo, 5 Tag, 6 Text, 7 Font, ...).
    pub category: u32,
    pub ptype: u32,
    pub id: String,
    pub value: PropValue,
}

impl Prop {
    pub fn parse(r: &mut Reader) -> R<Prop> {
        r.expect_u32(PROP_VERSION, "smart object property")?;
        let flags = r.u32()?;
        let category = r.u32()?;
        let ptype = r.u32()?;
        let id = r.bstr()?;
        let value = match ptype {
            0xc | 0xd => {
                let string_id = r.u32()?;
                let texts = if flags & 1 != 0 { Some(LanguageDataList::parse(r)?) } else { None };
                PropValue::Texts { string_id, texts }
            }
            0xb => PropValue::Color(r.u32()?),
            0x11 => PropValue::Empty,
            0x15 => {
                let id = r.u32()?;
                PropValue::AlarmGroup { id, name: if flags & 1 != 0 { Some(bstr_or_null(r)?) } else { None } }
            }
            t if is_tag(t) => PropValue::Tag { value: r.bstr()?, expr: Expr::parse(r)? },
            _ => PropValue::Text(r.bstr()?),
        };
        Ok(Prop { flags, category, ptype, id, value })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(PROP_VERSION);
        w.u32(self.flags);
        w.u32(self.category);
        w.u32(self.ptype);
        w.bstr(&self.id);
        match &self.value {
            PropValue::Texts { string_id, texts } => {
                w.u32(*string_id);
                if let Some(t) = texts {
                    t.write(w);
                }
            }
            PropValue::Color(c) => w.u32(*c),
            PropValue::Empty => {}
            PropValue::AlarmGroup { id, name } => {
                w.u32(*id);
                match name {
                    Some(Some(n)) => w.bstr(n),
                    Some(None) => w.u32(0),
                    None => {}
                }
            }
            PropValue::Tag { value, expr } => {
                w.bstr(value);
                expr.write(w);
            }
            PropValue::Text(s) => w.bstr(s),
        }
    }

    /// Variable name of a variable-type property (`Folder.Var`), without `$` markers.
    pub fn variable(&self) -> Option<String> {
        match &self.value {
            PropValue::Tag { expr, .. } => {
                let tag = expr.compiled.strip_prefix("TagDB.").unwrap_or(&expr.compiled);
                (!tag.is_empty()).then(|| tag.to_string())
            }
            _ => None,
        }
    }
}

/// Variable-type property reference to `path`, with the attributes Vijeo writes across all 36
/// configured properties in the samples: compiled `TagDB.X`, `l24` 1, `l28` 2, `l2c` 2 (one variable),
/// `l30` 1. IDs are 0: Vijeo re-links by name on paste.
pub fn tag_expr(path: &str) -> Expr {
    let tag = format!("TagDB.{path}");
    Expr {
        raw: raw_ref(path),
        compiled: tag.clone(),
        compiled2: tag.clone(),
        kind: 0,
        l24: 1,
        l28: 2,
        l2c: 2,
        lists: [format!("{path}\n"), format!("{tag}\n"), String::new(), format!("{tag}\n"), String::new(), String::new(), String::new()],
        l30: 1,
        flags: 6,
        placeholders: Vec::new(),
    }
}

/// Empty variable property, as seen in samples and unconfigured Toolchest parts (`kind` -1,
/// `l2c` and `l30` 0x20).
pub fn empty_tag_expr() -> Expr {
    Expr {
        raw: String::new(),
        compiled: String::new(),
        compiled2: String::new(),
        kind: 0xFFFF,
        l24: 1,
        l28: 2,
        l2c: 0x20,
        lists: Default::default(),
        l30: 0x20,
        flags: 6,
        placeholders: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Full tail
// ---------------------------------------------------------------------------------------------------------------

/// Tail of a group that is a smart object (or a plain group).
#[derive(Debug, Clone, PartialEq)]
pub struct Tail {
    /// Group version (stored before the children).
    pub version: u32,
    pub v1: Option<u32>,
    pub so_flags: u32,
    pub item: Option<SoItem>,
    pub props: Vec<Prop>,
    pub flags2: Option<u32>,
    pub x: Option<u32>,
    pub map: Vec<(String, Option<String>)>,
}

impl Tail {
    pub fn parse(version: u32, b: &[u8]) -> R<Tail> {
        let mut r = Reader::new(b);
        let v = version;
        if matches!(v, 2 | 3) {
            return Err(format!("group version {v}: tail not supported"));
        }
        let v1 = if v == 1 { Some(r.u32()?) } else { None };
        let so_flags = if v > 2 { r.u32()? } else { 0 };
        let item = if so_flags & 1 != 0 { Some(SoItem::parse(&mut r)?) } else { None };
        let mut props = Vec::new();
        if v >= 4 {
            let at = r.p;
            let n = r.u32()?;
            if n > 1024 {
                return Err(format!("{n} properties at {at:#x}"));
            }
            for i in 0..n {
                props.push(Prop::parse(&mut r).map_err(|e| format!("property {i}: {e}"))?);
            }
        }
        if (5..=7).contains(&v) {
            let at = r.p;
            if r.u8()? != 0 {
                return Err(format!("group v{v} with embedded XML at {at:#x}: not supported"));
            }
        }
        let (mut flags2, mut x, mut map) = (None, None, Vec::new());
        if v > 5 {
            let f2 = if v > 8 { r.u32()? } else { 0 };
            flags2 = (v > 8).then_some(f2);
            x = Some(r.u32()?);
            let at = r.p;
            let n = r.u32()?;
            if n > 4096 {
                return Err(format!("{n} pairs at {at:#x}"));
            }
            for _ in 0..n {
                let k = r.bstr()?;
                map.push((k, if f2 & 1 != 0 { Some(r.bstr()?) } else { None }));
            }
        }
        if r.left() != 0 {
            return Err(format!("{} trailing bytes at end of group tail ({:#x})", r.left(), r.p));
        }
        Ok(Tail { version, v1, so_flags, item, props, flags2, x, map })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        let v = self.version;
        if let Some(x) = self.v1 {
            w.u32(x);
        }
        if v > 2 {
            w.u32(self.so_flags);
        }
        if let Some(i) = &self.item {
            i.write(&mut w);
        }
        if v >= 4 {
            w.u32(self.props.len() as u32);
            for p in &self.props {
                p.write(&mut w);
            }
        }
        if (5..=7).contains(&v) {
            w.u8(0);
        }
        if v > 5 {
            if let Some(f) = self.flags2 {
                w.u32(f);
            }
            w.u32(self.x.unwrap_or(0));
            w.u32(self.map.len() as u32);
            for (k, val) in &self.map {
                w.bstr(k);
                if let Some(s) = val {
                    w.bstr(s);
                }
            }
        }
        w.o
    }

    pub fn prop(&self, id: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.id == id)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Operations on nodes
// ---------------------------------------------------------------------------------------------------------------

fn group_version(n: &Node) -> Option<u32> {
    n.class_data().get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// Tail of a group that is a smart object (clipboard `so_flags & 1 != 0`); `None` if not one.
pub fn read(n: &Node) -> Option<R<Tail>> {
    let Node::Group { tail, .. } = n else { return None };
    if n.kind() != "SmartObject" {
        return None;
    }
    Some(group_version(n).ok_or_else(|| "group has no version".to_string()).and_then(|v| Tail::parse(v, tail)))
}

/// Tail of a group that is a smart object, in either clipboard (`so_flags & 1 != 0`) or on-disk
/// `.SwxCF` (`so_flags == 0`, identified via `SmartObjectAnim` in header extension) format.
pub fn read_any(n: &Node) -> Option<R<Tail>> {
    let Node::Group { tail, .. } = n else { return None };
    if n.kind() != "SmartObject" && item_id(n).is_none() {
        return None;
    }
    Some(group_version(n).ok_or_else(|| "group has no version".to_string()).and_then(|v| Tail::parse(v, tail)))
}

/// Part ID (`SOItemID` from the SmartObject animation).
pub fn item_id(n: &Node) -> Option<String> {
    let anims = super::anim::parse_ext(n.extension()?).ok()?;
    anims.into_iter().find_map(|a| match a {
        super::anim::Animation::SmartObject(s) => Some(s.item_id),
        _ => None,
    })
}

/// Replaces the tail of a smart object.
pub fn write(n: &mut Node, t: &Tail) -> R<()> {
    match n {
        Node::Group { tail, .. } => {
            *tail = t.write();
            Ok(())
        }
        Node::Leaf(_) => Err("not a group".into()),
    }
}

/// Requested value for a property.
#[derive(Debug, Clone, PartialEq)]
pub enum PropInput {
    /// Variable (`Folder.Var`), or empty to clear it.
    Variable(String),
    /// Color `RRGGBB`.
    Color(String),
    /// Combo: index or label (in any language).
    Combo(String),
    /// Number, string, or boolean.
    Value(String),
    /// Alarm group (`NameServer` `name_id` + canonical name). On disk (`flags & 1 == 0`) only `id`
    /// is written; on clipboard (`flags & 1 != 0`) both `id` and `name` are written.
    AlarmGroup { id: u32, name: String },
}

/// Color `RRGGBB` → COLORREF 0x00BBGGRR.
fn colorref(s: &str) -> R<u32> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid color '{s}': use RRGGBB"));
    }
    let v = u32::from_str_radix(h, 16).unwrap();
    Ok(((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF))
}

/// COLORREF → `RRGGBB`.
pub fn rgb(c: u32) -> String {
    format!("{:02X}{:02X}{:02X}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF)
}

/// Updates `sets` properties (by id, case-insensitive) in the tail. Returns one line per change.
/// Validates each property's type and, for combos and numbers, the values allowed by the definition.
pub fn set_props(t: &mut Tail, sets: &[(String, PropInput)]) -> R<Vec<String>> {
    let mut out = Vec::new();
    for (name, input) in sets {
        let ids: Vec<String> = t.props.iter().map(|p| p.id.clone()).collect();
        let i = t
            .props
            .iter()
            .position(|p| p.id.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("smart object does not have property '{name}' (available: {})", ids.join(", ")))?;
        let def = t.item.as_ref().and_then(|it| it.placeholder(&t.props[i].id)).cloned();
        let p = &mut t.props[i];
        let kind = type_name(p.ptype);
        let bad = |what: &str| format!("'{}' is of type {kind}: {what}", p.id);
        match (input, &mut p.value) {
            (PropInput::Variable(v), PropValue::Tag { expr, .. }) => {
                let v = v.trim();
                *expr = if v.is_empty() { empty_tag_expr() } else { tag_expr(v) };
                out.push(format!("{} = {}", p.id, if v.is_empty() { "(no variable)" } else { v }));
            }
            (PropInput::Color(c), PropValue::Color(old)) => {
                *old = colorref(c)?;
                out.push(format!("{} = {}", p.id, rgb(*old)));
            }
            (PropInput::Combo(s) | PropInput::Value(s), PropValue::Text(old)) => {
                let s = s.trim();
                let combo = def.as_ref().map(|d| d.combo.as_slice()).unwrap_or(&[]);
                // A combo's value is the option's `value` (XML ComboIndex), not its list position.
                let new = if !combo.is_empty() {
                    let by_value = s.parse::<u32>().ok().and_then(|v| combo.iter().find(|c| c.value == v));
                    let by_label = || combo.iter().find(|c| c.labels.iter().any(|l| l.trim_matches('"').eq_ignore_ascii_case(s.trim_matches('"'))));
                    match by_value.or_else(by_label) {
                        Some(c) => c.value.to_string(),
                        None => return Err(bad(&format!("'{s}' is not a valid option ({})", combo_options(combo).join(", ")))),
                    }
                } else {
                    check_value(p.ptype, s, def.as_ref().map(|d| &d.limits)).map_err(|e| bad(&e))?
                };
                *old = new.clone();
                out.push(format!("{} = {new}", p.id));
            }
            (PropInput::AlarmGroup { id: new_id, name: new_name }, PropValue::AlarmGroup { id, name }) => {
                *id = *new_id;
                let trimmed = new_name.trim();
                *name = if p.flags & 1 != 0 {
                    Some((!trimmed.is_empty()).then(|| trimmed.to_owned()))
                } else {
                    None
                };
                out.push(format!("{} = {}", p.id, if trimmed.is_empty() { new_id.to_string() } else { trimmed.to_owned() }));
            }
            (_, PropValue::Tag { .. }) => return Err(bad("expected a variable")),
            (_, PropValue::Color(_)) => return Err(bad("expected an RRGGBB color")),
            (_, PropValue::Text(_)) => return Err(bad("expected a value")),
            (_, PropValue::AlarmGroup { .. }) => return Err(bad("expected an alarm group")),
            _ => return Err(bad("cannot be modified (yet)")),
        }
    }
    Ok(out)
}

/// Combo options formatted as `value 'label'`.
pub fn combo_options(combo: &[ComboItem]) -> Vec<String> {
    combo.iter().map(|c| format!("{} '{}'", c.value, c.labels.first().map(String::as_str).unwrap_or("").trim_matches('"'))).collect()
}

/// Validates and normalizes a numeric, boolean, or string property value as Vijeo stores it (in the Toolchest:
/// booleans `true`/`false`, single-character `char`, numbers as text).
fn check_value(ptype: u32, s: &str, limits: Option<&Limits>) -> Result<String, String> {
    match ptype {
        1 => match s.to_lowercase().as_str() {
            "1" | "true" | "sí" | "si" | "yes" => Ok("true".into()),
            "0" | "false" | "no" => Ok("false".into()),
            _ => Err(format!("'{s}' is not a boolean")),
        },
        3 => {
            if s.chars().count() == 1 {
                Ok(s.to_string())
            } else {
                Err(format!("'{s}' is not a single character"))
            }
        }
        t if is_int(t) || t == 6 => {
            let v: i64 = s.parse().map_err(|_| format!("'{s}' is not an integer"))?;
            if let Some(Limits::Int(a, b)) = limits {
                if a < b && (v < *a as i64 || v > *b as i64) {
                    return Err(format!("{v} out of range [{a}, {b}]"));
                }
            }
            Ok(v.to_string())
        }
        7 | 8 => {
            let v: f64 = s.parse().map_err(|_| format!("'{s}' is not a number"))?;
            let range = match limits {
                Some(Limits::Float(a, b)) => Some((*a as f64, *b as f64)),
                Some(Limits::Double(a, b)) => Some((*a, *b)),
                _ => None,
            };
            if let Some((a, b)) = range {
                if a < b && (v < a || v > b) {
                    return Err(format!("{v} out of range [{a}, {b}]"));
                }
            }
            Ok(s.to_string())
        }
        9 => {
            if let Some(Limits::MaxLen(n)) = limits {
                if *n > 0 && s.chars().count() > *n as usize {
                    return Err(format!("exceeds maximum length of {n} characters"));
                }
            }
            Ok(s.to_string())
        }
        _ => Err("cannot be modified (yet)".into()),
    }
}

/// `(id, kind, display_name, value, combo_options)`.
pub type PropDesc = (String, String, Option<String>, String, Vec<String>);

/// Describes each property for display (without offline alarm group ID lookup).
pub fn describe(t: &Tail) -> Vec<PropDesc> {
    describe_with(t, |_| None)
}

/// Describes each property for display, resolving on-disk `PropValue::AlarmGroup { id, name: None }`
/// entries via `resolve_alarm_group` (`name_id -> group_name`).
pub fn describe_with(t: &Tail, resolve_alarm_group: impl Fn(u32) -> Option<String>) -> Vec<PropDesc> {
    t.props
        .iter()
        .map(|p| {
            let def = t.item.as_ref().and_then(|it| it.placeholder(&p.id));
            let combo: Vec<String> = def.map(|d| combo_options(&d.combo)).unwrap_or_default();
            let kind = if !combo.is_empty() { "combo" } else { type_name(p.ptype) };
            let value = match &p.value {
                PropValue::Tag { .. } => p.variable().unwrap_or_default(),
                PropValue::Color(c) => rgb(*c),
                PropValue::Text(s) => s.clone(),
                PropValue::Texts { texts, .. } => texts
                    .as_ref()
                    .and_then(|l| l.items.first())
                    .map(|d| if p.ptype == 0xc { d.text.clone() } else { d.font.as_ref().unwrap_or(&d.base_font).tt_face.clone() })
                    .unwrap_or_default(),
                PropValue::AlarmGroup { name, id } => name
                    .clone()
                    .flatten()
                    .or_else(|| resolve_alarm_group(*id))
                    .unwrap_or_else(|| id.to_string()),
                PropValue::Empty => String::new(),
            };
            (p.id.clone(), kind.to_string(), def.and_then(|d| d.label()).map(str::to_owned), value, combo)
        })
        .collect()
}

/// Reads `(name_id, name)` pairs for the active target's alarm groups from `TagDatabase` block `4010`
/// section `0x4D`.
///
/// Important: SmartObject `PropValue::AlarmGroup.id` stores the `NameServer` `name_id` (e.g. `3428`,
/// `5519`), NOT the `TagDatabase` group index (`25`, `53`). Both live side-by-side in section `0x4D`
/// (`u32 tagdb_id | u32 name_id | u32 chars | UTF-16 name`).
pub fn alarm_group_name_ids(db: &crate::tagdb::TagDb) -> Vec<(u32, String)> {
    const CLS_GROUPS: [u8; 8] = [0xAA, 0x0F, 0x00, 0x00, 0xEF, 0xEF, 0xEF, 0xEF]; // 4010
    const CLS_FOLDERS: [u8; 8] = [0xAB, 0x0F, 0x00, 0x00, 0xEF, 0xEF, 0xEF, 0xEF]; // 4011
    let find = |pat: &[u8; 8]| -> Option<usize> {
        db.b.windows(8).enumerate().filter(|(_, w)| *w == pat).map(|(i, _)| i).nth(db.active)
    };
    let (Some(g0), Some(g1)) = (find(&CLS_GROUPS), find(&CLS_FOLDERS)) else {
        return Vec::new();
    };
    if g1 <= g0 + 16 {
        return Vec::new();
    }
    let blk = &db.b[g0..g1];
    let rd_u32 = |o: usize| -> Option<u32> { blk.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())) };
    let Some(sec) = (8..blk.len().saturating_sub(20))
        .find(|&p| rd_u32(p) == Some(0x4D) && blk.get(p + 8..p + 20) == Some(&[0u8; 12][..]))
    else {
        return Vec::new();
    };
    let Some(count) = rd_u32(sec + 4) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut p = sec + 8;
    for _ in 0..count {
        let (Some(_tagdb_id), Some(name_id), Some(chars)) = (rd_u32(p), rd_u32(p + 4), rd_u32(p + 8)) else {
            break;
        };
        let n = chars as usize;
        let end = p + 12 + 2 * n;
        if end > blk.len() {
            break;
        }
        let units: Vec<u16> = blk[p + 12..end].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        if let Ok(name) = String::from_utf16(&units) {
            if name_id != 0 && !name.is_empty() && name != "None" {
                out.push((name_id, name));
            }
        }
        p = end;
    }
    out
}

/// Like [`alarm_group_name_ids`], also merging any alarm units (`AlarmGroup` / `AlarmCategory`)
/// registered under `Alarms/AlarmUnitManager`'s `NameServer` node in `cfb`.
pub fn alarm_group_name_ids_with_cfb(
    cfb: &mut cfb::CompoundFile<std::io::Cursor<Vec<u8>>>,
    comp_dir: &str,
    db: &crate::tagdb::TagDb,
) -> Vec<(u32, String)> {
    let mgr = crate::swx::stream(cfb, &format!("{comp_dir}/Alarms/AlarmUnitManager"));
    alarm_group_name_ids_with_manager(db, mgr.as_deref())
}

pub(crate) fn alarm_group_name_ids_with_manager(
    db: &crate::tagdb::TagDb,
    mgr: Option<&[u8]>,
) -> Vec<(u32, String)> {
    let mut out = alarm_group_name_ids(db);
    if let Some(mgr) = mgr {
        if mgr.len() >= 8 {
            let ns_grp = u32::from_le_bytes(mgr[4..8].try_into().unwrap());
            if let Some(node_idx) = db.names.node_of_group(ns_grp) {
                for (id, name, _, _) in &db.names.nodes[node_idx].entries {
                    if *id != 0 && !name.is_empty() && !out.iter().any(|(eid, _)| eid == id) {
                        out.push((*id, name.clone()));
                    }
                }
            }
        }
    }
    out
}

/// Resolves an alarm group name (case-insensitive) or numeric `name_id` against `groups`
/// (`(name_id, canonical_name)` pairs).
pub fn resolve_alarm_group_id(groups: &[(u32, String)], query: &str) -> R<(u32, String)> {
    let q = query.trim();
    if q.is_empty() {
        return Err("alarm group name is empty".into());
    }
    if let Some((id, name)) = groups.iter().find(|(_, n)| n.eq_ignore_ascii_case(q)) {
        return Ok((*id, name.clone()));
    }
    if let Ok(want_id) = q.parse::<u32>() {
        if let Some((id, name)) = groups.iter().find(|(id, _)| *id == want_id) {
            return Ok((*id, name.clone()));
        }
    }
    let names: Vec<&str> = groups.iter().map(|(_, n)| n.as_str()).collect();
    let hint = vijeo_core::format_suggestions(q, &names);
    let avail = if names.is_empty() { "none".into() } else { names.join(", ") };
    Err(format!("alarm group '{q}' does not exist in target (available: {avail}){hint}"))
}

/// Replaces `old` with `new` in `PropValue::AlarmGroup` properties on `node` (and any nested
/// SmartObjects). When `old` matches an alarm group's full name (case-insensitive), a missing
/// target group returns an error; for partial substring matches (e.g. panel-wide prefix replace),
/// the property is updated when the resulting name matches an existing group in `groups`.
/// Returns how many alarm group properties were updated.
pub fn replace_alarm_groups(node: &mut Node, groups: &[(u32, String)], old: &str, new: &str) -> R<usize> {
    if old.is_empty() {
        return Ok(0);
    }
    let mut hits = 0;
    if let Some(Ok(mut t)) = read_any(node) {
        let mut changed = false;
        for p in &mut t.props {
            if let PropValue::AlarmGroup { id, name } = &mut p.value {
                let current = name
                    .clone()
                    .flatten()
                    .or_else(|| groups.iter().find(|(gid, _)| gid == id).map(|(_, n)| n.clone()));
                let Some(cur) = current else { continue };
                if !cur.contains(old) {
                    continue;
                }
                let candidate = cur.replace(old, new);
                let exact_match = cur.eq_ignore_ascii_case(old);
                match resolve_alarm_group_id(groups, &candidate) {
                    Ok((new_id, canonical)) => {
                        if *id != new_id || (p.flags & 1 != 0 && name.as_ref().and_then(|o| o.as_deref()) != Some(canonical.as_str())) {
                            *id = new_id;
                            *name = if p.flags & 1 != 0 { Some(Some(canonical)) } else { None };
                            changed = true;
                            hits += 1;
                        }
                    }
                    Err(e) if exact_match => return Err(e),
                    Err(_) => {}
                }
            }
        }
        if changed {
            write(node, &t)?;
        }
    }
    if let Node::Group { children, .. } = node {
        for (_, c) in children {
            hits += replace_alarm_groups(c, groups, old, new)?;
        }
    }
    Ok(hits)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn placeholder(ptype: u32, combo: &[&str]) -> Placeholder {
        Placeholder {
            ptype,
            f8: 3,
            fc: u32::MAX,
            f10: 0,
            tag_kinds: is_tag(ptype).then_some(0),
            limits: if is_int(ptype) { Limits::Int(0, 0) } else { Limits::None },
            names: vec!["Nombre".into(), String::new()],
            texts: vec![String::new(), String::new()],
            connections: vec![],
            // Values with gaps, like DateFormat (0, 2, 4, ...): the value is not the index.
            combo: combo.iter().enumerate().map(|(i, l)| ComboItem { value: 2 * i as u32, labels: vec![l.to_string()], extra: vec![] }).collect(),
        }
    }

    pub(crate) fn sample(version: u32) -> Tail {
        let tag = Prop { flags: 9, category: 5, ptype: 10, id: "DayVariable".into(), value: PropValue::Tag { value: String::new(), expr: empty_tag_expr() } };
        Tail {
            version,
            v1: None,
            so_flags: 9,
            item: Some(SoItem {
                version_number: 1,
                code: (0..9).map(|i| format!("int $$P{i}$$;")).collect(),
                ints: vec![1, 2],
                placeholders: vec![
                    ("DayVariable".into(), placeholder(10, &[])),
                    ("Format".into(), placeholder(5, &["mm/dd/yy", "dd/mm/yy", "yy/mm/dd"])),
                    ("Color".into(), placeholder(0xb, &[])),
                ],
                min_width: 100,
                min_height: 20,
                component_objects_not_needed: 1,
                description: "Prueba".into(),
                item_version: "6.1.1.225".into(),
                f40: 1,
                f50: 1,
                base_class: "CgpSmartObject".into(),
                only_bitmap_objects_needed: 0,
                max_width: 3000,
                max_height: 3000,
            }),
            props: vec![
                tag,
                Prop { flags: 9, category: 4, ptype: 5, id: "Format".into(), value: PropValue::Text("0".into()) },
                Prop { flags: 9, category: 3, ptype: 0xb, id: "Color".into(), value: PropValue::Color(0x4A4A4A) },
                Prop { flags: 9, category: 6, ptype: 0x11, id: "Parent".into(), value: PropValue::Empty },
            ],
            flags2: (version > 8).then_some(9),
            x: (version > 5).then_some(0),
            map: vec![],
        }
    }

    #[test]
    fn roundtrip_versions() {
        for v in [4, 7, 8, 9] {
            let t = sample(v);
            let b = t.write();
            assert_eq!(Tail::parse(v, &b).unwrap(), t, "v{v}");
        }
        // Plain v9 group: 20 bytes.
        let plain = [0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let t = Tail::parse(9, &plain).unwrap();
        assert!(t.item.is_none() && t.props.is_empty());
        assert_eq!(t.write(), plain);
        assert!(Tail::parse(9, &plain[..16]).is_err());
    }

    #[test]
    fn sets_properties() {
        let mut t = sample(9);
        let ch = set_props(
            &mut t,
            &[
                ("dayvariable".into(), PropInput::Variable("Carpeta.iDia".into())),
                ("Format".into(), PropInput::Combo("DD/MM/YY".into())),
                ("Color".into(), PropInput::Color("FF8000".into())),
            ],
        )
        .unwrap();
        assert_eq!(ch, ["DayVariable = Carpeta.iDia", "Format = 2", "Color = FF8000"]);
        assert_eq!(set_props(&mut t, &[("Format".into(), PropInput::Combo("4".into()))]).unwrap(), ["Format = 4"]);
        assert!(set_props(&mut t, &[("Format".into(), PropInput::Combo("1".into()))]).is_err(), "1 is not a valid combo value");
        set_props(&mut t, &[("Format".into(), PropInput::Combo("2".into()))]).unwrap();
        let back = Tail::parse(9, &t.write()).unwrap();
        assert_eq!(back.prop("DayVariable").unwrap().variable().as_deref(), Some("Carpeta.iDia"));
        let PropValue::Tag { expr, .. } = &back.prop("DayVariable").unwrap().value else { panic!() };
        assert_eq!((expr.l24, expr.l28, expr.l2c, expr.l30, expr.kind), (1, 2, 2, 1, 0));
        assert_eq!(expr.raw, "{F,2:2.0,Carpeta}.{T,2:2.0,iDia}");
        assert_eq!(back.prop("Color").unwrap().value, PropValue::Color(0x0080FF));
        let d = describe(&back);
        assert_eq!(d[1].1, "combo");
        assert_eq!(d[1].4, ["0 'mm/dd/yy'", "2 'dd/mm/yy'", "4 'yy/mm/dd'"]);
        assert_eq!(d[1].3, "2");
        assert_eq!(d[2].3, "FF8000");
        // Errors: wrong type, non-existent option, non-existent property.
        assert!(set_props(&mut t, &[("Color".into(), PropInput::Variable("X".into()))]).is_err());
        assert!(set_props(&mut t, &[("Format".into(), PropInput::Combo("yy".into()))]).unwrap_err().contains("is not a valid option"));
        assert!(set_props(&mut t, &[("Nada".into(), PropInput::Value("1".into()))]).unwrap_err().contains("does not have property"));
        // Clear the variable.
        set_props(&mut t, &[("DayVariable".into(), PropInput::Variable(String::new()))]).unwrap();
        assert_eq!(t.prop("DayVariable").unwrap().variable(), None);
    }

    #[test]
    fn colors() {
        assert_eq!(colorref("FF8000").unwrap(), 0x0080FF);
        assert_eq!(rgb(0x0080FF), "FF8000");
        assert!(colorref("XYZ").is_err());
    }

    #[test]
    fn sets_describes_and_roundtrips_alarm_group_property() {
        // 1. On-disk SmartObject (flags = 0, name = None).
        let mut disk_tail = sample(9);
        disk_tail.so_flags = 0;
        disk_tail.item = None;
        disk_tail.props.push(Prop {
            flags: 0,
            category: 9,
            ptype: 0x15,
            id: "alarmGroup".into(),
            value: PropValue::AlarmGroup { id: 3428, name: None },
        });
        let groups = vec![(3428, "Alarmas_LAB1".to_owned()), (5519, "Alarmas_LAB3".to_owned())];
        let desc = describe_with(&disk_tail, |id| groups.iter().find(|(g, _)| *g == id).map(|(_, n)| n.clone()));
        let ag_desc = desc.iter().find(|d| d.0 == "alarmGroup").unwrap();
        assert_eq!(ag_desc.1, "alarm_group");
        assert_eq!(ag_desc.3, "Alarmas_LAB1");

        let (new_id, new_name) = resolve_alarm_group_id(&groups, "alarmas_lab3").unwrap();
        assert_eq!((new_id, new_name.as_str()), (5519, "Alarmas_LAB3"));
        let ch = set_props(&mut disk_tail, &[("alarmgroup".into(), PropInput::AlarmGroup { id: new_id, name: new_name })]).unwrap();
        assert_eq!(ch, ["alarmGroup = Alarmas_LAB3"]);
        let back = Tail::parse(9, &disk_tail.write()).unwrap();
        assert_eq!(back.prop("alarmGroup").unwrap().value, PropValue::AlarmGroup { id: 5519, name: None });

        // 2. Clipboard SmartObject (flags = 9, name = Some(...)).
        let mut clip_tail = sample(9);
        clip_tail.props.push(Prop {
            flags: 9,
            category: 9,
            ptype: 0x15,
            id: "alarmGroup".into(),
            value: PropValue::AlarmGroup { id: 3428, name: Some(Some("Alarmas_LAB1".into())) },
        });
        let ch2 = set_props(
            &mut clip_tail,
            &[("alarmGroup".into(), PropInput::AlarmGroup { id: 5519, name: "Alarmas_LAB3".into() })],
        )
        .unwrap();
        assert_eq!(ch2, ["alarmGroup = Alarmas_LAB3"]);
        let back_clip = Tail::parse(9, &clip_tail.write()).unwrap();
        assert_eq!(
            back_clip.prop("alarmGroup").unwrap().value,
            PropValue::AlarmGroup { id: 5519, name: Some(Some("Alarmas_LAB3".into())) }
        );

        // Wrong input type for AlarmGroup fails cleanly.
        assert!(set_props(&mut clip_tail, &[("alarmGroup".into(), PropInput::Color("FF0000".into()))]).is_err());
        // Unknown alarm group fails with suggestion.
        let err = resolve_alarm_group_id(&groups, "Alarmas_LAB9").unwrap_err();
        assert!(err.contains("does not exist") && err.contains("Alarmas_LAB1"), "{err}");
    }

    #[test]
    fn edits_real_sample_site_master_panel_alarm_banner_roundtrip() {
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3_B.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let db = crate::tagdb::TagDb::parse(
            crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap(),
            crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap(),
        )
        .unwrap();
        let groups = alarm_group_name_ids(&db);
        assert!(groups.iter().any(|(id, n)| *id == 3428 && n == "Alarmas_LAB1"), "{groups:?}");
        assert!(groups.iter().any(|(id, n)| *id == 5519 && n == "Alarmas_LAB3"), "{groups:?}");

        let screens = crate::screens::list_screens(&mut cfb, 0, false);
        let master = screens
            .iter()
            .find(|s| s.group == crate::screens::MASTER && s.name == "Modelo_Gral_LAB3")
            .expect("Modelo_Gral_LAB3");
        let go = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", master.dir)).unwrap();
        let mut po = crate::objects::PanelObjects::parse(&go).unwrap();
        let (_, banner) = po.objects.iter_mut().find(|(_, n)| n.name() == "AlarmBanner01").expect("AlarmBanner01");

        // Inspect via read_any + describe_with.
        let t = read_any(banner).expect("is on-disk SmartObject").unwrap();
        assert_eq!(t.prop("alarmGroup").unwrap().value, PropValue::AlarmGroup { id: 5519, name: None });
        let desc = describe_with(&t, |id| groups.iter().find(|(g, _)| *g == id).map(|(_, n)| n.clone()));
        assert_eq!(desc.iter().find(|d| d.0 == "alarmGroup").unwrap().3, "Alarmas_LAB3");

        // Edit via replace_alarm_groups ("Alarmas_LAB3" -> "Alarmas_LAB1") and verify strict PanelObjects roundtrip.
        assert_eq!(replace_alarm_groups(banner, &groups, "Alarmas_LAB3", "Alarmas_LAB1").unwrap(), 1);
        let t2 = read_any(banner).unwrap().unwrap();
        assert_eq!(t2.prop("alarmGroup").unwrap().value, PropValue::AlarmGroup { id: 3428, name: None });

        let encoded = po.stream();
        crate::objects::PanelObjects::parse(&encoded).unwrap();
    }
}
