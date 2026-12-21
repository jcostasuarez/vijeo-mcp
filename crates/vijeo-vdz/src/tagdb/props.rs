//! Binary properties of variables and members in `TagDatabase`.

use super::{prop, u32_at, utf16, utf16_bytes};
use crate::widgets::bin::{Reader, Writer, R};

/// Exact `DDTTagDatabase::PropertyDataType` wire tags (`1`-based on disk).
pub mod prop_ty {
    pub const NONE: u32 = 0x00;
    pub const UINT: u32 = 0x01;
    pub const BOOL: u32 = 0x02;
    pub const INT: u32 = 0x03;
    pub const STRING: u32 = 0x04;
    pub const DOUBLE: u32 = 0x05;
    pub const ULONG: u32 = 0x06;
    pub const TAG_SOURCE: u32 = 0x07;
    pub const TAG_SHARING: u32 = 0x08;
    pub const ALARM_SOUND_PLAY_MODE: u32 = 0x09;
    pub const ALARM_TYPE: u32 = 0x0A;
    pub const ALARM_VIBRATION_PATTERN: u32 = 0x0B;
    pub const ALARM_TRIGGER_CONDITION: u32 = 0x0C;
    pub const DATA_FORMAT_LEGACY: u32 = 0x0D;
    pub const DATA_FORMAT: u32 = 0x0E;
    pub const TAG_SIGNED: u32 = 0x0F;
    pub const DATA_LENGTH: u32 = 0x10;
    pub const EDITOR_MANAGED_TAG_TYPE: u32 = 0x11;
    /// `CFuncKeyArrayWrapper` (`u32 count | count × (u32 key, u32 blob_len, CFuncKey)`).
    pub const FUNC_KEY_ARRAY: u32 = 0x12;
    /// `CGlobalTagReference` (12 bytes: `u32 target_id, u32 tag_id, u32 member_id`).
    pub const GLOBAL_TAG_REF: u32 = 0x13;
    pub const ALARM_GROUP_ID: u32 = 0x14;
    pub const GROUP_OR_PARENT_ID: u32 = 0x15;
    pub const LANGUAGE_DATA: u32 = 0x16;
    pub const VARIABLE_REF_STRING: u32 = 0x17;
    pub const VARIABLE_REF_ID: u32 = 0x18;

    pub fn name(ty: u32) -> &'static str {
        match ty {
            NONE => "None",
            UINT => "UInt",
            BOOL => "Bool",
            INT => "Int",
            STRING => "String",
            DOUBLE => "Double",
            ULONG => "ULong",
            TAG_SOURCE => "TagSource",
            TAG_SHARING => "TagSharing",
            ALARM_SOUND_PLAY_MODE => "AlarmSoundPlayMode",
            ALARM_TYPE => "AlarmType",
            ALARM_VIBRATION_PATTERN => "AlarmVibrationPattern",
            ALARM_TRIGGER_CONDITION => "AlarmTriggerCondition",
            DATA_FORMAT_LEGACY => "DataFormatLegacy",
            DATA_FORMAT => "TagDataFormat",
            TAG_SIGNED => "TagSigned",
            DATA_LENGTH => "TagDataLength",
            EDITOR_MANAGED_TAG_TYPE => "EditorManagedTagType",
            FUNC_KEY_ARRAY => "CFuncKeyArrayWrapper",
            GLOBAL_TAG_REF => "CGlobalTagReference",
            ALARM_GROUP_ID => "AlarmGroupId",
            GROUP_OR_PARENT_ID => "GroupOrParentId",
            LANGUAGE_DATA => "CLanguageDataWrapper",
            VARIABLE_REF_STRING => "VariableRefString",
            VARIABLE_REF_ID => "VariableRefId",
            _ => "Unknown",
        }
    }
}

/// Decoded `ty = 0x13` (`DDTTagDatabase::CGlobalTagReference`, 12 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalTagRef {
    pub target_id: u32,
    pub tag_id: u32,
    pub member_id: u32,
}

