//! Native list / message & image display (`NativeList.dll`, versions 1..=3, XML `<MessageDisplay>` / `<ImageDisplay>`):
//! displays text/color or images according to an integer variable's value, referencing text/color/image resources
//! (`TextResourceID`, `ColorResourceID`, `ImageResourceID`) and a native part (`DD00001`, ...).
//!
//! Grammar verified against `NativeList.dll` (`FUN_100221a0`/`FUN_100299d0` wrapper, `FUN_1001fb70`/`FUN_10026d50` body,
//! `FUN_10014e10`/`FUN_10014ee0` input mode) and tested byte-for-byte against both clipboard clips (`save_flags = 9`)
//! and on-disk `.SwxCF` panels (`save_flags = 0`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorLibrary, ImageLibrary, TextLibrary};

/// Class GUID for NativeList (`NativeList.dll`).
pub const GUID_NATIVE_LIST: &str = "{23969996-F01C-4DEA-9110-6EF30136B91D}";

const END_MARK: u32 = 0x1CED_50DA;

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

    fn write(&self, w: &mut Writer) {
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
}

fn expr_clean_name(e: &Expr) -> Option<String> {
    if let Some(first) = e.lists[0].lines().find(|l| !l.trim().is_empty()) {
        return Some(first.trim().to_owned());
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
            raw: format!("{{F,2:1.1,SET3}}.{{T,2:1.{id},{name}}}"),
            compiled: format!("TagDB.SET3.{name}"),
            compiled2: format!("TagDB.SET3.{name}"),
            kind: 0,
            l24: 0x40,
            l28: 0x1005,
            l2c: 2,
            lists: [
                format!("SET3.{name}\r\n"),
                format!("TagDB.SET3.{name}\r\n"),
                String::new(),
                format!("TagDB.SET3.{name}\r\n"),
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
}
