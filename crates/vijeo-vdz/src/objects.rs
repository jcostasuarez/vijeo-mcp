//! Panel objects as copied and pasted by Vijeo: `63INDE_VIJEO_ObjectClipboard` format
//! (inventory §13.2; prototype in `tools/vdobj`).
//!
//! - The clipboard payload is a compound file containing the `ObjectData/ObjectData` stream and the
//!   `DetachedTagSet` stream (variables used by the objects). Toolchest parts are identical with an 8-byte prefix.
//! - `ObjectData`: anchor (`2 × i32`: top-left corner of the selection) followed by top-level objects in sequence,
//!   each with its class GUID and serialized data, up to the end of the stream.
//! - Common header (`BaseGraphicalObject::Save`): `u8` version = 3, `u32` id, `4 × i16` absolute inclusive
//!   rectangle, name (`u32` byte length including NUL + UTF-16), `u8` flags (bit 0: extension), extension,
//!   sentinel `0x1CED50DA`. Followed by class-specific data.
//! - Groups (including smart objects): `u32` version, children as `u32 size + 16 bytes + size bytes`, `u32 0`,
//!   and a tail. When editing a child, its size is recalculated on serialization.
//!
//! Top-level objects have no length prefix: boundaries are found by scanning for the next valid header, and
//! [`Clip::parse`] verifies that re-serializing reproduces the exact input bytes.

use std::io::{Read, Write};

const END_MARK: u32 = 0x1CED50DA;
const OFF_RECT: usize = 16 + 1 + 4; // GUID, version, id
const OFF_NAME: usize = OFF_RECT + 8;
const CFB_MAGIC: [u8; 4] = [0xD0, 0xCF, 0x11, 0xE0];

/// Clipboard format name for panel editor objects (6.3).
pub const CLIPBOARD_FORMAT: &str = "63INDE_VIJEO_ObjectClipboard";
/// Clipboard format written by Vijeo when copying an entire panel in the Navigator.
pub const PANEL_CLIPBOARD_FORMAT: &str = "63INDE_VIJEO_WINDOW_CLIPBOARD_COPY_DATA";

/// Error for objects with the legacy header (version 2, rectangle stored as doubles): Vijeo can load them,
/// but they are not parsed here (`Image Library` libraries and some Toolchest templates).
pub const LEGACY: &str = "legacy object header (version 2), not supported";

/// Error for Toolchest parts that represent an entire panel (`WindowObject` + `GraphicalObject`).
pub const PANEL: &str = "this is an entire panel, not standalone objects";

/// Empty `DetachedTagSet` with no variables (used by Toolchest parts).
pub const EMPTY_TAGS: [u8; 45] = [
    0x28, 0, 0, 0, 2, 0, 0, 0, 0xef, 0xef, 0xef, 0xef, 0, 0, 0, 0, 0xa2, 0x0f, 0, 0, 0xef, 0xef, 0xef, 0xef, 0, 0, 0, 0, 0x6f, 0, 0,
    0, 0xda, 0x50, 0xed, 0x1c, 0, 0, 0, 0, 0xda, 0x50, 0xed, 0x1c, 0,
];

/// Header extension without animations, as written by Vijeo.
pub const EMPTY_EXTENSION: [u8; 8] = [3, 0, 0, 0, 0, 0, 0, 0];

/// Class GUID bytes (in `WriteClassStm` order) from its `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` text form.
pub fn guid_bytes(s: &str) -> Result<[u8; 16], String> {
    let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 32 {
        return Err(format!("invalid GUID: {s}"));
    }
    let byte = |i: usize| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap();
    let mut g = [0u8; 16];
    // Data1 (4 B), Data2 (2 B), Data3 (2 B) in little-endian; Data4 as-is.
    for (dst, src) in [(0, 3), (1, 2), (2, 1), (3, 0), (4, 5), (5, 4), (6, 7), (7, 6)] {
        g[dst] = byte(src);
    }
    for (i, slot) in g.iter_mut().enumerate().skip(8) {
        *slot = byte(i);
    }
    Ok(g)
}