impl GlobalTagRef {
    pub fn parse(raw: &[u8]) -> Option<Self> {
        if raw.len() != 12 {
            return None;
        }
        Some(Self {
            target_id: u32_at(raw, 0)?,
            tag_id: u32_at(raw, 4)?,
            member_id: u32_at(raw, 8)?,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend(self.target_id.to_le_bytes());
        out.extend(self.tag_id.to_le_bytes());
        out.extend(self.member_id.to_le_bytes());
        out
    }
}

/// Execution condition (`DDTTagDatabase::CCondition::Save` @ `0x10148430`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchCondition {
    pub version: u16,
    pub name: String,
    pub expr: String,
    pub field1: u32,
    pub field2: u32,
    pub field3: u32,
    pub field4: u32,
    pub sub_type: u16,
    pub sub_values: Vec<u32>,
}

impl TouchCondition {
    pub fn parse(r: &mut Reader) -> R<Self> {
        let version = r.u16()?;
        let name = read_fk_str(r)?;
        let expr = read_fk_str(r)?;
        let field1 = r.u32()?;
        let field2 = r.u32()?;
        let field3 = r.u32()?;
        let field4 = r.u32()?;
        let sub_type = r.u16()?;
        let sub_values = if sub_type == 0 {
            let count = r.u16()? as usize;
            if count > 1024 {
                return Err(format!("TouchCondition: implausible sub_values count {count}"));
            }
            (0..count).map(|_| r.u32()).collect::<R<Vec<_>>>()?
        } else {
            Vec::new()
        };
        Ok(Self { version, name, expr, field1, field2, field3, field4, sub_type, sub_values })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u16(self.version);
        write_fk_str(w, &self.name);
        write_fk_str(w, &self.expr);
        w.u32(self.field1);
        w.u32(self.field2);
        w.u32(self.field3);
        w.u32(self.field4);
        w.u16(self.sub_type);
        if self.sub_type == 0 {
            w.u16(self.sub_values.len() as u16);
            for &v in &self.sub_values {
                w.u32(v);
            }
        }
    }
}

/// Common header for every `CTouchFunction` (`DDTTagDatabase::CTouchFunction::SaveCommon` @ `0x10149aa0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchFunctionCommon {
    pub version: u16,
    pub id: u32,
    pub name: String,
    pub description: String,
    pub condition: TouchCondition,
}

impl TouchFunctionCommon {
    pub fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self {
            version: r.u16()?,
            id: r.u32()?,
            name: read_fk_str(r)?,
            description: read_fk_str(r)?,
            condition: TouchCondition::parse(r)?,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u16(self.version);
        w.u32(self.id);
        write_fk_str(w, &self.name);
        write_fk_str(w, &self.description);
        self.condition.write(w);
    }
}

/// Typed body of a `CTouchFunction` inside a `CFuncKey` (`DDTTagDatabase.dll` jump table `0x101525fc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TouchFunctionBody {
    /// Type 0: `CTFBit` (`Save` @ `0x10146ca0`).
    Bit { op: u16, target: String },
    /// Type 1: `CTFWord` (`Save` @ `0x1014a2e0`).
    Word { op: u16, dest: String, src: String, extra: String },
    /// Type 2: `CTFScript` (`Save` @ `0x1014b1d0`).
    Script { mode: u16, payload: Vec<u8> },
    /// Type 3: `CTFSpecial` (`Save` @ `0x1014c810`).
    Special { a: u16, b: u16, c: u16, d: u16, s1: String, s2: String, s3: String, e: u16, s4: String },
    /// Type 4: `CTFPopup` (`Save` @ `0x1014ddb0`).
    Popup { op: u16, pos_mode: u16, flags: u16, target: String, x: String, y: String, extra1: String, extra2: String },
    /// Type 7: `CTFVibration` (`Save` @ `0x1014f540`).
    Vibration { pattern: u32, duration: u32 },
    /// Type 8: `CTFTextDisplay` (`Save` @ `0x10150410`).
    TextDisplay {
        a: u32,
        s1: String,
        s2: String,
        b: u32,
        s3: String,
        s4: String,
        c: u32,
        s5: String,
        s6: String,
    },
    /// Unknown/unimplemented func_type; preserves remaining bytes losslessly.
    Raw { func_type: u32, bytes: Vec<u8> },
}

