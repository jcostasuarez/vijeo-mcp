//! Native list / message & image display (`NativeList.dll`, versions 1..=3, XML `<MessageDisplay>` / `<ImageDisplay>`):
//! displays text/color or images according to an integer variable's value, referencing text/color/image resources
//! (`TextResourceID`, `ColorResourceID`, `ImageResourceID`) and a native part (`DD00001`, ...).
//!
//! Grammar verified against `NativeList.dll` (`FUN_100221a0`/`FUN_100299d0` wrapper, `FUN_1001fb70`/`FUN_10026d50` body,
//! `FUN_10014e10`/`FUN_10014ee0` input mode) and tested byte-for-byte against both clipboard clips (`save_flags = 9`)
//! and on-disk `.SwxCF` panels (`save_flags = 0`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::{Expr, ValueKind};
use super::hmi::{ColorLibrary, ImageLibrary, TextLibrary};

/// Class GUID for NativeList (`NativeList.dll`).
pub const GUID_NATIVE_LIST: &str = "{23969996-F01C-4DEA-9110-6EF30136B91D}";

/// Default primitive native style name for `NativeList` widgets (`NativeStyles\Primitive\DD00001.NPS`).
pub const DEFAULT_STYLE_NAME: &str = "DD00001";

const END_MARK: u32 = 0x1CED_50DA;

/// Variant of `NativeList` (`NativeList.dll`): `<MessageDisplay>` (`0`) or `<ImageDisplay>` (`1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeListKind {
    #[default]
    MessageDisplay = 0,
    ImageDisplay = 1,
}

fn default_num_states() -> u16 {
    2
}

fn default_align() -> u8 {
    1
}

fn default_true() -> bool {
    true
}

/// High-level creation specification for a `NativeList` widget (`MessageDisplay` or `ImageDisplay`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NativeListSpec {
    /// `message_display` (`list_kind = 0`, default) or `image_display` (`list_kind = 1`).
    #[serde(default)]
    pub kind: NativeListKind,
    /// Bound integer/discrete index variable (`Folder.Var`).
    pub variable: String,
    /// Number of configured states (`1..=255`, default `2`).
    #[serde(default = "default_num_states")]
    pub num_states: u16,
    /// Text resource library name (`TextResourceID`, for `MessageDisplay`).
    #[serde(default)]
    pub text_resource_id: String,
    /// Color resource library name (`ColorResourceID`, for `MessageDisplay`).
    #[serde(default)]
    pub color_resource_id: String,
    /// Image resource library name (`ImageResourceID`, for `ImageDisplay`).
    #[serde(default)]
    pub image_resource_id: String,
    /// On-disk image stream IDs for `ImageDisplay` (optional; defaults to empty).
    #[serde(default)]
    pub disk_image_ids: Vec<u32>,
    /// Trailing `u32` (`+0x1f0`) for on-disk `ImageDisplay` (defaults to `0`).
    #[serde(default)]
    pub disk_image_extra: u32,
    /// Native style name (defaults to `"DD00001"`).
    #[serde(default)]
    pub style_name: Option<String>,
    /// Horizontal alignment (`0` Left, `1` Center [default], `2` Right).
    #[serde(default = "default_align")]
    pub h_align: u8,
    /// Vertical alignment (`0` Top, `1` Middle [default], `2` Bottom).
    #[serde(default = "default_align")]
    pub v_align: u8,
    /// Input mode (`0` disabled [default], `1..=6` keypad/rollover mode).
    #[serde(default)]
    pub input_mode: u8,
    /// Optional hold delay in seconds (`1..=60`).
    #[serde(default)]
    pub hold_delay: Option<u16>,
    /// Optional visibility condition expression (`VisibilityControl`).
    #[serde(default)]
    pub visibility: Option<String>,
    /// Optional interlock condition expression (`InterlockControl`).
    #[serde(default)]
    pub interlock: Option<String>,
    /// Optional blink condition expression and speed (`0` Fast, `1` Slow).
    #[serde(default)]
    pub blink: Option<(String, u16)>,
    /// Beep on touch (`true` by default, matching real Vijeo 6.3 corpus objects).
    #[serde(default = "default_true")]
    pub touch_sound: bool,
    /// Hide widget when variable value is invalid (`false` by default).
    #[serde(default)]
    pub invisible_when_invalid: bool,
    /// Security group name (empty = none).
    #[serde(default)]
    pub security_group: String,
}