fn rd_u32(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn rd_i16(b: &[u8], o: usize) -> Option<i16> {
    b.get(o..o + 2).map(|s| i16::from_le_bytes(s.try_into().unwrap()))
}

fn u16_at(v: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([v[i], v[i + 1]])
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

pub fn guid_str(g: &[u8]) -> String {
    let d1 = u32::from_le_bytes(g[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(g[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(g[6..8].try_into().unwrap());
    format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}", g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15])
}

/// Class GUID as stored in the stream (resolved via `CPFUtility::CLSIDReverseLookup`) and its object kind.
/// Used only for display names: parsing does not depend on this table.
const KINDS: &[(&str, &str)] = &[
    ("{3E217838-CB27-4AE0-9CBC-F7C1D1336474}", "Group"),
    ("{A75C95D0-AA7D-11D2-AA42-00A0C9CE0C40}", "Group"),
    ("{3BE64A91-D329-4653-9891-AA4EE97464C2}", "Rectangle"),
    ("{F43A7170-B104-11D2-B86D-00A0C9A0F105}", "Rectangle"),
    ("{CFD4B0CC-678F-4F78-980C-24C14CBE68E1}", "Text"),
    ("{7AFD8809-AFD9-11D2-8CDB-00A0C9A0FF8F}", "Text"),
    ("{347CCED5-5E26-497A-A140-EA017D0272BA}", "Switch"),
    ("{C29C3B73-7AD6-4E52-A271-30A8376E05C2}", "Image"),
    ("{B926ADF7-AF05-11D2-8CDB-00A0C9A0FF8F}", "Image"),
    ("{5FD5A5E2-2428-4024-9029-EEF4A8FF82A4}", "DataDisplay"),
    ("{8CCD8CE7-3AC7-447A-BF36-C3A7A9FA73F1}", "Polyline"),
    ("{8FDB4A8B-C40F-4336-A1EA-BFDA2A4545B7}", "Polygon"),
    ("{78914787-36A8-4096-9256-DF9BD6C180AA}", "Line"),
    ("{22A41009-62E3-4612-B997-032976965397}", "Circle"),
    ("{94122865-3DE8-4419-9FC8-FDBFC6AD2092}", "Arc"),
    ("{C0E3BF5B-3D58-4D95-86B1-570E00856691}", "Pie"),
    ("{40DCF99F-4F72-4324-9579-1CCC57F811FA}", "SymPolygon"),
    ("{975F1095-4FAF-4F39-9E70-3AF003F4AC52}", "Dot"),
    ("{C3E49131-12E1-4B0B-B800-16EB9D8115F7}", "BezierCurve"),
    ("{F8D146D0-E08B-4233-ACF8-67AC80415EBA}", "Lamp"),
    ("{6334D9F0-692C-4022-B6AC-D89F10AA26BB}", "Lamp"),
    ("{25806192-B36E-11D1-956F-008029E62139}", "Scale"),
    ("{14A49847-15B6-4EEE-A41D-A4D5C716C886}", "Scale"),
    ("{1231AE6C-E4DB-415C-B71B-086B3BC2788B}", "BarGraph"),
    ("{EA3D9D75-06D9-416C-B794-7E520FD73B7A}", "Meter"),
    ("{7C30E94E-FE74-483D-A082-4E5636774390}", "TrendGraph"),
    ("{C1EA5369-C4ED-433D-9057-CCFA2DB2DB5B}", "JpegViewer"),
    ("{23969996-F01C-4DEA-9110-6EF30136B91D}", "NativeList"),
    ("{3030F383-8DB4-47E6-A77A-1E63AD52D861}", "TabletPart"),
    ("{86C17F2F-F0DF-4BC0-9DC0-68AB418587C3}", "AlarmSummary"),
    ("{93DFF242-5B73-4354-BC32-DC7248C981A9}", "Selector"),
    ("{C49EBE06-AFBE-4FE1-8C39-2A9728A815B2}", "Video"),
];

fn kind_of(guid: &str) -> Option<&'static str> {
    KINDS.iter().find(|(g, _)| *g == guid).map(|(_, k)| *k)
}

/// Common header of an object starting (with its GUID) at `o`. Returns the offset right after the header
/// (past the end marker) and the object name.
fn header(b: &[u8], o: usize) -> Option<(usize, String)> {
    b.get(o..o + 16)?;
    if *b.get(o + 16)? != 3 {
        return None;
    }
    let mut p = o + OFF_NAME;
    for i in 0..4 {
        rd_i16(b, o + OFF_RECT + 2 * i)?;
    }
    let n = rd_u32(b, p)? as usize;
    if n < 4 || !n.is_multiple_of(2) || n > 512 {
        return None;
    }
    p += 4;
    let s = b.get(p..p + n)?;
    if s[n - 2] != 0 || s[n - 1] != 0 {
        return None;
    }
    let units: Vec<u16> = s[..n - 2].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    if units.iter().any(|&c| c < 0x20) {
        return None;
    }
    let name = String::from_utf16(&units).ok()?;
    p += n;
    let flags = *b.get(p)?;
    p += 1;
    let mark = if flags & 1 == 0 {
        (rd_u32(b, p)? == END_MARK).then_some(p)?
    } else {
        // Extension (`IPersistStream`): starts with `u32 3`, is short, and ends with the sentinel mark.
        if rd_u32(b, p)? != 3 {
            return None;
        }
        (p + 4..p + 0x10000).find(|&q| rd_u32(b, q) == Some(END_MARK))?
    };
    Some((mark + 4, name))
}

/// Group child entry: 16 unused group-header bytes + the child node.
pub type GroupChild = ([u8; 16], Node);

/// Serialized object (GUID + payload). Groups are split into header (up to and including the group version),
/// children (16 bytes unused by Vijeo + the child node), and tail, so child sizes can be recomputed on edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Leaf(Vec<u8>),
    Group { head: Vec<u8>, children: Vec<GroupChild>, tail: Vec<u8> },
}

impl Node {
    /// Parses an object starting at `o` and ending at or before `limit`. Returns the node and, for a group,
    /// where its child list ends (the tail has no length prefix; for a child, its end is given by its size).
    fn parse(b: &[u8], o: usize, limit: usize, depth: usize) -> Option<(Node, Option<usize>)> {
        let (base_end, _) = header(b, o)?;
        if depth < 32 {
            if let Some((children, list_end)) = Self::parse_children(b, base_end, limit, depth) {
                return Some((Node::Group { head: b[o..base_end + 4].to_vec(), children, tail: Vec::new() }, Some(list_end)));
            }
        }
        Some((Node::Leaf(Vec::new()), None))
    }

    /// Parses a group's child list at `p` (`u32` version + `[size, 16 bytes, GUID…]…` + `0`).
    fn parse_children(b: &[u8], p: usize, limit: usize, depth: usize) -> Option<(Vec<GroupChild>, usize)> {
        let version = rd_u32(b, p)?;
        if version == 0 || version > 32 {
            return None;
        }
        let mut q = p + 4;
        let mut out = Vec::new();
        loop {
            let size = rd_u32(b, q)? as usize;
            if size == 0 {
                q += 4;
                break;
            }
            let start = q + 4 + 16;
            let end = start.checked_add(size)?;
            if end > limit {
                return None;
            }
            let junk: [u8; 16] = b.get(q + 4..start)?.try_into().ok()?;
            let (node, list_end) = Node::parse(b, start, end, depth + 1)?;
            out.push((junk, node.complete(b, start, end, list_end)));
            q = end;
        }
        (!out.is_empty()).then_some((out, q))
    }

    /// Fills in the node's raw bytes once its end offset (`end`) is known.
    fn complete(self, b: &[u8], start: usize, end: usize, list_end: Option<usize>) -> Node {
        match (self, list_end) {
            (Node::Group { head, children, .. }, Some(le)) => Node::Group { head, children, tail: b[le..end].to_vec() },
            _ => Node::Leaf(b[start..end].to_vec()),
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Node::Leaf(v) => out.extend_from_slice(v),
            Node::Group { head, children, tail } => {
                out.extend_from_slice(head);
                for (junk, c) in children {
                    let cb = c.bytes();
                    out.extend_from_slice(&(cb.len() as u32).to_le_bytes());
                    out.extend_from_slice(junk);
                    out.extend_from_slice(&cb);
                }
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(tail);
            }
        }
    }

    fn own(&self) -> &Vec<u8> {
        match self {
            Node::Leaf(v) => v,
            Node::Group { head, .. } => head,
        }
    }

    fn own_mut(&mut self) -> &mut Vec<u8> {
        match self {
            Node::Leaf(v) => v,
            Node::Group { head, .. } => head,
        }
    }

    /// Creates a new leaf object: common header (id 0: Vijeo assigns one on paste) and class data.
    /// `rect` = `[left, top, width, height]`. `extension` holds animations (use [`EMPTY_EXTENSION`] for none).
    pub fn new_leaf(guid: [u8; 16], name: &str, rect: [i32; 4], extension: &[u8], class_data: &[u8]) -> Result<Node, String> {
        let mut v = guid.to_vec();
        v.push(3);
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&[0u8; 8]);
        v.extend_from_slice(&4u32.to_le_bytes());
        v.extend_from_slice(&[b'X', 0, 0, 0]);
        v.push(1);
        v.extend_from_slice(extension);
        v.extend_from_slice(&END_MARK.to_le_bytes());
        v.extend_from_slice(class_data);
        let mut n = Node::Leaf(v);
        n.rename(name)?;
        let [l, t, w, h] = rect;
        if w < 1 || h < 1 {
            return Err(format!("invalid size: {w}×{h}"));
        }
        n.set_rect([l, t, l + w - 1, t + h - 1])?;
        Ok(n)
    }

    /// Offsets of the flags byte and the end of the common header (past the sentinel mark) inside `own()`.
    fn layout(&self) -> (usize, usize) {
        let h = self.own();
        let n = rd_u32(h, OFF_NAME).unwrap() as usize;
        let (end, _) = header(h, 0).expect("header already validated during parse");
        (OFF_NAME + 4 + n, end)
    }

    /// Header extension (animations), if present.
    pub fn extension(&self) -> Option<&[u8]> {
        let (fl, end) = self.layout();
        let h = self.own();
        (h[fl] & 1 == 1).then(|| &h[fl + 1..end - 4])
    }

    /// Replaces the header extension (animations).
    pub fn set_extension(&mut self, ext: &[u8]) -> Result<(), String> {
        if rd_u32(ext, 0) != Some(3) {
            return Err("extension must start with u32 3".into());
        }
        let (fl, end) = self.layout();
        let h = self.own_mut();
        let flags = h[fl] | 1;
        let mut field = vec![flags];
        field.extend_from_slice(ext);
        h.splice(fl..end - 4, field);
        Ok(())
    }

    /// Class-specific data (following the common header). For a group, this is the group version.
    pub fn class_data(&self) -> &[u8] {
        let (_, end) = self.layout();
        &self.own()[end..]
    }

    /// Replaces the class-specific data of a non-group object.
    pub fn set_class_data(&mut self, data: &[u8]) -> Result<(), String> {
        if self.is_group() {
            return Err("group class data cannot be replaced wholesale".into());
        }
        let (_, end) = self.layout();
        let h = self.own_mut();
        h.truncate(end);
        h.extend_from_slice(data);
        Ok(())
    }

    pub fn guid(&self) -> String {
        guid_str(&self.own()[..16])
    }

    /// Object kind (`Switch`, `Text`, etc.); `SmartObject` for smart-object groups, or the raw GUID
    /// for classes not in the lookup table.
    pub fn kind(&self) -> String {
        let g = self.guid();
        match (kind_of(&g), self) {
            (Some("Group"), Node::Group { tail, .. }) if rd_u32(tail, 0).is_some_and(|f| f & 1 != 0) => "SmartObject".into(),
            (Some(k), _) => k.into(),
            (None, Node::Group { .. }) => "Group".into(),
            (None, _) => g,
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self, Node::Group { .. })
    }

    pub fn children(&self) -> &[([u8; 16], Node)] {
        match self {
            Node::Group { children, .. } => children,
            Node::Leaf(_) => &[],
        }
    }

    /// Transforms strings in this object and all of its children using `f`; returns how many were changed.
    pub fn edit_all_strings(&mut self, f: &dyn Fn(&str) -> Option<String>) -> Result<usize, String> {
        let mut n = self.edit_strings(f)?;
        if let Node::Group { children, .. } = self {
            for (_, c) in children {
                n += c.edit_all_strings(f)?;
            }
        }
        Ok(n)
    }

    /// Replaces `old` with `new` inside strings of this object and all of its descendants.
    pub fn replace_all(&mut self, old: &str, new: &str) -> Result<usize, String> {
        let mut n = self.replace(old, new)?;
        if let Node::Group { children, .. } = self {
            for (_, c) in children {
                n += c.replace_all(old, new)?;
            }
        }
        Ok(n)
    }

    pub fn name(&self) -> String {
        let h = self.own();
        let n = rd_u32(h, OFF_NAME).unwrap() as usize;
        let units: Vec<u16> = h[OFF_NAME + 4..OFF_NAME + 2 + n].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    }

    /// `[left, top, right, bottom]` (inclusive).
    pub fn rect(&self) -> [i32; 4] {
        let h = self.own();
        std::array::from_fn(|i| rd_i16(h, OFF_RECT + 2 * i).unwrap() as i32)
    }

    pub fn set_rect(&mut self, r: [i32; 4]) -> Result<(), String> {
        let mut v = [0i16; 4];
        for (i, x) in r.iter().enumerate() {
            v[i] = i16::try_from(*x).map_err(|_| format!("coordinate out of range: {x}"))?;
        }
        if v[2] < v[0] || v[3] < v[1] {
            return Err(format!("empty rectangle: {r:?}"));
        }
        let h = self.own_mut();
        for (i, x) in v.iter().enumerate() {
            h[OFF_RECT + 2 * i..OFF_RECT + 2 * i + 2].copy_from_slice(&x.to_le_bytes());
        }
        Ok(())
    }

    pub fn rename(&mut self, new: &str) -> Result<(), String> {
        if new.is_empty() || new.chars().any(|c| (c as u32) < 0x20) || new.encode_utf16().count() > 250 {
            return Err(format!("invalid object name: «{new}»"));
        }
        let h = self.own_mut();
        let n = rd_u32(h, OFF_NAME).unwrap() as usize;
        let mut enc = utf16(new);
        enc.extend_from_slice(&[0, 0]);
        let mut field = (enc.len() as u32).to_le_bytes().to_vec();
        field.extend_from_slice(&enc);
        h.splice(OFF_NAME..OFF_NAME + 4 + n, field);
        Ok(())
    }

    /// Shifts this object and all of its children by `(dx, dy)`.
    pub fn shift(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        let r = self.rect();
        self.set_rect([r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy])?;
        if let Node::Group { children, .. } = self {
            for (_, c) in children {
                c.shift(dx, dy)?;
            }
        }
        self.map_line(|x, y| (x + dx as f64, y + dy as f64))
    }

    /// Resizes a standalone object's rectangle (`[left, top, right, bottom]` inclusive). Lines store their
    /// endpoints in absolute coordinates inside class data, so they are mapped into the new rectangle.
    pub fn resize(&mut self, r: [i32; 4]) -> Result<(), String> {
        let old = self.rect();
        self.set_rect(r)?;
        let scale = |v: f64, o0: i32, o1: i32, n0: i32, n1: i32| {
            if o1 == o0 {
                n0 as f64 + (v - o0 as f64)
            } else {
                n0 as f64 + (v - o0 as f64) * (n1 - n0) as f64 / (o1 - o0) as f64
            }
        };
        self.map_line(|x, y| (scale(x, old[0], old[2], r[0], r[2]), scale(y, old[1], old[3], r[1], r[3])))
    }

    pub(crate) fn set_line_points(&mut self, [x, y]: [i32; 2], [u, v]: [i32; 2]) -> Result<(), String> {
        if self.guid() != crate::widgets::shapes::GUID_LINE {
            return Err("set_line_points requires a Line".into());
        }
        if (x, y) == (u, v) || [x, y, u, v].iter().any(|&n| i16::try_from(n).is_err()) {
            return Err("Expected two distinct signed 16-bit pixel positions".into());
        }
        let mut line = crate::widgets::shapes::Line::parse(self.class_data())?;
        line.start = (x.into(), y.into());
        line.end = (u.into(), v.into());
        self.set_rect([x.min(u), y.min(v), x.max(u), y.max(v)])?;
        self.set_class_data(&line.write())
    }

    /// Applies `f` to endpoints/vertices if the object stores absolute geometry (Line, Polyline, Polygon).
    fn map_line(&mut self, f: impl Fn(f64, f64) -> (f64, f64)) -> Result<(), String> {
        if !matches!(self, Node::Leaf(_)) {
            return Ok(());
        }
        match self.guid().as_str() {
            crate::widgets::shapes::GUID_LINE => {
                let mut l = crate::widgets::shapes::Line::parse(self.class_data())?;
                l.start = f(l.start.0, l.start.1);
                l.end = f(l.end.0, l.end.1);
                self.set_class_data(&l.write())
            }
            crate::widgets::shapes::GUID_POLYLINE => {
                let mut p = crate::widgets::shapes::Polyline::parse(self.class_data())?;
                p.map_points(f);
                self.set_class_data(&p.write())
            }
            crate::widgets::shapes::GUID_POLYGON => {
                let mut p = crate::widgets::shapes::Polygon::parse(self.class_data())?;
                p.map_points(f);
                self.set_class_data(&p.write())
            }
            _ => Ok(()),
        }
    }

    /// Adjusts a group's rectangle (and its subgroups') to the bounding box of its children, as stored by Vijeo.
    pub fn refit(&mut self) -> Result<(), String> {
        if let Node::Group { children, .. } = self {
            let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for (_, c) in children.iter_mut() {
                c.refit()?;
                let r = c.rect();
                u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
            }
            if !children.is_empty() {
                self.set_rect(u)?;
            }
        }
        Ok(())
    }

    /// Start of the object's own data right after the name field.
    fn data_start(&self) -> usize {
        OFF_NAME + 4 + rd_u32(self.own(), OFF_NAME).unwrap() as usize
    }

    /// Own bytes of this object, excluding its children (header and tail for a group).
    pub fn own_bytes(&self) -> Vec<u8> {
        match self {
            Node::Leaf(v) => v.clone(),
            Node::Group { head, tail, .. } => [head.as_slice(), tail.as_slice()].concat(),
        }
    }

    /// Strings from this object's own data (excluding children), in order.
    pub fn strings(&self) -> Vec<String> {
        let mut out = strings_in(self.own(), self.data_start());
        if let Node::Group { tail, .. } = self {
            out.extend(strings_in(tail, 0));
        } else {
            for s in crate::widgets::inspect::summary_strings(self) {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            if self.kind() == "Switch" {
                if let Ok(sw) = crate::widgets::switch::Switch::parse(self.class_data()) {
                    for list in [&sw.on_touch, &sw.on_release, &sw.while_pressed] {
                        for s in crate::widgets::action::panel_action_summary_strings(list) {
                            if !out.contains(&s) {
                                out.push(s);
                            }
                        }
                    }
                }
            }
        }
        if let Some(Ok(touch)) = crate::widgets::action::touch::TouchAnimation::from_node(self) {
            for s in touch.summary_strings() {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        out
    }

    /// Structured inspection of the widget if it belongs to a supported class (`Polyline`, `Polygon`,
    /// `Image`, `NativeList`, `TrendGraph`, `BarGraph`, `Meter`, `Arc`).
    pub fn inspect(&self) -> Option<crate::widgets::inspect::WidgetSummary> {
        crate::widgets::inspect::inspect_node(self)
    }

    /// Replaces any exact string `old` with `new` in the object's own data. Returns how many were changed.
    pub fn set_text(&mut self, old: &str, new: &str) -> Result<usize, String> {
        self.edit_strings(&|s| (s == old).then(|| new.to_owned()))
    }

    /// Replaces occurrences of `old` with `new` inside strings of the object's own data. Returns how many were changed.
    pub fn replace(&mut self, old: &str, new: &str) -> Result<usize, String> {
        if old.is_empty() {
            return Err("text to replace is empty".into());
        }
        self.edit_strings(&|s| s.contains(old).then(|| s.replace(old, new)))
    }

    fn edit_strings(&mut self, f: &dyn Fn(&str) -> Option<String>) -> Result<usize, String> {
        let mut n = 0;
        // Edit strings inside the animation extension per-entry so each animation's `u32 byte_len`
        // prefix is updated when string lengths change (avoiding extension corruption).
        if let Some(ext) = self.extension().map(|b| b.to_vec()) {
            if let Some((new_ext, ext_hits)) = edit_extension_strings(&ext, f)? {
                self.set_extension(&new_ext)?;
                n += ext_hits;
            }
        }
        let (_, class_start) = self.layout();
        n += edit_strings_in(self.own_mut(), class_start, f)?;
        if let Node::Group { tail, .. } = self {
            n += edit_strings_in(tail, 0, f)?;
        }
        Ok(n)
    }
}

/// Edits strings inside each animation block of an `AnimationMgrObject` extension, recalculating
/// each block's `u32 byte_len` header when strings change length.
fn edit_extension_strings(ext: &[u8], f: &dyn Fn(&str) -> Option<String>) -> Result<Option<(Vec<u8>, usize)>, String> {
    if rd_u32(ext, 0) != Some(3) {
        return Ok(None);
    }
    let mut pos = 4;
    let mut blocks: Vec<([u8; 16], Vec<u8>)> = Vec::new();
    let mut hits = 0;
    loop {
        let Some(len) = rd_u32(ext, pos).map(|v| v as usize) else {
            return Ok(None);
        };
        pos += 4;
        if len == 0 {
            if pos != ext.len() {
                return Ok(None);
            }
            break;
        }
        if pos + 16 + len > ext.len() {
            return Ok(None);
        }
        let guid: [u8; 16] = ext[pos..pos + 16].try_into().unwrap();
        let mut payload = ext[pos + 16..pos + 16 + len].to_vec();
        pos += 16 + len;
        hits += edit_strings_in(&mut payload, 0, f)?;
        blocks.push((guid, payload));
    }
    if hits == 0 {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(ext.len() + 32);
    out.extend_from_slice(&3u32.to_le_bytes());
    for (guid, payload) in blocks {
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&guid);
        out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    Ok(Some((out, hits)))
}

/// Reads a string starting at `i`: `(chars_start, end_offset, text, is_cstring)`.
/// Formats: `u32` byte length (including NUL) + UTF-16 + NUL, and MFC CString (`FF FE FF` + `u8` or `FF <u16>` char length + UTF-16).
fn string_at(v: &[u8], i: usize) -> Option<(usize, usize, String, bool)> {
    let printable = |u: u16| u >= 0x20 || u == 0x09 || u == 0x0A || u == 0x0D;
    if let Some(n) = rd_u32(v, i).map(|n| n as usize) {
        if (4..=0x4000).contains(&n) && n % 2 == 0 && i + 4 + n <= v.len() && u16_at(v, i + 4 + n - 2) == 0 {
            let units: Vec<u16> = v[i + 4..i + 2 + n].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if units.iter().all(|&u| printable(u)) {
                return Some((i + 4, i + 4 + n, String::from_utf16_lossy(&units), false));
            }
        }
    }
    if v.get(i..i + 3) == Some(&[0xFF, 0xFE, 0xFF]) {
        let b3 = *v.get(i + 3)?;
        let (hdr, n) = if b3 < 0xFF {
            (4usize, b3 as usize)
        } else {
            let lo = *v.get(i + 4)?;
            let hi = *v.get(i + 5)?;
            let n16 = u16::from_le_bytes([lo, hi]) as usize;
            if n16 == 0xFFFF {
                return None;
            }
            (6usize, n16)
        };
        if n > 0 && n <= 0x2000 && i + hdr + 2 * n <= v.len() {
            let units: Vec<u16> = v[i + hdr..i + hdr + 2 * n].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if units.iter().all(|&u| printable(u)) {
                return Some((i + hdr, i + hdr + 2 * n, String::from_utf16_lossy(&units), true));
            }
        }
    }
    None
}

pub fn strings_in(v: &[u8], from: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = from;
    while i + 4 <= v.len() {
        match string_at(v, i) {
            Some((_, end, s, _)) => {
                out.push(s);
                i = end;
            }
            None => i += 1,
        }
    }
    out
}

fn encode_string(s: &str, cstring: bool) -> Result<Vec<u8>, String> {
    let units = utf16(s);
    if cstring {
        let n = units.len() / 2;
        if n == 0 || n >= 0xFFFF {
            return Err(format!("string «{s}» must be between 1 and 65534 characters long"));
        }
        let mut out = vec![0xFF, 0xFE, 0xFF];
        if n < 0xFF {
            out.push(n as u8);
        } else {
            out.push(0xFF);
            out.extend_from_slice(&(n as u16).to_le_bytes());
        }
        out.extend_from_slice(&units);
        Ok(out)
    } else {
        let mut out = ((units.len() + 2) as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&units);
        out.extend_from_slice(&[0, 0]);
        Ok(out)
    }
}

pub fn edit_strings_in(v: &mut Vec<u8>, from: usize, f: &dyn Fn(&str) -> Option<String>) -> Result<usize, String> {
    let mut n = 0;
    let mut i = from;
    while i + 4 <= v.len() {
        match string_at(v, i) {
            Some((_, end, s, cstring)) => match f(&s) {
                Some(new) => {
                    let enc = encode_string(&new, cstring)?;
                    let len = enc.len();
                    v.splice(i..end, enc);
                    i += len;
                    n += 1;
                }
                None => i = end,
            },
            None => i += 1,
        }
    }
    Ok(n)
}

/// Contents of an object clipboard payload: anchor, top-level objects, and `DetachedTagSet`.
#[derive(Debug, Clone)]
pub struct Clip {
    pub anchor: (i32, i32),
    pub objects: Vec<Node>,
    pub tags: Vec<u8>,
}

/// Index path from the top level down to a target object.
pub type ObjPath = Vec<usize>;

impl Clip {
    /// Parses a clipboard compound file, a Toolchest part (8-byte prefix + compound file), or a raw
    /// `ObjectData` stream, verifying byte-for-byte round-trip fidelity.
    pub fn from_bytes(raw: &[u8]) -> Result<Clip, String> {
        Self::from_bytes_inner(raw, true)
    }

    /// Like [`Clip::from_bytes`], without re-serializing to verify round-trip fidelity (fast read path).
    pub fn from_bytes_fast(raw: &[u8]) -> Result<Clip, String> {
        Self::from_bytes_inner(raw, false)
    }

    fn from_bytes_inner(raw: &[u8], verify: bool) -> Result<Clip, String> {
        let raw = if raw.get(8..12) == Some(&CFB_MAGIC) { &raw[8..] } else { raw };
        if !raw.starts_with(&CFB_MAGIC) {
            return if verify { Self::parse(raw, EMPTY_TAGS.to_vec()) } else { Self::parse_fast(raw, EMPTY_TAGS.to_vec()) };
        }
        let mut c = cfb::CompoundFile::open(std::io::Cursor::new(raw)).map_err(|e| format!("not a valid compound file: {e}"))?;
        if c.is_stream("/ObjectData/WindowObject") {
            return Err(PANEL.into());
        }
        let mut od = Vec::new();
        c.open_stream("/ObjectData/ObjectData").map_err(|e| format!("missing ObjectData/ObjectData: {e}"))?.read_to_end(&mut od).map_err(|e| e.to_string())?;
        let mut tags = Vec::new();
        match c.open_stream("/DetachedTagSet") {
            Ok(mut s) => {
                s.read_to_end(&mut tags).map_err(|e| e.to_string())?;
            }
            Err(_) => tags = EMPTY_TAGS.to_vec(),
        }
        if verify { Self::parse(&od, tags) } else { Self::parse_fast(&od, tags) }
    }

    /// Parses the `ObjectData` stream without round-trip verification (faster for read-only inspection).
    pub fn parse_fast(b: &[u8], tags: Vec<u8>) -> Result<Clip, String> {
        let x = rd_u32(b, 0).ok_or("ObjectData too short")? as i32;
        let y = rd_u32(b, 4).ok_or("ObjectData too short")? as i32;
        if b.get(8 + 16) == Some(&2) {
            return Err(LEGACY.into());
        }
        let mut objects = Vec::new();
        let mut o = 8;
        while o < b.len() {
            let (node, list_end) = Node::parse(b, o, b.len(), 0).ok_or_else(|| format!("no valid object header at byte {o}"))?;
            let (base_end, _) = header(b, o).unwrap();
            // End boundary: the next valid header after the group tail or object payload.
            let from = list_end.unwrap_or(base_end);
            let next = (from..b.len().saturating_sub(16)).find(|&q| header(b, q).is_some()).unwrap_or(b.len());
            objects.push(node.complete(b, o, next, list_end));
            o = next;
        }
        Ok(Clip { anchor: (x, y), objects, tags })
    }

    /// Parses the `ObjectData` stream and verifies that re-serializing reproduces the exact bytes (write paths).
    pub fn parse(b: &[u8], tags: Vec<u8>) -> Result<Clip, String> {
        let clip = Self::parse_fast(b, tags)?;
        if clip.stream() != b {
            return Err("parsed objects do not reproduce the stream (unrecognized format)".into());
        }
        Ok(clip)
    }

    /// Serializes the `ObjectData` stream.
    pub fn stream(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.anchor.0.to_le_bytes());
        out.extend_from_slice(&self.anchor.1.to_le_bytes());
        for n in &self.objects {
            n.write(&mut out);
        }
        out
    }

    /// Builds a clipboard compound file (v3, matching what Vijeo creates via `StgCreateDocfileOnILockBytes`).
    pub fn to_cfb(&self) -> Result<Vec<u8>, String> {
        let cur = std::io::Cursor::new(Vec::new());
        let mut c = cfb::CompoundFile::create_with_version(cfb::Version::V3, cur).map_err(|e| e.to_string())?;
        c.create_storage("/ObjectData").map_err(|e| e.to_string())?;
        c.create_stream("/ObjectData/ObjectData").map_err(|e| e.to_string())?.write_all(&self.stream()).map_err(|e| e.to_string())?;
        c.create_stream("/DetachedTagSet").map_err(|e| e.to_string())?.write_all(&self.tags).map_err(|e| e.to_string())?;
        c.flush().map_err(|e| e.to_string())?;
        Ok(c.into_inner().into_inner())
    }

    /// Recomputes the anchor as the top-left corner of all objects (Vijeo checks that it falls within the panel).
    pub fn reanchor(&mut self) {
        if self.objects.is_empty() {
            return;
        }
        let x = self.objects.iter().map(|n| n.rect()[0]).min().unwrap();
        let y = self.objects.iter().map(|n| n.rect()[1]).min().unwrap();
        self.anchor = (x, y);
    }

    pub fn node(&self, path: &[usize]) -> &Node {
        let mut n = &self.objects[path[0]];
        for &i in &path[1..] {
            n = &n.children()[i].1;
        }
        n
    }

    pub fn node_mut(&mut self, path: &[usize]) -> &mut Node {
        let mut n = &mut self.objects[path[0]];
        for &i in &path[1..] {
            n = match n {
                Node::Group { children, .. } => &mut children[i].1,
                Node::Leaf(_) => unreachable!("path traverses a non-group object"),
            };
        }
        n
    }

    /// Lists all objects with their index path and name path (`Group/Object`).
    pub fn walk(&self) -> Vec<(ObjPath, String)> {
        fn go(n: &Node, idx: ObjPath, prefix: &str, out: &mut Vec<(ObjPath, String)>) {
            let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
            out.push((idx.clone(), path.clone()));
            for (i, (_, c)) in n.children().iter().enumerate() {
                let mut ci = idx.clone();
                ci.push(i);
                go(c, ci, &path, out);
            }
        }
        let mut out = Vec::new();
        for (i, n) in self.objects.iter().enumerate() {
            go(n, vec![i], "", &mut out);
        }
        out
    }

    /// Resolves an object by name path (`Group/Object`) or by a unique leaf name.
    pub fn resolve(&self, want: &str) -> Result<ObjPath, String> {
        let want = want.trim().trim_matches('/');
        let all = self.walk();
        let exact: Vec<&(ObjPath, String)> = all.iter().filter(|(_, p)| p == want).collect();
        if exact.len() == 1 {
            return Ok(exact[0].0.clone());
        }
        let by_name: Vec<&(ObjPath, String)> = if want.contains('/') { exact } else { all.iter().filter(|(_, p)| p.rsplit('/').next() == Some(want)).collect() };
        match by_name.len() {
            1 => Ok(by_name[0].0.clone()),
            0 => {
                let some: Vec<&str> = all.iter().take(40).map(|(_, p)| p.as_str()).collect();
                Err(format!("no object «{want}» in panel (available: {})", some.join(", ")))
            }
            _ => {
                let paths: Vec<&str> = by_name.iter().map(|(_, p)| p.as_str()).collect();
                Err(format!("«{want}» is ambiguous: specify the full path ({})", paths.join(", ")))
            }
        }
    }

    /// Refits all ancestor groups containing `path` to match their children.
    pub fn refit_ancestors(&mut self, path: &[usize]) -> Result<(), String> {
        for len in (1..path.len()).rev() {
            let n = self.node_mut(&path[..len]);
            // Only this level: children are already refitted.
            if let Node::Group { children, .. } = n {
                let mut u = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
                for (_, c) in children.iter() {
                    let r = c.rect();
                    u = [u[0].min(r[0]), u[1].min(r[1]), u[2].max(r[2]), u[3].max(r[3])];
                }
                n.set_rect(u)?;
            }
        }
        Ok(())
    }

    /// Removes the object at `path`. Refuses to leave an empty group.
    pub fn remove(&mut self, path: &[usize]) -> Result<Node, String> {
        if path.len() == 1 {
            return Ok(self.objects.remove(path[0]));
        }
        let parent = self.node_mut(&path[..path.len() - 1]);
        let Node::Group { children, .. } = parent else { unreachable!() };
        if children.len() == 1 {
            return Err(format!("it is the only object in group «{}»: delete the group instead", parent.name()));
        }
        let (_, n) = children.remove(*path.last().unwrap());
        self.refit_ancestors(&path[..path.len() - 1].iter().copied().chain([0]).collect::<Vec<_>>())?;
        Ok(n)
    }
}

/// Panel objects as stored in a `.vdz` (`…/PanelN/GraphicalObject` stream): a version byte, a
/// `u32 size | 16 bytes | object` list matching group children (terminated by `u32 0`), and a footer.
#[derive(Debug, Clone)]
pub struct PanelObjects {
    pub version: u8,
    pub objects: Vec<([u8; 16], Node)>,
    pub footer: Vec<u8>,
}

impl PanelObjects {
    /// Parses `GraphicalObject` without re-serializing for round-trip verification (faster for reads).
    pub fn parse_fast(b: &[u8]) -> Result<PanelObjects, String> {
        let version = *b.first().ok_or("empty GraphicalObject")?;
        let mut q = 1;
        let mut objects = Vec::new();
        loop {
            let size = rd_u32(b, q).ok_or_else(|| format!("truncated GraphicalObject at byte {q}"))? as usize;
            if size == 0 {
                q += 4;
                break;
            }
            let start = q + 4 + 16;
            let end = start.checked_add(size).filter(|&e| e <= b.len()).ok_or_else(|| format!("{size}-byte object extends past end of stream at byte {q}"))?;
            let junk: [u8; 16] = b[q + 4..start].try_into().unwrap();
            let (node, list_end) = Node::parse(b, start, end, 1).ok_or_else(|| format!("no valid object header at byte {start}"))?;
            objects.push((junk, node.complete(b, start, end, list_end)));
            q = end;
        }
        Ok(PanelObjects { version, objects, footer: b[q..].to_vec() })
    }

    /// Parses `GraphicalObject` and verifies that re-serializing reproduces the exact bytes (write paths).
    pub fn parse(b: &[u8]) -> Result<PanelObjects, String> {
        let p = Self::parse_fast(b)?;
        if p.stream() != b {
            return Err("parsed objects do not reproduce the panel stream (unrecognized format)".into());
        }
        Ok(p)
    }

    pub fn stream(&self) -> Vec<u8> {
        let mut out = vec![self.version];
        for (junk, n) in &self.objects {
            let bytes = n.bytes();
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(junk);
            out.extend_from_slice(&bytes);
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&self.footer);
        out
    }

    /// Lists all objects (including those inside groups) with their name path (`Group/Object`).
    pub fn walk(&self) -> Vec<(String, &Node)> {
        fn go<'a>(n: &'a Node, prefix: &str, out: &mut Vec<(String, &'a Node)>) {
            let path = if prefix.is_empty() { n.name() } else { format!("{prefix}/{}", n.name()) };
            out.push((path.clone(), n));
            for (_, c) in n.children() {
                go(c, &path, out);
            }
        }
        let mut out = Vec::new();
        for (_, n) in &self.objects {
            go(n, "", &mut out);
        }
        out
    }
}

/// Synthetic objects for tests (same binary layout as Vijeo's, with no Schneider data).
#[doc(hidden)]
pub mod tests_support {
    use super::*;

    const RECT: [u8; 16] = [0x91, 0x4a, 0xe6, 0x3b, 0x29, 0xd3, 0x53, 0x46, 0x98, 0x91, 0xaa, 0x4e, 0xe9, 0x74, 0x64, 0xc2];
    const TEXT: [u8; 16] = [0xcc, 0xb0, 0xd4, 0xcf, 0x8f, 0x67, 0x78, 0x4f, 0x98, 0x0c, 0x24, 0xc1, 0x4c, 0xbe, 0x68, 0xe1];
    const GROUP: [u8; 16] = [0x38, 0x78, 0x21, 0x3e, 0x27, 0xcb, 0xe0, 0x4a, 0x9c, 0xbc, 0xf7, 0xc1, 0xd1, 0x33, 0x64, 0x74];

    fn base(guid: [u8; 16], name: &str, r: [i16; 4]) -> Vec<u8> {
        let mut v = guid.to_vec();
        v.push(3);
        v.extend_from_slice(&0u32.to_le_bytes());
        for x in r {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v.extend_from_slice(&encode_string(name, false).unwrap());
        v.push(1);
        v.extend_from_slice(&3u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&END_MARK.to_le_bytes());
        v
    }

    fn text(name: &str, r: [i16; 4], s: &str) -> Vec<u8> {
        let mut v = base(TEXT, name, r);
        v.extend_from_slice(&11u32.to_le_bytes());
        v.extend_from_slice(&[0; 7]);
        v.extend_from_slice(&encode_string("Language1", false).unwrap());
        v.extend_from_slice(&encode_string(s, false).unwrap());
        v.extend_from_slice(&encode_string("TagDB.Carpeta.xVar", false).unwrap());
        v.extend_from_slice(&[0xFF, 0xFE, 0xFF, 3, b'a', 0, b'b', 0, b'c', 0]);
        v.extend_from_slice(&[0; 5]);
        v
    }

    fn rect(name: &str, r: [i16; 4]) -> Vec<u8> {
        let mut v = base(RECT, name, r);
        v.extend_from_slice(&2u32.to_le_bytes());
        v.extend_from_slice(&[0x9f, 0xa0, 0xa4, 0, 0, 0x95, 0x30, 0, 1, 2, 3]);
        v
    }

    fn group(name: &str, r: [i16; 4], children: &[Vec<u8>]) -> Vec<u8> {
        let mut v = base(GROUP, name, r);
        v.extend_from_slice(&9u32.to_le_bytes());
        for c in children {
            v.extend_from_slice(&(c.len() as u32).to_le_bytes());
            v.extend_from_slice(&[0xAB; 16]);
            v.extend_from_slice(c);
        }
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v
    }

    /// A group containing a Rectangle and a Text, plus a standalone Text.
    pub fn sample() -> Vec<u8> {
        let mut od = Vec::new();
        od.extend_from_slice(&5i32.to_le_bytes());
        od.extend_from_slice(&35i32.to_le_bytes());
        od.extend(group("Grupo01", [5, 35, 314, 181], &[rect("Rect03", [5, 42, 314, 181]), text("Text07", [12, 35, 120, 49], "Date and Time")]));
        od.extend(text("Suelto", [5, 200, 113, 214], "Hola\nmundo"));
        od
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::sample;
    use super::*;

    #[test]
    fn parses_and_roundtrips() {
        let od = sample();
        let c = Clip::parse(&od, EMPTY_TAGS.to_vec()).unwrap();
        assert_eq!(c.anchor, (5, 35));
        assert_eq!(c.objects.len(), 2);
        assert_eq!(c.objects[0].kind(), "Group");
        assert_eq!(c.objects[0].children().len(), 2);
        assert_eq!(c.objects[1].name(), "Suelto");
        assert_eq!(c.objects[1].rect(), [5, 200, 113, 214]);
        assert_eq!(c.stream(), od);
        let paths: Vec<String> = c.walk().into_iter().map(|(_, p)| p).collect();
        assert_eq!(paths, ["Grupo01", "Grupo01/Rect03", "Grupo01/Text07", "Suelto"]);
        assert_eq!(c.objects[1].strings(), ["Language1", "Hola\nmundo", "TagDB.Carpeta.xVar", "abc"]);
    }

    #[test]
    fn cfb_roundtrip() {
        let c = Clip::parse(&sample(), EMPTY_TAGS.to_vec()).unwrap();
        let bytes = c.to_cfb().unwrap();
        let back = Clip::from_bytes(&bytes).unwrap();
        assert_eq!(back.stream(), c.stream());
        assert_eq!(back.tags, EMPTY_TAGS);
        // Toolchest part: 8-byte prefix.
        let mut part = vec![2, 0, 0, 0, 0, 0, 1, 0];
        part.extend_from_slice(&bytes);
        assert_eq!(Clip::from_bytes(&part).unwrap().stream(), c.stream());
    }

    #[test]
    fn edits_keep_the_format() {
        let mut c = Clip::parse(&sample(), EMPTY_TAGS.to_vec()).unwrap();
        let p = c.resolve("Text07").unwrap();
        assert_eq!(p, vec![0, 1]);
        c.node_mut(&p).rename("Titulo largo").unwrap();
        assert_eq!(c.node_mut(&p).set_text("Date and Time", "Fecha y hora").unwrap(), 1);
        assert_eq!(c.node_mut(&p).replace("xVar", "xOtraVariable").unwrap(), 1);
        assert_eq!(c.node_mut(&p).replace("bc", "XYZ").unwrap(), 1, "also in CString");
        c.node_mut(&p).shift(0, -10).unwrap();
        c.refit_ancestors(&p).unwrap();
        // The group refits to its children: it now starts 10 px higher.
        assert_eq!(c.objects[0].rect(), [5, 25, 314, 181]);
        let s = c.stream();
        let back = Clip::parse(&s, EMPTY_TAGS.to_vec()).unwrap();
        let t = back.node(&back.resolve("Grupo01/Titulo largo").unwrap());
        assert_eq!(t.strings(), ["Language1", "Fecha y hora", "TagDB.Carpeta.xOtraVariable", "aXYZ"]);
        assert_eq!(t.rect(), [12, 25, 120, 39]);
        // Moving the group moves its children.
        let mut back = back;
        back.objects[0].shift(100, 0).unwrap();
        assert_eq!(back.objects[0].children()[0].1.rect(), [105, 42, 414, 181]);
    }

    #[test]
    fn resolve_and_remove() {
        let mut c = Clip::parse(&sample(), EMPTY_TAGS.to_vec()).unwrap();
        assert!(c.resolve("Nada").unwrap_err().contains("no object"));
        let p = c.resolve("Grupo01/Rect03").unwrap();
        c.remove(&p).unwrap();
        assert_eq!(c.objects[0].children().len(), 1);
        assert_eq!(c.objects[0].rect(), [12, 35, 120, 49]);
        let p = c.resolve("Text07").unwrap();
        assert!(c.remove(&p).unwrap_err().contains("only object"));
        c.remove(&[0]).unwrap();
        c.reanchor();
        assert_eq!(c.anchor, (5, 200));
        assert_eq!(Clip::parse(&c.stream(), EMPTY_TAGS.to_vec()).unwrap().objects.len(), 1);
    }

    #[test]
    fn new_leaf_extension_and_class_data() {
        let g = guid_bytes("{347CCED5-5E26-497A-A140-EA017D0272BA}").unwrap();
        assert_eq!(guid_str(&g), "{347CCED5-5E26-497A-A140-EA017D0272BA}");
        let mut n = Node::new_leaf(g, "Boton1", [10, 20, 80, 30], &EMPTY_EXTENSION, &[6, 0, 0, 0, 9]).unwrap();
        assert_eq!(n.kind(), "Switch");
        assert_eq!(n.name(), "Boton1");
        assert_eq!(n.rect(), [10, 20, 89, 49]);
        assert_eq!(n.extension(), Some(&EMPTY_EXTENSION[..]));
        assert_eq!(n.class_data(), &[6, 0, 0, 0, 9]);
        // Re-parses as a valid object inside a clipboard payload.
        let mut od = vec![0u8; 8];
        od.extend_from_slice(&n.bytes());
        let c = Clip::parse(&od, EMPTY_TAGS.to_vec()).unwrap();
        assert_eq!(c.objects[0], n);
        let ext = [3, 0, 0, 0, 4, 0, 0, 0, 1, 2, 3, 4];
        n.set_extension(&ext).unwrap();
        assert_eq!(n.extension(), Some(&ext[..]));
        assert_eq!(n.name(), "Boton1");
        n.set_class_data(&[6, 0, 0, 0, 1]).unwrap();
        assert_eq!(n.class_data(), &[6, 0, 0, 0, 1]);
        assert_eq!(n.extension(), Some(&ext[..]));
        assert!(n.set_extension(&[1, 0, 0, 0]).is_err());
        assert!(Node::new_leaf(g, "X", [0, 0, 0, 5], &EMPTY_EXTENSION, &[]).is_err());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Clip::parse(&[0; 40], EMPTY_TAGS.to_vec()).is_err());
        let mut c = Clip::parse(&sample(), EMPTY_TAGS.to_vec()).unwrap();
        assert!(c.objects[1].rename("").is_err());
        assert!(c.objects[1].set_rect([10, 10, 5, 20]).is_err());
        assert!(c.objects[1].shift(40000, 0).is_err());
    }

    #[test]
    fn fast_parsers_match_verified_parsers() {
        let od = sample();
        let verified = Clip::parse(&od, EMPTY_TAGS.to_vec()).unwrap();
        let fast = Clip::parse_fast(&od, EMPTY_TAGS.to_vec()).unwrap();
        assert_eq!(fast.anchor, verified.anchor);
        assert_eq!(fast.objects, verified.objects);
        assert_eq!(fast.tags, verified.tags);
        let cfb_bytes = verified.to_cfb().unwrap();
        let fast_cfb = Clip::from_bytes_fast(&cfb_bytes).unwrap();
        assert_eq!(fast_cfb.objects, verified.objects);

        // PanelObjects::parse_fast vs PanelObjects::parse
        let panel = PanelObjects {
            version: 2,
            objects: verified.objects.iter().map(|n| ([0xCD; 16], n.clone())).collect(),
            footer: vec![1, 2, 3, 4, 5, 6, 7, 8, 9],
        };
        let raw = panel.stream();
        let p_ver = PanelObjects::parse(&raw).unwrap();
        let p_fast = PanelObjects::parse_fast(&raw).unwrap();
        assert_eq!(p_fast.version, p_ver.version);
        assert_eq!(p_fast.objects, p_ver.objects);
        assert_eq!(p_fast.footer, p_ver.footer);
    }

    fn corpus_clip(name: &str) -> Option<Clip> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/clips")
            .join(name);
        if !path.exists() {
            return None;
        }
        Some(Clip::from_bytes(&std::fs::read(&path).unwrap()).unwrap())
    }

    fn collect_kind<'a>(nodes: &'a [Node], kind: &str, out: &mut Vec<&'a Node>) {
        for n in nodes {
            if n.kind() == kind {
                out.push(n);
            }
            for (_, c) in n.children() {
                collect_kind(std::slice::from_ref(c), kind, out);
            }
        }
    }

    #[test]
    fn polyline_and_polygon_shift_and_resize_roundtrip() {
        for file in ["DateAndTime.bin", "DR_DateAndTime.bin", "MB_DateAndTime.bin", "TC_smart.bin"] {
            let Some(mut clip) = corpus_clip(file) else { continue };
            let mut before_poly = Vec::new();
            let mut before_gon = Vec::new();
            {
                let mut pl = Vec::new();
                collect_kind(&clip.objects, "Polyline", &mut pl);
                for n in pl {
                    let p = crate::widgets::shapes::Polyline::parse(n.class_data()).unwrap();
                    assert_eq!(p.write(), n.class_data(), "{file} polyline byte roundtrip");
                    before_poly.push((n.rect(), p.points));
                }
                let mut pg = Vec::new();
                collect_kind(&clip.objects, "Polygon", &mut pg);
                for n in pg {
                    let p = crate::widgets::shapes::Polygon::parse(n.class_data()).unwrap();
                    assert_eq!(p.write(), n.class_data(), "{file} polygon byte roundtrip");
                    before_gon.push((n.rect(), p.points));
                }
            }
            assert!(!before_poly.is_empty(), "{file} should contain at least one Polyline");

            // Shift all top-level objects (including groups containing Polylines/Polygons).
            let (dx, dy) = (37, -11);
            for obj in &mut clip.objects {
                obj.shift(dx, dy).unwrap();
            }
            // Full stream round-trip after shifting.
            let shifted = Clip::parse(&clip.stream(), clip.tags.clone()).unwrap();

            let mut after_poly = Vec::new();
            collect_kind(&shifted.objects, "Polyline", &mut after_poly);
            assert_eq!(after_poly.len(), before_poly.len());
            for (n, (old_rect, old_pts)) in after_poly.iter().zip(&before_poly) {
                assert_eq!(n.rect(), [old_rect[0] + dx, old_rect[1] + dy, old_rect[2] + dx, old_rect[3] + dy]);
                let p = crate::widgets::shapes::Polyline::parse(n.class_data()).unwrap();
                let want: Vec<(f64, f64)> = old_pts.iter().map(|&(x, y)| (x + dx as f64, y + dy as f64)).collect();
                assert_eq!(p.points, want, "{file} polyline vertices must shift by ({dx},{dy})");
            }

            let mut after_gon = Vec::new();
            collect_kind(&shifted.objects, "Polygon", &mut after_gon);
            assert_eq!(after_gon.len(), before_gon.len());
            for (n, (old_rect, old_pts)) in after_gon.iter().zip(&before_gon) {
                assert_eq!(n.rect(), [old_rect[0] + dx, old_rect[1] + dy, old_rect[2] + dx, old_rect[3] + dy]);
                let p = crate::widgets::shapes::Polygon::parse(n.class_data()).unwrap();
                let want: Vec<(f64, f64)> = old_pts.iter().map(|&(x, y)| (x + dx as f64, y + dy as f64)).collect();
                assert_eq!(p.points, want, "{file} polygon vertices must shift by ({dx},{dy})");
            }

            // Resize a Polyline and a Polygon (proportional vertex scaling).
            let mut pl_node = after_poly[0].clone();
            let gon_opt = after_gon.first().map(|n| (*n).clone());

            // Shifting back by (-dx, -dy) must reproduce the exact original bytes.
            let mut back = shifted;
            for obj in &mut back.objects {
                obj.shift(-dx, -dy).unwrap();
            }
            let orig = corpus_clip(file).unwrap();
            assert_eq!(back.stream(), orig.stream(), "{file} shift(+dx,+dy) then shift(-dx,-dy) must be byte-exact");

            let r0 = pl_node.rect();
            let r1 = [r0[0] + 10, r0[1] + 20, r0[0] + 10 + (r0[2] - r0[0]) * 2, r0[1] + 20 + (r0[3] - r0[1]) * 2];
            let pts0 = crate::widgets::shapes::Polyline::parse(pl_node.class_data()).unwrap().points;
            pl_node.resize(r1).unwrap();
            let pts1 = crate::widgets::shapes::Polyline::parse(pl_node.class_data()).unwrap().points;
            for (&(x0, y0), &(x1, y1)) in pts0.iter().zip(&pts1) {
                let wx = r1[0] as f64 + (x0 - r0[0] as f64) * 2.0;
                let wy = r1[1] as f64 + (y0 - r0[1] as f64) * 2.0;
                assert!((x1 - wx).abs() < 1e-9 && (y1 - wy).abs() < 1e-9, "resize polyline vertex mismatch");
            }
            if let Some(mut gon_node) = gon_opt {
                let gr0 = gon_node.rect();
                let gr1 = [gr0[0] + 5, gr0[1] + 5, gr0[0] + 5 + (gr0[2] - gr0[0]) * 2, gr0[1] + 5 + (gr0[3] - gr0[1]) * 2];
                let gpts0 = crate::widgets::shapes::Polygon::parse(gon_node.class_data()).unwrap().points;
                gon_node.resize(gr1).unwrap();
                let gpts1 = crate::widgets::shapes::Polygon::parse(gon_node.class_data()).unwrap().points;
                for (&(x0, y0), &(x1, y1)) in gpts0.iter().zip(&gpts1) {
                    let wx = gr1[0] as f64 + (x0 - gr0[0] as f64) * 2.0;
                    let wy = gr1[1] as f64 + (y0 - gr0[1] as f64) * 2.0;
                    assert!((x1 - wx).abs() < 1e-9 && (y1 - wy).abs() < 1e-9, "resize polygon vertex mismatch");
                }
            }
        }
    }

    #[test]
    fn edit_strings_updates_animation_extension_length_prefix() {
        use crate::widgets::action::touch::{TouchAnimation, TouchOp, TouchRow, VERSION as TOUCH_VERSION};
        use crate::widgets::anim::{self, Extent};
        use crate::widgets::image::{Image, ImagePayload, GUID_IMAGE};
        use crate::widgets::shapes::Color;

        let img = Image {
            version: 15,
            original_path: "LAB3_icon.bmp".into(),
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
        let mut node =
            Node::new_leaf(guid_bytes(GUID_IMAGE).unwrap(), "ImgBtn", [0, 0, 40, 40], &EMPTY_EXTENSION, &img.write())
                .unwrap();

        let ta = TouchAnimation {
            version: TOUCH_VERSION,
            extent: Extent::DEFAULT,
            reverse: false,
            touch_buzzer: true,
            output_buzzer: true,
            enable_touch: true,
            f_select_version: 2,
            rows: vec![TouchRow {
                always_condition: 0,
                condition: None,
                op: TouchOp::Bit { op: 0, dest: anim::Expr::var("LAB3.Cmd", anim::Use::Cond) },
                internal_id: 1,
            }],
        };
        ta.set_on_node(&mut node).unwrap();

        // Replace with a LONGER string ("LAB3" -> "LAB100") so CString lengths grow inside the extension!
        let hits = node.replace("LAB3", "LAB100").unwrap();
        assert!(hits >= 2, "should edit strings in both extension and class_data, got {hits}");

        // Extension framing (u32 byte_len) must remain valid and TouchAnimation must parse cleanly.
        let ext = node.extension().unwrap();
        assert!(anim::parse_ext(ext).is_ok(), "extension must parse cleanly after length-changing replace");
        let ta_after = TouchAnimation::from_node(&node).unwrap().unwrap();
        match &ta_after.rows[0].op {
            TouchOp::Bit { dest, .. } => assert!(dest.raw.contains("LAB100"), "raw was {}", dest.raw),
            other => panic!("unexpected op: {other:?}"),
        }
        let img_after = Image::parse(node.class_data()).unwrap();
        assert_eq!(img_after.original_path, "LAB100_icon.bmp");
    }

    #[test]
    fn long_cstring_over_255_chars_roundtrips() {
        let long_s = format!("LAB3_{}", "A".repeat(300));
        let mut buf = encode_string(&long_s, true).unwrap();
        assert_eq!(&buf[..4], &[0xFF, 0xFE, 0xFF, 0xFF]);
        assert_eq!(strings_in(&buf, 0), vec![long_s.clone()]);
        let hits = edit_strings_in(&mut buf, 0, &|s| Some(s.replace("LAB3_", "LAB55_"))).unwrap();
        assert_eq!(hits, 1);
        assert_eq!(strings_in(&buf, 0), vec![format!("LAB55_{}", "A".repeat(300))]);
    }
}