/// Single `CTouchFunction` action inside a `CFuncKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchFunction {
    pub func_type: u32,
    pub common: Option<TouchFunctionCommon>,
    pub body: TouchFunctionBody,
}

impl TouchFunction {
    pub fn parse(r: &mut Reader) -> R<Self> {
        let func_type = r.u32()?;
        match func_type {
            0 => {
                let common = TouchFunctionCommon::parse(r)?;
                let op = r.u16()?;
                let target = read_fk_str(r)?;
                Ok(Self { func_type, common: Some(common), body: TouchFunctionBody::Bit { op, target } })
            }
            1 => {
                let common = TouchFunctionCommon::parse(r)?;
                let op = r.u16()?;
                let dest = read_fk_str(r)?;
                let src = read_fk_str(r)?;
                let extra = read_fk_str(r)?;
                Ok(Self { func_type, common: Some(common), body: TouchFunctionBody::Word { op, dest, src, extra } })
            }
            2 => {
                let common = TouchFunctionCommon::parse(r)?;
                let mode = r.u16()?;
                let payload = r.bytes(r.left())?.to_vec();
                Ok(Self { func_type, common: Some(common), body: TouchFunctionBody::Script { mode, payload } })
            }
            3 => {
                let common = TouchFunctionCommon::parse(r)?;
                let a = r.u16()?;
                let b = r.u16()?;
                let c = r.u16()?;
                let d = r.u16()?;
                let s1 = read_fk_str(r)?;
                let s2 = read_fk_str(r)?;
                let s3 = read_fk_str(r)?;
                let e = r.u16()?;
                let s4 = read_fk_str(r)?;
                Ok(Self {
                    func_type,
                    common: Some(common),
                    body: TouchFunctionBody::Special { a, b, c, d, s1, s2, s3, e, s4 },
                })
            }
            4 => {
                let common = TouchFunctionCommon::parse(r)?;
                let op = r.u16()?;
                let pos_mode = r.u16()?;
                let flags = r.u16()?;
                let target = read_fk_str(r)?;
                let x = read_fk_str(r)?;
                let y = read_fk_str(r)?;
                let extra1 = read_fk_str(r)?;
                let extra2 = read_fk_str(r)?;
                Ok(Self {
                    func_type,
                    common: Some(common),
                    body: TouchFunctionBody::Popup { op, pos_mode, flags, target, x, y, extra1, extra2 },
                })
            }
            7 => {
                let common = TouchFunctionCommon::parse(r)?;
                let pattern = r.u32()?;
                let duration = r.u32()?;
                Ok(Self { func_type, common: Some(common), body: TouchFunctionBody::Vibration { pattern, duration } })
            }
            8 => {
                let common = TouchFunctionCommon::parse(r)?;
                let a = r.u32()?;
                let s1 = read_fk_str(r)?;
                let s2 = read_fk_str(r)?;
                let b = r.u32()?;
                let s3 = read_fk_str(r)?;
                let s4 = read_fk_str(r)?;
                let c = r.u32()?;
                let s5 = read_fk_str(r)?;
                let s6 = read_fk_str(r)?;
                Ok(Self {
                    func_type,
                    common: Some(common),
                    body: TouchFunctionBody::TextDisplay { a, s1, s2, b, s3, s4, c, s5, s6 },
                })
            }
            other => {
                let bytes = r.bytes(r.left())?.to_vec();
                Ok(Self { func_type: other, common: None, body: TouchFunctionBody::Raw { func_type: other, bytes } })
            }
        }
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(self.func_type);
        if let Some(c) = &self.common {
            c.write(w);
        }
        match &self.body {
            TouchFunctionBody::Bit { op, target } => {
                w.u16(*op);
                write_fk_str(w, target);
            }
            TouchFunctionBody::Word { op, dest, src, extra } => {
                w.u16(*op);
                write_fk_str(w, dest);
                write_fk_str(w, src);
                write_fk_str(w, extra);
            }
            TouchFunctionBody::Script { mode, payload } => {
                w.u16(*mode);
                w.bytes(payload);
            }
            TouchFunctionBody::Special { a, b, c, d, s1, s2, s3, e, s4 } => {
                w.u16(*a);
                w.u16(*b);
                w.u16(*c);
                w.u16(*d);
                write_fk_str(w, s1);
                write_fk_str(w, s2);
                write_fk_str(w, s3);
                w.u16(*e);
                write_fk_str(w, s4);
            }
            TouchFunctionBody::Popup { op, pos_mode, flags, target, x, y, extra1, extra2 } => {
                w.u16(*op);
                w.u16(*pos_mode);
                w.u16(*flags);
                write_fk_str(w, target);
                write_fk_str(w, x);
                write_fk_str(w, y);
                write_fk_str(w, extra1);
                write_fk_str(w, extra2);
            }
            TouchFunctionBody::Vibration { pattern, duration } => {
                w.u32(*pattern);
                w.u32(*duration);
            }
            TouchFunctionBody::TextDisplay { a, s1, s2, b, s3, s4, c, s5, s6 } => {
                w.u32(*a);
                write_fk_str(w, s1);
                write_fk_str(w, s2);
                w.u32(*b);
                write_fk_str(w, s3);
                write_fk_str(w, s4);
                w.u32(*c);
                write_fk_str(w, s5);
                write_fk_str(w, s6);
            }
            TouchFunctionBody::Raw { bytes, .. } => w.bytes(bytes),
        }
    }