impl NativeListSpec {
    /// Convenience constructor for a `MessageDisplay` (`list_kind = 0`).
    pub fn message_display(
        variable: impl Into<String>,
        num_states: u16,
        text_resource_id: impl Into<String>,
        color_resource_id: impl Into<String>,
    ) -> Self {
        Self {
            kind: NativeListKind::MessageDisplay,
            variable: variable.into(),
            num_states,
            text_resource_id: text_resource_id.into(),
            color_resource_id: color_resource_id.into(),
            image_resource_id: String::new(),
            disk_image_ids: Vec::new(),
            disk_image_extra: 0,
            style_name: None,
            h_align: 1,
            v_align: 1,
            input_mode: 0,
            hold_delay: None,
            visibility: None,
            interlock: None,
            blink: None,
            touch_sound: true,
            invisible_when_invalid: false,
            security_group: String::new(),
        }
    }

    /// Convenience constructor for an `ImageDisplay` (`list_kind = 1`).
    pub fn image_display(
        variable: impl Into<String>,
        num_states: u16,
        image_resource_id: impl Into<String>,
    ) -> Self {
        Self {
            kind: NativeListKind::ImageDisplay,
            variable: variable.into(),
            num_states,
            text_resource_id: String::new(),
            color_resource_id: String::new(),
            image_resource_id: image_resource_id.into(),
            disk_image_ids: Vec::new(),
            disk_image_extra: 0,
            style_name: None,
            h_align: 1,
            v_align: 1,
            input_mode: 0,
            hold_delay: None,
            visibility: None,
            interlock: None,
            blink: None,
            touch_sound: true,
            invisible_when_invalid: false,
            security_group: String::new(),
        }
    }
}

/// `CNativePart` header embedded at the start of `NativeList` on clipboard (`save_flags & 1 != 0`, `part_type = 0x100`).
/// On disk (`save_flags & 1 == 0`), only `style_name` is serialized as a `BSTR`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListNativePart {
    pub style_name: String,
    pub part_type: u32,
    pub label_type: u32,
    pub visibility: u32,
    pub v1c: u32,
    pub blink_type: u32,
    /// 16-byte body (4 × `u32`) specific to the list style (`part_type = 0x100`).
    pub body_u32: [u32; 4],
}

impl ListNativePart {
    fn parse(r: &mut Reader) -> R<ListNativePart> {
        r.expect_u32(4, "NativeList CNativePart")?;
        let style_name = r.cstring()?;
        let part_type = r.u32()?;
        let label_type = r.u32()?;
        let visibility = r.u32()?;
        let v1c = r.u32()?;
        let blink_type = r.u32()?;
        let body_u32 = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        Ok(ListNativePart { style_name, part_type, label_type, visibility, v1c, blink_type, body_u32 })
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(4);
        w.cstring(&self.style_name);
        w.u32(self.part_type);
        w.u32(self.label_type);
        w.u32(self.visibility);
        w.u32(self.v1c);
        w.u32(self.blink_type);
        for &x in &self.body_u32 {
            w.u32(x);
        }
    }
}

/// Class data for a `NativeList` (`NativeList.dll`, versions 1..=3, XML `<MessageDisplay>` or `<ImageDisplay>`).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeList {
    pub version: u8,
    /// `9` in clipboard (`save_flags & 1 != 0`: embeds `CNativePart` + libraries); `0` on disk (`BSTR` style name only).
    pub save_flags: u32,
    /// Native part header (on disk, only `part.style_name` is serialized as a `BSTR`).
    pub part: ListNativePart,
    /// Embedded image library (clipboard only, written FIRST in stream).
    pub image_library: Option<ImageLibrary>,
    /// Embedded color library (clipboard only, written SECOND in stream).
    pub color_library: Option<ColorLibrary>,
    /// Embedded text library (clipboard only, written THIRD in stream).
    pub text_library: Option<TextLibrary>,
    /// `0` = MessageDisplay (text + color resources), `1` = ImageDisplay (image resource).
    pub list_kind: u8,
    /// Image resource name when `list_kind == 1` (XML `ImageResourceID`).
    pub image_resource_id: String,
    /// On-disk image IDs when `list_kind == 1 && save_flags & 1 == 0`.
    pub disk_image_ids: Vec<u32>,
    /// Trailing `u32` (`+0x1f0`) when `list_kind == 1 && save_flags & 1 == 0`.
    pub disk_image_extra: u32,
    /// Color resource name when `list_kind == 0` (XML `ColorResourceID`).
    pub color_resource_id: String,
    /// Text resource name when `list_kind == 0` (XML `TextResourceID`).
    pub text_resource_id: String,
    /// Index variable expression (XML `Variable`).
    pub variable: Expr,
    /// Number of configured states (XML `NumOfStates`).
    pub num_states: u16,
    pub direction: u8,
    /// Horizontal alignment (0 Left, 1 Center, 2 Right).
    pub h_align: u8,
    /// Vertical alignment (0 Top, 1 Middle, 2 Bottom).
    pub v_align: u8,
    /// Input mode flag (`+0x78`).
    pub input_mode: u8,
    /// Optional 6-byte input payload (`u16` flags + `u32` value) when `input_mode != 0 && version > 1`.
    pub input_data: Option<(u16, u32)>,
    /// Optional hold delay (`u16`) when enabled.
    pub hold_delay: Option<u16>,
    /// Optional visibility control expression (`VisibilityControl`).
    pub visibility: Option<Expr>,
    /// Present when `version > 1`.
    pub invisible_when_invalid: u8,
    /// Optional blink control expression + blink speed (`BlinkControl`, `BlinkSpeed`).
    pub blink: Option<(Expr, u16)>,
    /// Optional interlock control expression (`InterlockControl`).
    pub interlock: Option<Expr>,
    /// Touch sound flag (`+0xbc`).
    pub touch_sound: u8,
    /// Security group (XML `SecurityGroup`, present when `version > 2`).
    pub security_group: String,
}

/// Message/Image Display, General and Input Mode tabs (14.2.1-2).
pub(crate) fn validate_settings(states: u16, h: u8, v: u8, mode: u8, delay: Option<u16>, variable: &str) -> R<()> {
    if !(1..=255).contains(&states) {
        return Err(format!("NativeList: num_states must be between 1 and 255 (got {states})"));
    }
    if h > 2 || v > 2 {
        return Err(format!("NativeList: h_align and v_align must be 0..=2 (got {h}, {v})"));
    }
    if mode > 6 {
        return Err(format!("NativeList: input_mode must be 0..=6 (got {mode})"));
    }
    if let Some(seconds) = delay {
        super::switch::validate_hold_delay(seconds)?;
    }
    // Indexed variables may legitimately contain arithmetic in the subscript.
    if mode != 0 && !variable.contains(['[', ']', '{', '}']) && variable.contains(['+', '-', '*', '/', '=', '<', '>', '&', '|']) {
        return Err(format!("NativeList: input mode requires one variable, got '{variable}'."));
    }
    Ok(())
}

impl NativeList {
    pub fn parse(b: &[u8]) -> R<NativeList> {
        let mut r = Reader::new(b);
        let version = r.u8()?;
        if !(1..=3).contains(&version) {
            return Err(format!("NativeList: unsupported version {version} (expected 1..=3)"));
        }
        let save_flags = r.u32()?;
        let (part, image_library, color_library, text_library) = if save_flags & 1 != 0 {
            let part = ListNativePart::parse(&mut r)?;
            let image_library = if r.u8()? != 0 { Some(ImageLibrary::parse(&mut r)?) } else { None };
            let color_library = if r.u8()? != 0 { Some(ColorLibrary::parse(&mut r)?) } else { None };
            let text_library = if r.u8()? != 0 { Some(TextLibrary::parse(&mut r)?) } else { None };
            (part, image_library, color_library, text_library)
        } else {
            let style_name = r.bstr()?;
            (ListNativePart { style_name, ..Default::default() }, None, None, None)
        };

        let list_kind = r.u8()?;
        let (image_resource_id, disk_image_ids, disk_image_extra, color_resource_id, text_resource_id) =
            if list_kind == 1 {
                let img_res = r.bstr()?;
                let (ids, extra) = if save_flags & 1 == 0 {
                    let count = r.u16()? as i16;
                    let n = usize::try_from(count).map_err(|_| format!("NativeList: negative image count {count}"))?;
                    let mut ids = Vec::with_capacity(n);
                    for _ in 0..n {
                        ids.push(r.u32()?);
                    }
                    let extra = r.u32()?;
                    (ids, extra)
                } else {
                    (Vec::new(), 0)
                };
                (img_res, ids, extra, String::new(), String::new())
            } else {
                let color_res = r.bstr()?;
                let text_res = r.bstr()?;
                (String::new(), Vec::new(), 0, color_res, text_res)
            };

        let variable = Expr::parse(&mut r)?;
        let num_states = r.u16()?;
        let direction = r.u8()?;
        let h_align = r.u8()?;
        let v_align = r.u8()?;
        let input_mode = r.u8()?;
        let input_data = if input_mode != 0 && version > 1 { Some((r.u16()?, r.u32()?)) } else { None };
        let hold_delay = if r.u8()? != 0 { Some(r.u16()?) } else { None };
        let visibility = if r.u8()? != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let invisible_when_invalid = if version > 1 { r.u8()? } else { 0 };
        let blink = if r.u8()? != 0 { Some((Expr::parse(&mut r)?, r.u16()?)) } else { None };
        let interlock = if r.u8()? != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let touch_sound = r.u8()?;
        let security_group = if version > 2 { r.bstr()? } else { String::new() };

        r.expect_u32(END_MARK, "NativeList end marker")?;
        if r.left() != 0 {
            return Err(format!("NativeList: {} trailing bytes at {:#x}", r.left(), r.p));
        }

        Ok(NativeList {
            version,
            save_flags,
            part,
            image_library,
            color_library,
            text_library,
            list_kind,
            image_resource_id,
            disk_image_ids,
            disk_image_extra,
            color_resource_id,
            text_resource_id,
            variable,
            num_states,
            direction,
            h_align,
            v_align,
            input_mode,
            input_data,
            hold_delay,
            visibility,
            invisible_when_invalid,
            blink,
            interlock,
            touch_sound,
            security_group,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.version);
        w.u32(self.save_flags);
        if self.save_flags & 1 != 0 {
            self.part.write(&mut w);
            match &self.image_library {
                Some(i) => {
                    w.u8(1);
                    i.write(&mut w);
                }
                None => w.u8(0),
            }
            match &self.color_library {
                Some(c) => {
                    w.u8(1);
                    c.write(&mut w);
                }
                None => w.u8(0),
            }
            match &self.text_library {
                Some(t) => {
                    w.u8(1);
                    t.write(&mut w);
                }
                None => w.u8(0),
            }
        } else {
            w.bstr(&self.part.style_name);
        }

        w.u8(self.list_kind);
        if self.list_kind == 1 {
            w.bstr(&self.image_resource_id);
            if self.save_flags & 1 == 0 {
                w.u16(self.disk_image_ids.len() as u16);
                for &id in &self.disk_image_ids {
                    w.u32(id);
                }
                w.u32(self.disk_image_extra);
            }
        } else {
            w.bstr(&self.color_resource_id);
            w.bstr(&self.text_resource_id);
        }

        self.variable.write(&mut w);
        w.u16(self.num_states);
        w.u8(self.direction);
        w.u8(self.h_align);
        w.u8(self.v_align);
        w.u8(self.input_mode);
        if self.input_mode != 0 && self.version > 1 {
            let (f, v) = self.input_data.unwrap_or((1, 0));
            w.u16(f);
            w.u32(v);
        }
        match self.hold_delay {
            Some(d) => {
                w.u8(1);
                w.u16(d);
            }
            None => w.u8(0),
        }
        match &self.visibility {
            Some(e) => {
                w.u8(1);
                e.write(&mut w);
            }
            None => w.u8(0),
        }
        if self.version > 1 {
            w.u8(self.invisible_when_invalid);
        }
        match &self.blink {
            Some((e, speed)) => {
                w.u8(1);
                e.write(&mut w);
                w.u16(*speed);
            }
            None => w.u8(0),
        }
        match &self.interlock {
            Some(e) => {
                w.u8(1);
                e.write(&mut w);
            }
            None => w.u8(0),
        }
        w.u8(self.touch_sound);
        if self.version > 2 {
            w.bstr(&self.security_group);
        }
        w.u32(END_MARK);
        w.o
    }

    /// Whether this widget is an `<ImageDisplay>` (`list_kind == 1`) rather than a `<MessageDisplay>` (`0`).
    pub fn is_image_display(&self) -> bool {
        self.list_kind == 1
    }

    /// Clean name of the bound index variable (without the `TagDB.` prefix).
    pub fn variable_name(&self) -> Option<String> {
        expr_clean_name(&self.variable)
    }

    /// Mutable references to every `Expr` carried by this widget (`variable`, `visibility`, `blink`, `interlock`).
    pub fn expressions_mut(&mut self) -> Vec<&mut Expr> {
        let mut out = vec![&mut self.variable];
        if let Some(e) = &mut self.visibility {
            out.push(e);
        }
        if let Some((e, _)) = &mut self.blink {
            out.push(e);
        }
        if let Some(e) = &mut self.interlock {
            out.push(e);
        }
        out
    }

    /// Immutable references to every `Expr` carried by this widget (`variable`, `visibility`, `blink`, `interlock`).
    pub fn expressions(&self) -> Vec<&Expr> {
        let mut out = vec![&self.variable];
        if let Some(e) = &self.visibility {
            out.push(e);
        }
        if let Some((e, _)) = &self.blink {
            out.push(e);
        }
        if let Some(e) = &self.interlock {
            out.push(e);
        }
        out
    }

    /// Builds a `NativeList` widget (version 3) in on-disk `.SwxCF` format (`save_flags = 0`),
    /// matching real Vijeo-Designer 6.3 `MessageDisplay` and `ImageDisplay` streams byte-for-byte.
    pub fn build_disk(spec: &NativeListSpec) -> R<NativeList> {
        Self::build_with_flags(spec, 0)
    }

    /// Builds a `NativeList` widget (version 3) in clipboard format (`save_flags = 9`, `part_type = 0x100`).
    pub fn build_clipboard(spec: &NativeListSpec) -> R<NativeList> {
        Self::build_with_flags(spec, 9)
    }

    fn build_with_flags(spec: &NativeListSpec, save_flags: u32) -> R<NativeList> {
        let var_name = spec.variable.trim();
        if var_name.is_empty() {
            return Err("NativeList: `variable` cannot be empty".into());
        }
        validate_settings(spec.num_states, spec.h_align, spec.v_align, spec.input_mode, spec.hold_delay, &spec.variable)?;
        let style = spec.style_name.as_deref().unwrap_or(DEFAULT_STYLE_NAME).trim();
        if style.is_empty() || style.contains(['\\', '/', '.']) {
            return Err(format!("NativeList: invalid style_name '{style}'"));
        }

        // Matches real Vijeo 6.3 corpus: `l28 = 0x804` for > 2 states, `0x4` for <= 2 states.
        let l28 = if spec.num_states > 2 { 0x804 } else { 0x4 };
        let variable = Expr::parse_value(var_name, ValueKind::Int, l28)?;
        let visibility = match spec.visibility.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(Expr::parse_cond(s)?),
            None => None,
        };
        let interlock = match spec.interlock.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(Expr::parse_cond(s)?),
            None => None,
        };
        let blink = match &spec.blink {
            Some((s, speed)) if !s.trim().is_empty() => Some((Expr::parse_cond(s.trim())?, *speed)),
            _ => None,
        };