    pub fn summary(&self) -> String {
        match &self.body {
            TouchFunctionBody::Bit { op, target } => format!("Bit(op={op}, {target})"),
            TouchFunctionBody::Word { op, dest, src, .. } => format!("Word(op={op}, {dest} <- {src})"),
            TouchFunctionBody::Script { mode, .. } => format!("Script(mode={mode})"),
            TouchFunctionBody::Special { a, s1, .. } => format!("Special(op={a}, {s1})"),
            TouchFunctionBody::Popup { op, target, .. } => format!("Popup(op={op}, {target})"),
            TouchFunctionBody::Vibration { pattern, duration } => format!("Vibration(pattern={pattern}, {duration}ms)"),
            TouchFunctionBody::TextDisplay { s1, .. } => format!("TextDisplay({s1})"),
            TouchFunctionBody::Raw { func_type, bytes } => format!("Raw(type={func_type}, {}B)", bytes.len()),
        }
    }
}

/// Decoded `CFuncKey` blob inside a `ty = 0x12` (`CFuncKeyArrayWrapper`) property (`DDTTagDatabase.dll` `0x101520b0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmActionKey {
    pub key: u32,
    pub version: u16,
    pub id: u32,
    pub name: String,
    pub enable_interlock: Option<bool>,
    pub interlock_raw: Option<String>,
    pub buzzer_on_touch: u32,
    pub functions: Vec<TouchFunction>,
}

/// Decoded `ty = 0x12` (`CFuncKeyArrayWrapper`) property value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmActionList {
    pub items: Vec<AlarmActionKey>,
}

fn read_fk_str(r: &mut Reader) -> R<String> {
    r.bstr()
}

fn write_fk_str(w: &mut Writer, s: &str) {
    w.bstr(s);
}