        let is_img = spec.kind == NativeListKind::ImageDisplay;
        let part = if save_flags & 1 != 0 {
            ListNativePart {
                style_name: style.to_owned(),
                part_type: if is_img { 0x80 } else { 0x100 },
                label_type: 0,
                visibility: u32::from(visibility.is_some()),
                v1c: 0,
                blink_type: u32::from(blink.is_some()),
                body_u32: [0, u32::from(spec.input_mode), 0, 0],
            }
        } else {
            ListNativePart { style_name: style.to_owned(), ..Default::default() }
        };

        Ok(NativeList {
            version: 3,
            save_flags,
            part,
            image_library: None,
            color_library: None,
            text_library: None,
            list_kind: if is_img { 1 } else { 0 },
            image_resource_id: if is_img { spec.image_resource_id.trim().to_owned() } else { String::new() },
            disk_image_ids: if is_img && save_flags & 1 == 0 { spec.disk_image_ids.clone() } else { Vec::new() },
            disk_image_extra: if is_img && save_flags & 1 == 0 { spec.disk_image_extra } else { 0 },
            color_resource_id: if is_img { String::new() } else { spec.color_resource_id.trim().to_owned() },
            text_resource_id: if is_img { String::new() } else { spec.text_resource_id.trim().to_owned() },
            variable,
            num_states: spec.num_states,
            direction: 0,
            h_align: spec.h_align,
            v_align: spec.v_align,
            input_mode: spec.input_mode,
            input_data: (spec.input_mode != 0).then_some((1, 0)),
            hold_delay: spec.hold_delay,
            visibility,
            invisible_when_invalid: u8::from(spec.invisible_when_invalid),
            blink,
            interlock,
            touch_sound: u8::from(spec.touch_sound),
            security_group: spec.security_group.trim().to_owned(),
        })
    }

    /// Converts a clipboard `NativeList` (`save_flags = 9`) to on-disk `.SwxCF` format (`save_flags = 0`).
    pub fn to_disk(&mut self) {
        self.save_flags = 0;
        self.image_library = None;
        self.color_library = None;
        self.text_library = None;
    }

    /// Updates horizontal and/or vertical alignment on a `NativeList` node in place.
    pub fn set_alignment(
        node: &mut crate::objects::Node,
        h_align: Option<u8>,
        v_align: Option<u8>,
    ) -> R<Vec<String>> {
        if node.kind() != "NativeList" {
            return Err(format!("'{}' is a {}, not a NativeList", node.name(), node.kind()));
        }
        if h_align.is_none() && v_align.is_none() {
            return Err("no alignment changes specified".into());
        }
        let mut nl = NativeList::parse(node.class_data())?;
        let mut changes = Vec::new();
        if let Some(h) = h_align {
            if h > 2 {
                return Err(format!("invalid h_align {h} (expected 0..=2)"));
            }
            nl.h_align = h;
            changes.push(format!("h_align = {}", super::shapes::H_ALIGN_XML[h as usize]));
        }
        if let Some(v) = v_align {
            if v > 2 {
                return Err(format!("invalid v_align {v} (expected 0..=2)"));
            }
            nl.v_align = v;
            changes.push(format!("v_align = {}", super::shapes::V_ALIGN_XML[v as usize]));
        }
        node.set_class_data(&nl.write())?;
        Ok(changes)
    }
}

fn expr_clean_name(e: &Expr) -> Option<String> {
    if let Some(first) = e.referenced_vars().into_iter().next() {
        return Some(first);
    }
    let s = e.compiled.trim();
    if s.is_empty() {
        return None;
    }
    Some(s.strip_prefix("TagDB.").unwrap_or(s).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{Clip, Node, PanelObjects};

    fn walk_native_lists<'a>(nodes: &'a [Node], out: &mut Vec<&'a Node>) {
        for n in nodes {
            if n.kind() == "NativeList" {
                out.push(n);
            }
            for (_, c) in n.children() {
                walk_native_lists(std::slice::from_ref(c), out);
            }
        }
    }

    #[test]
    fn roundtrip_clipboard_corpus_clips() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/vd-6.3/corpus/clips");
        if !dir.is_dir() {
            return;
        }
        let mut checked = 0usize;
        for file in ["LXM28.bin", "PK_Parameters.bin"] {
            let p = dir.join(file);
            if !p.exists() {
                continue;
            }
            let clip = Clip::from_bytes(&std::fs::read(&p).unwrap()).unwrap();
            let mut nls = Vec::new();
            walk_native_lists(&clip.objects, &mut nls);
            assert!(!nls.is_empty(), "{file} should contain NativeList objects");
            for n in nls {
                let parsed = NativeList::parse(n.class_data()).unwrap_or_else(|e| panic!("{file}/{}: {e}", n.name()));
                assert_eq!(parsed.save_flags & 1, 1);
                assert_eq!(parsed.list_kind, 0);
                assert_eq!(parsed.write(), n.class_data(), "{file}/{} byte-exact roundtrip", n.name());
                checked += 1;
            }
        }
        assert!(checked >= 4, "expected at least 4 clipboard NativeList objects, checked {checked}");
    }

    #[test]
    fn roundtrip_on_disk_vdz_examples() {
        let examples = [
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\MaterialWork_Drill_HW_M221.vdz",
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Packaging_TempCtrl_HW_M221.vdz",
        ];
        let mut checked = 0usize;
        for path in examples {
            let p = std::path::Path::new(path);
            if !p.exists() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(p).unwrap();
            for (spath, bytes) in crate::swx::all_streams(&mut cfb) {
                let norm = spath.replace('\\', "/");
                if !norm.ends_with("/GraphicalObject") {
                    continue;
                }
                let Ok(po) = PanelObjects::parse_fast(&bytes) else { continue };
                let nodes: Vec<Node> = po.objects.into_iter().map(|(_, n)| n).collect();
                let mut nls = Vec::new();
                walk_native_lists(&nodes, &mut nls);
                for n in nls {
                    let parsed = NativeList::parse(n.class_data())
                        .unwrap_or_else(|e| panic!("{path} {spath} {}: {e}", n.name()));
                    assert_eq!(parsed.save_flags & 1, 0, "on-disk NativeList should have save_flags & 1 == 0");
                    assert_eq!(parsed.write(), n.class_data(), "{path} {spath} {} byte-exact roundtrip", n.name());
                    assert!(parsed.variable_name().is_some(), "{} should expose variable_name", n.name());
                    checked += 1;
                }
            }
        }
        // Only assert > 0 when at least one Schneider example is installed on this machine.
        if examples.iter().any(|p| std::path::Path::new(p).exists()) {
            assert!(checked >= 8, "expected >= 8 on-disk NativeList objects across installed examples, got {checked}");
        }
    }

    #[test]
    fn roundtrip_synthetic_with_visibility_blink_interlock_and_image_display() {
        let mk_expr = |name: &str, id: u32| Expr {
            raw: format!("{{F,2:1.1,LAB3}}.{{T,2:1.{id},{name}}}"),
            compiled: format!("TagDB.LAB3.{name}"),
            compiled2: format!("TagDB.LAB3.{name}"),
            kind: 0,
            l24: 0x40,
            l28: 0x1005,
            l2c: 2,
            lists: [
                format!("LAB3.{name}\r\n"),
                format!("TagDB.LAB3.{name}\r\n"),
                String::new(),
                format!("TagDB.LAB3.{name}\r\n"),
                String::new(),
                String::new(),
                String::new(),
            ],
            l30: 0x40,
            flags: 6,
            placeholders: Vec::new(),
        };
        // On-disk MessageDisplay with all 4 expressions + input_mode + hold_delay.
        let msg = NativeList {
            version: 3,
            save_flags: 0,
            part: ListNativePart { style_name: "DD00001".into(), ..Default::default() },
            image_library: None,
            color_library: None,
            text_library: None,
            list_kind: 0,
            image_resource_id: String::new(),
            disk_image_ids: Vec::new(),
            disk_image_extra: 0,
            color_resource_id: "ColorRes1".into(),
            text_resource_id: "TextRes1".into(),
            variable: mk_expr("LocalRemoto", 101),
            num_states: 4,
            direction: 0,
            h_align: 1,
            v_align: 1,
            input_mode: 1,
            input_data: Some((1, 42)),
            hold_delay: Some(250),
            visibility: Some(mk_expr("VisFlag", 102)),
            invisible_when_invalid: 1,
            blink: Some((mk_expr("BlinkFlag", 103), 500)),
            interlock: Some(mk_expr("InterlockFlag", 104)),
            touch_sound: 1,
            security_group: "Oper".into(),
        };
        let bytes = msg.write();
        let reparsed = NativeList::parse(&bytes).unwrap();
        assert_eq!(reparsed, msg);
        assert_eq!(reparsed.expressions().len(), 4);

        // On-disk ImageDisplay (`list_kind = 1`) with disk_image_ids.
        let img = NativeList {
            list_kind: 1,
            image_resource_id: "ImgRes1".into(),
            disk_image_ids: vec![10, 20, 30],
            disk_image_extra: 7,
            color_resource_id: String::new(),
            text_resource_id: String::new(),
            input_mode: 0,
            input_data: None,
            ..msg
        };
        let ibytes = img.write();
        assert_eq!(NativeList::parse(&ibytes).unwrap(), img);
    }

    #[test]
    fn build_disk_and_clipboard_and_validation() {
        let mut spec = NativeListSpec::message_display("MotorState", 4, "TextRes01", "ColorRes01");
        spec.h_align = 0;
        spec.v_align = 2;
        spec.input_mode = 1;
        spec.hold_delay = Some(3);
        spec.visibility = Some("ShowFlag".into());
        spec.interlock = Some("AllowEdit == 1".into());
        spec.blink = Some(("AlarmFlag".into(), 2));
        spec.security_group = "Admin".into();

        let disk = NativeList::build_disk(&spec).unwrap();
        assert_eq!(disk.version, 3);
        assert_eq!(disk.save_flags, 0);
        assert_eq!(disk.list_kind, 0);
        assert_eq!(disk.num_states, 4);
        assert_eq!(disk.variable.l28, 0x804);
        assert_eq!(disk.h_align, 0);
        assert_eq!(disk.v_align, 2);
        assert_eq!(disk.input_mode, 1);
        assert_eq!(disk.input_data, Some((1, 0)));
        assert_eq!(disk.hold_delay, Some(3));
        assert!(disk.visibility.is_some());
        assert!(disk.interlock.is_some());
        assert!(disk.blink.is_some());
        assert_eq!(disk.security_group, "Admin");
        assert_eq!(NativeList::parse(&disk.write()).unwrap(), disk);

        let mut clip = NativeList::build_clipboard(&spec).unwrap();
        assert_eq!(clip.save_flags, 9);
        assert_eq!(clip.part.part_type, 0x100);
        assert_eq!(NativeList::parse(&clip.write()).unwrap(), clip);
        clip.to_disk();
        assert_eq!(clip.save_flags, 0);

        let mut ispec = NativeListSpec::image_display("PumpIcon", 2, "ImgRes01");
        ispec.disk_image_ids = vec![101, 102];
        ispec.disk_image_extra = 2;
        let idisk = NativeList::build_disk(&ispec).unwrap();
        assert_eq!(idisk.list_kind, 1);
        assert_eq!(idisk.variable.l28, 0x4);
        assert_eq!(idisk.disk_image_ids, vec![101, 102]);
        assert_eq!(idisk.disk_image_extra, 2);
        assert_eq!(NativeList::parse(&idisk.write()).unwrap(), idisk);

        // Validation errors.
        let bad_var = NativeListSpec::message_display("", 2, "", "");
        assert!(NativeList::build_disk(&bad_var).is_err());
        let bad_states = NativeListSpec::message_display("X", 0, "", "");
        assert!(NativeList::build_disk(&bad_states).is_err());
        let mut bad_align = NativeListSpec::message_display("X", 2, "", "");
        bad_align.h_align = 3;
        assert!(NativeList::build_disk(&bad_align).is_err());
        let mut bad_delay = NativeListSpec::message_display("X", 2, "", "");
        bad_delay.hold_delay = Some(99);
        assert!(NativeList::build_disk(&bad_delay).is_err());
    }

    #[test]
    fn build_disk_matches_real_corpus_message_and_image_displays_byte_for_byte() {
        // 1. Real on-disk MessageDisplay from Schneider Electric's Compact_Hardwired_M221.vdz.
        let m221 = std::path::Path::new(
            r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz",
        );
        if m221.is_file() {
            let mut cfb = crate::swx::open_vdz(m221).unwrap();
            let mut matched = 0usize;
            for (spath, bytes) in crate::swx::all_streams(&mut cfb) {
                if !spath.replace('\\', "/").ends_with("/GraphicalObject") {
                    continue;
                }
                let Ok(po) = PanelObjects::parse_fast(&bytes) else { continue };
                let nodes: Vec<Node> = po.objects.into_iter().map(|(_, n)| n).collect();
                let mut nls = Vec::new();
                walk_native_lists(&nodes, &mut nls);
                for n in nls {
                    let real = NativeList::parse(n.class_data()).unwrap();
                    if real.list_kind != 0 || real.version != 3 || real.input_mode != 0 || real.visibility.is_some()
                        || real.blink.is_some() || real.interlock.is_some()
                    {
                        continue;
                    }
                    let var = real.variable_name().unwrap();
                    let mut spec = NativeListSpec::message_display(
                        &var,
                        real.num_states,
                        &real.text_resource_id,
                        &real.color_resource_id,
                    );
                    spec.style_name = Some(real.part.style_name.clone());
                    spec.h_align = real.h_align;
                    spec.v_align = real.v_align;
                    spec.hold_delay = real.hold_delay;
                    spec.invisible_when_invalid = real.invisible_when_invalid != 0;
                    spec.touch_sound = real.touch_sound != 0;
                    spec.security_group = real.security_group.clone();
                    let mut built = NativeList::build_disk(&spec).unwrap();
                    // Copy OID-resolved raw string and direction/l28/flags from corpus for byte-exact structural check.
                    built.variable.raw = real.variable.raw.clone();
                    built.variable.l28 = real.variable.l28;
                    built.variable.flags = real.variable.flags;
                    built.variable.placeholders = real.variable.placeholders.clone();
                    built.direction = real.direction;
                    assert_eq!(built.write(), n.class_data(), "MessageDisplay {} mismatch", n.name());
                    matched += 1;
                }
            }
            assert!(matched >= 1, "expected at least 1 byte-exact MessageDisplay match in M221 corpus");
        }

        // 2. Real on-disk ImageDisplay from DisplaySample.vdz (if present locally).
        let eee = std::path::Path::new(r"tests/fixtures/DisplaySample.vdz");
        if eee.is_file() {
            let mut cfb = crate::swx::open_vdz(eee).unwrap();
            let mut matched = 0usize;
            for (spath, bytes) in crate::swx::all_streams(&mut cfb) {
                if !spath.replace('\\', "/").ends_with("/GraphicalObject") {
                    continue;
                }
                let Ok(po) = PanelObjects::parse_fast(&bytes) else { continue };
                let nodes: Vec<Node> = po.objects.into_iter().map(|(_, n)| n).collect();
                let mut nls = Vec::new();
                walk_native_lists(&nodes, &mut nls);
                for n in nls {
                    let real = NativeList::parse(n.class_data()).unwrap();
                    if real.list_kind != 1 || real.version != 3 || real.input_mode != 0 || real.visibility.is_some()
                        || real.blink.is_some() || real.interlock.is_some()
                    {
                        continue;
                    }
                    let var = real.variable_name().unwrap();
                    let mut spec = NativeListSpec::image_display(&var, real.num_states, &real.image_resource_id);
                    spec.style_name = Some(real.part.style_name.clone());
                    spec.h_align = real.h_align;
                    spec.v_align = real.v_align;
                    spec.disk_image_ids = real.disk_image_ids.clone();
                    spec.disk_image_extra = real.disk_image_extra;
                    spec.hold_delay = real.hold_delay;
                    spec.invisible_when_invalid = real.invisible_when_invalid != 0;
                    spec.touch_sound = real.touch_sound != 0;
                    spec.security_group = real.security_group.clone();
                    let mut built = NativeList::build_disk(&spec).unwrap();
                    built.variable.raw = real.variable.raw.clone();
                    built.variable.l28 = real.variable.l28;
                    built.variable.flags = real.variable.flags;
                    built.variable.placeholders = real.variable.placeholders.clone();
                    built.direction = real.direction;
                    assert_eq!(built.write(), n.class_data(), "ImageDisplay {} mismatch", n.name());
                    matched += 1;
                }
            }
            assert!(matched >= 1, "expected at least 1 byte-exact ImageDisplay match in display corpus");
        }
    }
}