impl AlarmActionKey {
    pub fn parse_blob(key: u32, blob: &[u8]) -> R<Self> {
        let mut r = Reader::new(blob);
        let version = r.u16()?;
        let id = r.u32()?;
        let name = read_fk_str(&mut r)?;
        let (enable_interlock, interlock_raw) = if version > 4 {
            (Some(r.u8()? != 0), Some(read_fk_str(&mut r)?))
        } else {
            (None, None)
        };
        let buzzer_on_touch = r.u32()?;
        let func_count = r.u32()? as usize;
        if func_count > 256 {
            return Err(format!("AlarmActionKey: implausible func_count {func_count}"));
        }
        let mut functions = Vec::with_capacity(func_count);
        for _ in 0..func_count {
            functions.push(TouchFunction::parse(&mut r)?);
        }
        if r.left() != 0 {
            return Err(format!("AlarmActionKey: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Self { key, version, id, name, enable_interlock, interlock_raw, buzzer_on_touch, functions })
    }

    pub fn write_blob(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.version);
        w.u32(self.id);
        write_fk_str(&mut w, &self.name);
        if self.version > 4 {
            w.u8(self.enable_interlock.unwrap_or(false) as u8);
            write_fk_str(&mut w, self.interlock_raw.as_deref().unwrap_or(""));
        }
        w.u32(self.buzzer_on_touch);
        w.u32(self.functions.len() as u32);
        for f in &self.functions {
            f.write(&mut w);
        }
        w.o
    }
}

impl AlarmActionList {
    pub fn parse(raw: &[u8]) -> R<Self> {
        let mut r = Reader::new(raw);
        let count = r.u32()? as usize;
        if count > 256 {
            return Err(format!("AlarmActionList: implausible count {count}"));
        }
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            let key = r.u32()?;
            let blob_len = r.u32()? as usize;
            let blob = r.bytes(blob_len)?;
            items.push(AlarmActionKey::parse_blob(key, blob)?);
        }
        if r.left() != 0 {
            return Err(format!("AlarmActionList: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Self { items })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.items.len() as u32);
        for item in &self.items {
            let blob = item.write_blob();
            w.u32(item.key);
            w.u32(blob.len() as u32);
            w.bytes(&blob);
        }
        w.o
    }
}

/// Property of a variable: id, value type, and raw value bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub id: u32,
    pub ty: u32,
    pub raw: Vec<u8>,
}

const STR_TYPES: [u32; 2] = [4, 0x17];

impl Prop {
    pub fn text(&self) -> Option<String> {
        STR_TYPES.contains(&self.ty).then(|| utf16(self.raw.get(4..)?)).flatten()
    }

    /// Numeric value (byte or u32); `None` for strings, doubles, action blobs, and other types.
    pub fn int(&self) -> Option<u32> {
        match self.raw.len() {
            1 => Some(self.raw[0] as u32),
            4 if !STR_TYPES.contains(&self.ty) && self.ty != 0x12 => u32_at(&self.raw, 0),
            _ => None,
        }
    }

    pub fn double(&self) -> Option<f64> {
        (self.ty == 5).then(|| Some(f64::from_le_bytes(self.raw.as_slice().try_into().ok()?))).flatten()
    }

    pub fn global_tag_ref(&self) -> Option<GlobalTagRef> {
        (self.ty == prop_ty::GLOBAL_TAG_REF).then(|| GlobalTagRef::parse(&self.raw)).flatten()
    }

    pub fn alarm_actions(&self) -> Option<R<AlarmActionList>> {
        (self.ty == prop_ty::FUNC_KEY_ARRAY).then(|| AlarmActionList::parse(&self.raw))
    }

    /// Display representation of the value.
    pub fn display(&self) -> String {
        if let Some(t) = self.text() {
            t
        } else if let Some(d) = self.double() {
            d.to_string()
        } else if let Some(i) = self.int() {
            i.to_string()
        } else if let Some(g) = self.global_tag_ref() {
            format!("GlobalTagRef(target={}, tag={}, member={})", g.target_id, g.tag_id, g.member_id)
        } else if let Some(Ok(list)) = self.alarm_actions() {
            list.items
                .iter()
                .map(|k| {
                    let fns: Vec<String> = k.functions.iter().map(TouchFunction::summary).collect();
                    format!("{}[{}]", k.name, fns.join(", "))
                })
                .collect::<Vec<_>>()
                .join("; ")
        } else {
            self.raw.iter().map(|b| format!("{b:02x}")).collect()
        }
    }

    pub fn text_value(id: u32, s: &str) -> Self {
        let mut raw = (s.encode_utf16().count() as u32).to_le_bytes().to_vec();
        raw.extend(utf16_bytes(s));
        Prop { id, ty: 4, raw }
    }

    pub fn u32_value(id: u32, ty: u32, v: u32) -> Self {
        Prop { id, ty, raw: v.to_le_bytes().to_vec() }
    }

    pub fn byte_value(id: u32, v: u8) -> Self {
        Prop { id, ty: 2, raw: vec![v] }
    }

    pub fn double_value(id: u32, v: f64) -> Self {
        Prop { id, ty: 5, raw: v.to_le_bytes().to_vec() }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.id.to_le_bytes());
        out.extend(self.ty.to_le_bytes());
        out.extend(&self.raw);
    }
}

fn value_size(b: &[u8], ty: u32, at: usize) -> Option<usize> {
    Some(match ty {
        4 | 0x17 => 4usize.checked_add(2usize.checked_mul(u32_at(b, at)? as usize)?)?,
        0 => 0,
        2 => 1,
        5 => 8,
        0x12 => {
            // Alarm action list (props 0x0E / 0x0F):
            // u32 count | count × (u32 key, u32 blob_len, [u8; blob_len]).
            let count = u32_at(b, at)? as usize;
            let mut cur = at.checked_add(4)?;
            for _ in 0..count {
                let len = u32_at(b, cur.checked_add(4)?)? as usize;
                cur = cur.checked_add(8)?.checked_add(len)?;
                if cur > b.len() {
                    return None;
                }
            }
            cur - at
        }
        0x13 => 12,
        _ => 4,
    })
}

/// `u32 n | n × (u32 id, u32 type, value)` at `p`: returns (properties, end offset).
pub(super) fn parse_props(b: &[u8], mut p: usize) -> Option<(Vec<Prop>, usize)> {
    let n = u32_at(b, p)?;
    if n > 256 {
        return None;
    }
    p += 4;
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let (id, ty) = (u32_at(b, p)?, u32_at(b, p + 4)?);
        p += 8;
        let size = value_size(b, ty, p)?;
        out.push(Prop { id, ty, raw: b.get(p..p + size)?.to_vec() });
        p += size;
    }
    Some((out, p))
}

/// Properties sorted by id, as stored by Vijeo.
pub(super) fn encode_props(props: &[Prop]) -> Vec<u8> {
    let mut sorted: Vec<&Prop> = props.iter().collect();
    sorted.sort_by_key(|p| p.id);
    let mut out = (sorted.len() as u32).to_le_bytes().to_vec();
    for p in sorted {
        p.encode(&mut out);
    }
    out
}

pub(super) fn get(props: &[Prop], id: u32) -> Option<&Prop> {
    props.iter().find(|p| p.id == id)
}

pub(super) fn set(props: &mut Vec<Prop>, p: Prop) {
    props.retain(|x| x.id != p.id);
    props.push(p);
}

/// Text property: empty string removes it.
pub(super) fn set_text(props: &mut Vec<Prop>, id: u32, text: &str) {
    if text.is_empty() {
        props.retain(|x| x.id != id);
    } else {
        set(props, Prop::text_value(id, text));
    }
}

/// Initial value as stored by Vijeo: integer (type 3, also BOOL 0/1), double (REAL), or text (STRING).
pub(super) fn initial(ty: &str, v: &str) -> Result<Prop, String> {
    match ty {
        "STRING" => Ok(Prop::text_value(prop::INITIAL, v)),
        "REAL" => v.parse::<f64>().map(|d| Prop::double_value(prop::INITIAL, d)).map_err(|_| format!("initial_value '{v}' is not a number")),
        "BOOL" => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "enabled" | "on" => Ok(Prop::u32_value(prop::INITIAL, 3, 1)),
            "0" | "false" | "disabled" | "off" => Ok(Prop::u32_value(prop::INITIAL, 3, 0)),
            _ => Err(format!("initial_value '{v}' for BOOL must be 0/1 or true/false")),
        },
        _ => {
            let n: i64 = v.parse().map_err(|_| format!("initial_value '{v}' is not an integer"))?;
            let (lo, hi) = match ty {
                "INT" => (i16::MIN as i64, i16::MAX as i64),
                "UINT" => (0, u16::MAX as i64),
                "UDINT" => (0, u32::MAX as i64),
                _ => (i32::MIN as i64, i32::MAX as i64),
            };
            if !(lo..=hi).contains(&n) {
                return Err(format!("initial_value {n} out of range for {ty} ({lo}..{hi})"));
            }
            Ok(Prop::u32_value(prop::INITIAL, 3, n as u32))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_ty12_raw(entries: &[(u32, &[u8])]) -> Vec<u8> {
        let mut raw = (entries.len() as u32).to_le_bytes().to_vec();
        for &(key, blob) in entries {
            raw.extend(key.to_le_bytes());
            raw.extend((blob.len() as u32).to_le_bytes());
            raw.extend(blob);
        }
        raw
    }

    #[test]
    fn parse_and_roundtrip_ty12_empty_single_and_multi() {
        for entries in [
            vec![],
            vec![(3u32, b"\x06\x00\x70\x00F1PopupPanel".as_slice())],
            vec![(3u32, b"first".as_slice()), (7u32, b"second-blob-payload".as_slice())],
        ] {
            let p_actions = Prop { id: 0x0E, ty: 0x12, raw: encode_ty12_raw(&entries) };
            let p_group = Prop::u32_value(0x4D, 0x14, 10);
            let p_parent = Prop::u32_value(0x51, 0x15, 12);
            let input = vec![p_actions.clone(), p_group.clone(), p_parent.clone()];

            let bytes = encode_props(&input);
            let (parsed, end) = parse_props(&bytes, 0).expect("parse ty=0x12 props");
            assert_eq!(end, bytes.len());
            assert_eq!(parsed, input);
            assert_eq!(parsed[0].int(), None, "ty=0x12 must never be treated as numeric");
        }
    }

    #[test]
    fn parse_ty12_rejects_truncated_and_overflow() {
        // Count = 1 but missing key/len header.
        let mut buf = 1u32.to_le_bytes().to_vec();
        buf.extend(0x0Eu32.to_le_bytes());
        buf.extend(0x12u32.to_le_bytes());
        buf.extend(1u32.to_le_bytes());
        assert!(parse_props(&buf, 0).is_none());

        // Count = 1, key = 3, len = 100, but only 2 payload bytes present.
        buf.extend(3u32.to_le_bytes());
        buf.extend(100u32.to_le_bytes());
        buf.extend([0xAA, 0xBB]);
        assert!(parse_props(&buf, 0).is_none());

        // Huge count must bail out cleanly without panicking.
        let mut huge = 1u32.to_le_bytes().to_vec();
        huge.extend(0x0Eu32.to_le_bytes());
        huge.extend(0x12u32.to_le_bytes());
        huge.extend(u32::MAX.to_le_bytes());
        assert!(parse_props(&huge, 0).is_none());
    }

    #[test]
    fn decode_and_roundtrip_all_ty12_and_ty13_props_in_installed_vd62_samples() {
        let root = std::path::Path::new(r"C:\Users\Public\Documents\Vijeo-Designer 6.2\Vijeo-Manager\Samples");
        if !root.is_dir() {
            return;
        }
        fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect(&p, out);
                } else if p.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("swxcf")) {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        collect(root, &mut files);
        let mut ty12_count = 0usize;
        let mut ty13_count = 0usize;
        for f in &files {
            let mut cfb = crate::swx::open_swx(f).unwrap();
            let td = crate::swx::stream(&mut cfb, "/Services/TagDatabase").unwrap();
            let ns = crate::swx::stream(&mut cfb, "/Services/NameServer").unwrap();
            let db = crate::tagdb::TagDb::parse(td, ns).unwrap();
            for v in &db.vars {
                for p in &v.props {
                    if p.ty == prop_ty::FUNC_KEY_ARRAY {
                        let list = p.alarm_actions().unwrap().unwrap_or_else(|e| {
                            panic!("{} var '{}' prop {:#x} ty=0x12 decode failed: {e}", f.display(), v.name, p.id)
                        });
                        assert_eq!(list.write(), p.raw, "{} var '{}' prop {:#x} ty=0x12 byte mismatch", f.display(), v.name, p.id);
                        ty12_count += list.items.len();
                    } else if p.ty == prop_ty::GLOBAL_TAG_REF {
                        let r = p.global_tag_ref().expect("valid 12-byte CGlobalTagReference");
                        assert_eq!(r.write(), p.raw);
                        ty13_count += 1;
                    }
                }
            }
        }
        eprintln!("TagDatabase decoded ty=0x12 alarm actions: {ty12_count}, ty=0x13 global refs: {ty13_count}");
        assert!(ty12_count > 0, "expected >=1 decoded ty=0x12 alarm action in VD 6.2 samples");
    }
}
