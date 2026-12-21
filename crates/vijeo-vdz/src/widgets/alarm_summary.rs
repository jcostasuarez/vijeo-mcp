//! Alarm summary viewer (`Alarm.dll`, version 34, XML `<AlarmSummary>`): active/historical alarm table
//! with 16 configurable columns, titles, per-state/severity colors, and alarm group link.
//!
//! Verified byte-for-byte against `docs/reference/vd-6.3/corpus/clips/Alarms.bin` (clipboard `save_flags = 9`)
//! and against real on-disk `.vdz` files (`save_flags = 0`: `Compact_Hardwired_M221.vdz`,
//! `Compact_Modbus SL_M221_Book.vdz`, and `MaterialWork_Drill_HW_M221.vdz`).
#![allow(dead_code)]

use std::collections::BTreeMap;

use super::bin::{Reader, Writer, R};
use super::hmi::{LanguageData, LanguageDataList, LanguageFont};
use super::shapes::Color;
use crate::objects::Node;

/// Class GUID for `AlarmSummary` (`Alarm.dll`).
pub const GUID_ALARM_SUMMARY: &str = "{86C17F2F-F0DF-4BC0-9DC0-68AB418587C3}";

/// Fixed number of columns serialized in `AlarmSummary` v34.
pub const COLUMN_COUNT: usize = 16;

/// Indices of the most commonly used columns in `AlarmSummary` v34 (verified against corpus XMLs).
pub mod col_idx {
    pub const STATE: usize = 0;
    pub const DATE: usize = 1;
    pub const MESSAGE: usize = 5;
    pub const TIME: usize = 12;
}

/// Frame or row separator border style (24 bytes: `Frame`, `RowSeparator`).
#[derive(Debug, Clone, PartialEq)]
pub struct BorderStyle {
    pub enabled: u32,
    pub line_color: Color,
    pub back_color: Color,
    pub line_style: u32,
    pub line_width: f64,
}

impl BorderStyle {
    fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self {
            enabled: r.u32()?,
            line_color: Color(r.u32()?),
            back_color: Color(r.u32()?),
            line_style: r.u32()?,
            line_width: r.f64()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.enabled);
        w.u32(self.line_color.0);
        w.u32(self.back_color.0);
        w.u32(self.line_style);
        w.f64(self.line_width);
    }
}

/// Reference to a text/font in `LangTable` (`string_id` + `save_flags`: `0` on disk, `9` on clipboard).
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmLabel {
    pub string_id: u32,
    pub save_flags: u32,
    pub texts: Option<LanguageDataList>,
}

impl AlarmLabel {
    fn parse(r: &mut Reader) -> R<Self> {
        let string_id = r.u32()?;
        let save_flags = r.u32()?;
        let texts = if save_flags == 9 { Some(LanguageDataList::parse(r)?) } else { None };
        Ok(Self { string_id, save_flags, texts })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.string_id);
        w.u32(self.save_flags);
        if let Some(t) = &self.texts {
            t.write(w);
        }
    }

    /// Creates a clipboard-format label (`save_flags = 9`) with text and an optional font.
    pub fn clipboard(text: &str, font: Option<LanguageFont>) -> Self {
        Self {
            string_id: 0,
            save_flags: 9,
            texts: Some(LanguageDataList {
                items: vec![LanguageData {
                    language: "Language1".into(),
                    text: text.to_owned(),
                    text_null: text.is_empty(),
                    base_font: LanguageFont::modern_8x13(),
                    font,
                    tail_a: 1,
                    tail_b: 0,
                }],
            }),
        }
    }
}

/// One column of `AlarmSummary` (version 7).
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmColumn {
    pub version: u32,
    pub visible: u32,
    pub width: u16,
    pub order: u16,
    pub title: Option<AlarmLabel>,
}

impl AlarmColumn {
    fn parse(r: &mut Reader) -> R<Self> {
        let version = r.u32()?;
        if version != 7 {
            return Err(format!("AlarmColumn: unsupported version {version} at {:#x}", r.p - 4));
        }
        let visible = r.u32()?;
        let width = r.u16()?;
        let order = r.u16()?;
        let title = if visible != 0 { Some(AlarmLabel::parse(r)?) } else { None };
        Ok(Self { version, visible, width, order, title })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.visible);
        w.u16(self.width);
        w.u16(self.order);
        if let Some(t) = &self.title {
            t.write(w);
        }
    }
}

/// Column title header (`<Columns ShowColumnTitle TitleTextColor TitleBackColor>`).
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnTitle {
    pub version: u32,
    pub show: u32,
    pub text_color: Color,
    pub back_color: Color,
    pub font: AlarmLabel,
}

impl ColumnTitle {
    fn parse(r: &mut Reader) -> R<Self> {
        let version = r.u32()?;
        if version != 7 {
            return Err(format!("AlarmSummary ColumnTitle: unsupported version {version} at {:#x}", r.p - 4));
        }
        Ok(Self {
            version,
            show: r.u32()?,
            text_color: Color(r.u32()?),
            back_color: Color(r.u32()?),
            font: AlarmLabel::parse(r)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u32(self.show);
        w.u32(self.text_color.0);
        w.u32(self.back_color.0);
        self.font.write(w);
    }
}

/// Background color and blink for an alarm state (Active, ACK, RTN, UNACK; 10 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlarmStateColor {
    pub enabled: u32,
    pub back_color: Color,
    pub blink: u16,
}

impl AlarmStateColor {
    fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self { enabled: r.u32()?, back_color: Color(r.u32()?), blink: r.u16()? })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.enabled);
        w.u32(self.back_color.0);
        w.u16(self.blink);
    }
}

/// Per-severity color entry (`<Colors SeverityValue="...">`, 88 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeverityEntry {
    pub severity: u32,
    pub body: [u8; 84],
}

impl SeverityEntry {
    fn parse(r: &mut Reader) -> R<Self> {
        let severity = r.u32()?;
        let body: [u8; 84] = r.bytes(84)?.try_into().unwrap();
        Ok(Self { severity, body })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.severity);
        w.bytes(&self.body);
    }

    pub fn default_entry(severity: u32) -> Self {
        let mut body = [0u8; 84];
        body[0] = 1; // active_back_enabled
        body[20..24].copy_from_slice(&0x0001_01FFu32.to_le_bytes()); // active back red
        body[24..28].copy_from_slice(&0x0001_FFFFu32.to_le_bytes()); // ack
        body[28..32].copy_from_slice(&0x0001_FF01u32.to_le_bytes()); // rtn
        body[32..36].copy_from_slice(&0x0001_FF01u32.to_le_bytes()); // unack green
        body[68] = 1;
        body[72] = 1;
        body[76] = 1;
        body[80] = 1;
        Self { severity, body }
    }
}

/// Custom button entry stored in `AlarmSummary` v34 (e.g. Ack, AckAll, Up, Down, PageUp, PageDown
/// with custom bitmap and switch style).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmButton {
    /// Button action/type code (e.g. `0x34`, `0x32`, `0x2a`..`0x2d`).
    pub button_type: u16,
    pub flag: u32,
    pub image_id: String,
    pub resource_id: u32,
    pub style_name: String,
}

impl AlarmButton {
    fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self {
            button_type: r.u16()?,
            flag: r.u32()?,
            image_id: r.bstr()?,
            resource_id: r.u32()?,
            style_name: r.bstr()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u16(self.button_type);
        w.u32(self.flag);
        w.bstr(&self.image_id);
        w.u32(self.resource_id);
        w.bstr(&self.style_name);
    }
}

/// Class data for an `AlarmSummary` (`Alarm.dll`, version 34).
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmSummary {
    pub version: u32,
    /// Preserved v34 header word. It can be 2 for all three lists.
    pub header_word: u32,
    pub summary_type: u16,
    /// Designer exports Active, History and Log for 0, 1 and 2 at byte 10.
    pub alarm_list: u32,
    /// `0` = no buttons, `1` = small buttons (`Small`).
    pub show_buttons: u16,
    pub reserved1: u16,
    pub reserved2: u32,
    /// `0` = SingleLine, `1` = DoubleLine.
    pub display_mode: u32,
    pub scroll_or_cursor: u32,
    pub reserved3: u32,
    /// Date format (`4` = `yy/mm/dd`, `7` = `dd/mm/yy`).
    pub date_format: u32,
    pub reserved4: [u8; 32],
    pub grid_color: Color,
    /// Alarm area background color (`BackColor`).
    pub back_color: Color,
    pub frame: BorderStyle,
    pub row_separator: BorderStyle,
    pub direct_selection: u32,
    /// On disk this is the AlarmUnit NameServer ID, not the TagDatabase ID.
    /// Keep the historical field name for callers and the clipboard representation.
    pub layout_flags: u32,
    /// The 16 columns of the viewer.
    pub columns: Vec<AlarmColumn>,
    pub column_title: ColumnTitle,
    pub reserved5: u32,
    pub message_font: AlarmLabel,
    pub reserved6: u16,
    /// State color flags (`1` in Hardwired/Drill, `3` in Modbus).
    pub state_color_flags: u16,
    pub active_color: AlarmStateColor,
    pub ack_color: AlarmStateColor,
    pub rtn_color: AlarmStateColor,
    pub unack_color: AlarmStateColor,
    /// Group name in clipboard copies (`save_flags == 9`).
    pub clip_alarm_group: Option<String>,
    /// 10-byte footer header (`u32(4), u32(0), u16(button_size)`).
    pub footer_head: [u8; 10],
    /// Four custom button lists (`4 × (u32 count, count × AlarmButton)`).
    pub button_groups: [Vec<AlarmButton>; 4],
    pub use_severity_colors: u32,
    pub severity_mode: u16,
    pub severities: Vec<SeverityEntry>,
    pub group_flag: u8,
    /// `true` if `alarm_group_name` was serialized as a null BSTR (`00 00 00 00`) rather than empty (`02 00 00 00 00 00`).
    pub alarm_group_null: bool,
    /// Alarm group name (`AlarmGroup="AlarmGroup1"`).
    pub alarm_group_name: String,
    pub tail: [u8; 5],
}

impl AlarmSummary {
    pub fn parse(b: &[u8]) -> R<Self> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 34 {
            return Err(format!("AlarmSummary: unsupported version {version} (expected 34)"));
        }
        let header_word = r.u32()?;
        let summary_type = r.u16()?;
        let alarm_list = r.u32()?;
        let show_buttons = r.u16()?;
        let reserved1 = r.u16()?;
        let reserved2 = r.u32()?;
        let display_mode = r.u32()?;
        let scroll_or_cursor = r.u32()?;
        let reserved3 = r.u32()?;
        let date_format = r.u32()?;
        let reserved4: [u8; 32] = r.bytes(32)?.try_into().unwrap();
        let grid_color = Color(r.u32()?);
        let back_color = Color(r.u32()?);
        let frame = BorderStyle::parse(&mut r)?;
        let row_separator = BorderStyle::parse(&mut r)?;
        let direct_selection = r.u32()?;
        let layout_flags = r.u32()?;
        let mut columns = Vec::with_capacity(COLUMN_COUNT);
        for _ in 0..COLUMN_COUNT {
            columns.push(AlarmColumn::parse(&mut r)?);
        }
        let column_title = ColumnTitle::parse(&mut r)?;
        let (reserved5, message_font) = if column_title.font.save_flags == 9 {
            let mf_sf = r.u32()?;
            let texts = if mf_sf == 9 { Some(LanguageDataList::parse(&mut r)?) } else { None };
            let res5 = r.u32()?;
            (res5, AlarmLabel { string_id: 0, save_flags: mf_sf, texts })
        } else {
            let res5 = r.u32()?;
            let mf = AlarmLabel::parse(&mut r)?;
            (res5, mf)
        };
        let reserved6 = r.u16()?;
        let state_color_flags = r.u16()?;
        let active_color = AlarmStateColor::parse(&mut r)?;
        let ack_color = AlarmStateColor::parse(&mut r)?;
        let rtn_color = AlarmStateColor::parse(&mut r)?;
        let unack_color = AlarmStateColor::parse(&mut r)?;
        let clip_alarm_group = if message_font.save_flags == 9 { Some(r.bstr()?) } else { None };
        let footer_head: [u8; 10] = r.bytes(10)?.try_into().unwrap();
        let mut button_groups: [Vec<AlarmButton>; 4] = Default::default();
        for group in &mut button_groups {
            let btn_at = r.p;
            let btn_count = r.u32()? as usize;
            if btn_count > 64 {
                return Err(format!("AlarmSummary: too many buttons ({btn_count}) at {btn_at:#x}"));
            }
            group.reserve(btn_count);
            for _ in 0..btn_count {
                group.push(AlarmButton::parse(&mut r)?);
            }
        }
        let use_severity_colors = r.u32()?;
        let severity_mode = r.u16()?;
        let sev_count = r.u16()? as usize;
        if sev_count > 64 {
            return Err(format!("AlarmSummary: too many severities ({sev_count}) at {:#x}", r.p - 2));
        }
        let mut severities = Vec::with_capacity(sev_count);
        for _ in 0..sev_count {
            severities.push(SeverityEntry::parse(&mut r)?);
        }
        let group_flag = r.u8()?;
        let alarm_group_null = r.b.get(r.p..r.p + 4) == Some(&[0u8, 0, 0, 0][..]);
        let alarm_group_name = r.bstr()?;
        let tail: [u8; 5] = r.bytes(5)?.try_into().unwrap();
        if r.left() != 0 {
            return Err(format!("AlarmSummary: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Self {
            version,
            alarm_list,
            summary_type,
            header_word,
            show_buttons,
            reserved1,
            reserved2,
            display_mode,
            scroll_or_cursor,
            reserved3,
            date_format,
            reserved4,
            grid_color,
            back_color,
            frame,
            row_separator,
            direct_selection,
            layout_flags,
            columns,
            column_title,
            reserved5,
            message_font,
            reserved6,
            state_color_flags,
            active_color,
            ack_color,
            rtn_color,
            unack_color,
            clip_alarm_group,
            footer_head,
            button_groups,
            use_severity_colors,
            severity_mode,
            severities,
            group_flag,
            alarm_group_null,
            alarm_group_name,
            tail,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.header_word);
        w.u16(self.summary_type);
        w.u32(self.alarm_list);
        w.u16(self.show_buttons);
        w.u16(self.reserved1);
        w.u32(self.reserved2);
        w.u32(self.display_mode);
        w.u32(self.scroll_or_cursor);
        w.u32(self.reserved3);
        w.u32(self.date_format);
        w.bytes(&self.reserved4);
        w.u32(self.grid_color.0);
        w.u32(self.back_color.0);
        self.frame.write(&mut w);
        self.row_separator.write(&mut w);
        w.u32(self.direct_selection);
        w.u32(self.layout_flags);
        for c in &self.columns {
            c.write(&mut w);
        }
        self.column_title.write(&mut w);
        if self.column_title.font.save_flags == 9 {
            w.u32(self.message_font.save_flags);
            if let Some(t) = &self.message_font.texts {
                t.write(&mut w);
            }
            w.u32(self.reserved5);
        } else {
            w.u32(self.reserved5);
            self.message_font.write(&mut w);
        }
        w.u16(self.reserved6);
        w.u16(self.state_color_flags);
        self.active_color.write(&mut w);
        self.ack_color.write(&mut w);
        self.rtn_color.write(&mut w);
        self.unack_color.write(&mut w);
        if let Some(g) = &self.clip_alarm_group {
            w.bstr(g);
        }
        w.bytes(&self.footer_head);
        for group in &self.button_groups {
            w.u32(group.len() as u32);
            for b in group {
                b.write(&mut w);
            }
        }
        w.u32(self.use_severity_colors);
        w.u16(self.severity_mode);
        w.u16(self.severities.len() as u16);
        for s in &self.severities {
            s.write(&mut w);
        }
        w.u8(self.group_flag);
        if self.alarm_group_null && self.alarm_group_name.is_empty() {
            w.u32(0);
        } else {
            w.bstr(&self.alarm_group_name);
        }
        w.bytes(&self.tail);
        w.o
    }

    /// Builds a Vijeo 6.3 default `AlarmSummary` v34 in clipboard format (`save_flags = 9`).
    pub fn default_alarm_summary(alarm_group: &str, font: LanguageFont) -> Self {
        let mut columns = Vec::with_capacity(COLUMN_COUNT);
        let default_widths: [(u16, u16); COLUMN_COUNT] = [
            (55, 4),   // 0: State
            (100, 2),  // 1: Date
            (100, 6),  // 2
            (100, 7),  // 3
            (100, 8),  // 4
            (200, 1),  // 5: Message
            (100, 0xD8F1),
            (100, 9),
            (100, 10),
            (100, 11),
            (100, 12),
            (100, 13),
            (80, 3),   // 12: Time
            (130, 14),
            (100, 15),
            (100, 16),
        ];
        for (i, &(w, ord)) in default_widths.iter().enumerate() {
            let title = match i {
                col_idx::STATE => Some(AlarmLabel::clipboard("State", None)),
                col_idx::DATE => Some(AlarmLabel::clipboard("Date", None)),
                col_idx::MESSAGE => Some(AlarmLabel::clipboard("Message", None)),
                col_idx::TIME => Some(AlarmLabel::clipboard("Time", None)),
                _ => None,
            };
            columns.push(AlarmColumn {
                version: 7,
                visible: u32::from(title.is_some()),
                width: w,
                order: ord,
                title,
            });
        }

        let mut footer_head = [0u8; 10];
        footer_head[0..4].copy_from_slice(&4u32.to_le_bytes());
        footer_head[8..10].copy_from_slice(&40u16.to_le_bytes());

        Self {
            version: 34,
            header_word: 2,
            summary_type: 0,
            alarm_list: 0,
            show_buttons: 1,
            reserved1: 0,
            reserved2: 0,
            display_mode: 0,
            scroll_or_cursor: 0,
            reserved3: 0,
            date_format: 7,
            reserved4: [0u8; 32],
            grid_color: Color(0x0080_8080),
            back_color: Color::WHITE,
            frame: BorderStyle {
                enabled: 1,
                line_color: Color::WHITE,
                back_color: Color::BLACK,
                line_style: 0,
                line_width: 1.0,
            },
            row_separator: BorderStyle {
                enabled: 1,
                line_color: Color::WHITE,
                back_color: Color::BLACK,
                line_style: 0,
                line_width: 1.0,
            },
            direct_selection: 1,
            layout_flags: 0x0000_01B1,
            columns,
            column_title: ColumnTitle {
                version: 7,
                show: 1,
                text_color: Color::WHITE,
                back_color: Color::BLACK,
                font: AlarmLabel::clipboard("", Some(font.clone())),
            },
            reserved5: 0,
            message_font: AlarmLabel::clipboard("", Some(font)),
            reserved6: 0,
            state_color_flags: 3,
            active_color: AlarmStateColor { enabled: 1, back_color: Color(0x00C0_C0C0), blink: 0 },
            ack_color: AlarmStateColor { enabled: 1, back_color: Color(0x00C0_C0C0), blink: 0 },
            rtn_color: AlarmStateColor { enabled: 0, back_color: Color(0x00C0_C0C0), blink: 0 },
            unack_color: AlarmStateColor { enabled: 1, back_color: Color(0x0001_FF01), blink: 0 },
            clip_alarm_group: Some(alarm_group.to_owned()),
            footer_head,
            button_groups: Default::default(),
            use_severity_colors: 0,
            severity_mode: 2,
            severities: vec![SeverityEntry::default_entry(1)],
            group_flag: 0,
            alarm_group_null: false,
            alarm_group_name: alarm_group.to_owned(),
            tail: [0u8; 5],
        }
    }

    /// Updates the bound alarm group name (and clipboard mirror if present).
    pub fn group_name_id(&self) -> u32 {
        self.layout_flags
    }

    /// Bind both fields. VD 6.3.1 can accept an obsolete string when the numeric
    /// link resolves, or an unknown numeric link when the string resolves.
    pub(crate) fn bind_group(&mut self, groups: &[(u32, String)]) -> R<()> {
        let (id, name) = super::smartobj::resolve_alarm_group_id(groups, &self.alarm_group_name)?;
        self.layout_flags = id;
        self.set_alarm_group(&name);
        Ok(())
    }

    /// Updates the text only. Disk writers must also bind the target's NameServer ID.
    pub fn set_alarm_group(&mut self, name: &str) {
        self.alarm_group_name = name.to_owned();
        if self.clip_alarm_group.is_some() {
            self.clip_alarm_group = Some(name.to_owned());
        }
    }

    /// Human-readable alarm list kind (`Active`, `History`, `Log`, or Other).
    pub fn alarm_list_kind(&self) -> &'static str {
        match self.alarm_list {
            0 => "Active",
            1 => "History",
            2 => "Log",
            _ => "Other",
        }
    }

    /// All `AlarmLabel`s in the object (visible column titles, title font, and message font).
    pub fn labels_mut(&mut self) -> Vec<&mut AlarmLabel> {
        let mut out = Vec::new();
        for c in &mut self.columns {
            if let Some(t) = &mut c.title {
                out.push(t);
            }
        }
        out.push(&mut self.column_title.font);
        out.push(&mut self.message_font);
        out
    }

    /// All on-disk `string_id`s (`save_flags == 0`) in this `AlarmSummary`.
    pub fn disk_string_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        let mut push = |l: &AlarmLabel| {
            if l.texts.is_none() && l.string_id != u32::MAX && !ids.contains(&l.string_id) {
                ids.push(l.string_id);
            }
        };
        for c in &self.columns {
            if let Some(t) = &c.title {
                push(t);
            }
        }
        push(&self.column_title.font);
        push(&self.message_font);
        ids
    }
}

fn parse_bool_val(key: &str, v: &str) -> R<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "si" | "sí" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!("'{key}' expects a boolean (true/false), got '{v}'")),
    }
}

/// Updates properties on an `AlarmSummary` node (`alarm_group`/`alarmGroup`, `show_buttons`,
/// `show_column_titles`, `double_line`). `resolve_group` validates and canonicalizes an alarm
/// group name (e.g. against `TagDb::alarm_groups()` offline, or identity on clipboard).
pub fn set_alarm_summary_properties(
    node: &mut Node,
    props: &BTreeMap<String, String>,
    resolve_group: impl Fn(&str) -> R<String>,
) -> R<Vec<String>> {
    if node.kind() != "AlarmSummary" {
        return Err(format!("'{}' is a {}, not an AlarmSummary", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut a = AlarmSummary::parse(node.class_data())?;
    let mut changes = Vec::new();
    for (key, value) in props {
        let v = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "alarm_group" | "alarmgroup" | "group" => {
                if v.is_empty() {
                    return Err("alarm_group cannot be empty".into());
                }
                let canonical = resolve_group(v)?;
                a.set_alarm_group(&canonical);
                changes.push(format!("alarm_group = {canonical}"));
            }
            "column_widths" => {
                // Use Designer's one-based display order, not the internal column index.
                let mut visible: Vec<_> = a.columns.iter_mut().filter(|c| c.visible != 0).collect();
                visible.sort_by_key(|c| c.order);
                let widths = v.split(',').map(|w| w.trim().parse::<u16>()).collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "column_widths expects comma-separated pixel widths")?;
                if widths.len() != visible.len() || widths.contains(&0)
                    || visible.iter().enumerate().any(|(i, c)| usize::from(c.order) != i + 1)
                {
                    return Err("column_widths requires one positive width per visible column in contiguous display order".into());
                }
                for (col, width) in visible.into_iter().zip(widths) {
                    col.width = width;
                }
                changes.push(format!("column_widths = {v}"));
            }
            "show_buttons" | "showbuttons" => {
                let on = parse_bool_val(key, v)?;
                a.show_buttons = u16::from(on);
                changes.push(format!("show_buttons = {on}"));
            }
            "show_column_titles" | "showcolumntitles" => {
                let on = parse_bool_val(key, v)?;
                a.column_title.show = u32::from(on);
                changes.push(format!("show_column_titles = {on}"));
            }
            "double_line" | "doubleline" => {
                let on = parse_bool_val(key, v)?;
                a.display_mode = u32::from(on);
                changes.push(format!("double_line = {on}"));
            }
            _ => {
                return Err(format!(
                    "AlarmSummary '{}' does not support property '{key}' (supported: alarm_group, column_widths, show_buttons, show_column_titles, double_line)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&a.write())?;
    Ok(changes)
}

/// Replaces `old` with `new` inside an `AlarmSummary` node's bound alarm group name, validating
/// the resulting name via `resolve_group`. Returns `1` if updated, `0` otherwise.
pub fn replace_alarm_group(
    node: &mut Node,
    old: &str,
    new: &str,
    resolve_group: impl Fn(&str) -> R<String>,
) -> R<usize> {
    if old.is_empty() || node.kind() != "AlarmSummary" {
        return Ok(0);
    }
    let Ok(mut a) = AlarmSummary::parse(node.class_data()) else {
        return Ok(0);
    };
    if !a.alarm_group_name.contains(old) {
        return Ok(0);
    }
    let next = a.alarm_group_name.replace(old, new);
    let canonical = resolve_group(&next)?;
    a.set_alarm_group(&canonical);
    node.set_class_data(&a.write())?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::{guid_bytes, EMPTY_EXTENSION};

    #[test]
    fn disk_binding_uses_the_target_name_id_and_updates_both_fields() {
        let groups = [(50, "Group1".into()), (723, "Group2".into())];
        let mut a = AlarmSummary::default_alarm_summary("group2", LanguageFont::modern_8x13());
        a.bind_group(&groups).unwrap();
        assert_eq!(a.group_name_id(), 723);
        assert_eq!(&a.write()[130..134], &723u32.to_le_bytes());
        assert_eq!(a.alarm_group_name, "Group2");
        a.set_alarm_group("Group1");
        a.bind_group(&groups).unwrap();
        assert_eq!(a.group_name_id(), 50);
        a.set_alarm_group("Missing");
        assert!(a.bind_group(&groups).is_err());
    }

    #[test]
    fn roundtrips_built_alarm_summary() {
        let a = AlarmSummary::default_alarm_summary("AlarmGroup1", LanguageFont::modern_8x13());
        let raw = a.write();
        let back = AlarmSummary::parse(&raw).unwrap();
        assert_eq!(back, a);
        assert_eq!(back.write(), raw);
        assert_eq!(back.alarm_group_name, "AlarmGroup1");
        assert_eq!(back.columns.iter().filter(|c| c.visible != 0).count(), 4);
    }

    #[test]
    fn alarm_list_is_independent_of_header_and_column_widths() {
        let mut raw = AlarmSummary::default_alarm_summary("Group", LanguageFont::modern_8x13()).write();
        for (code, expected) in [(0, "Active"), (1, "History"), (2, "Log"), (3, "Other")] {
            raw[10] = code;
            let a = AlarmSummary::parse(&raw).unwrap();
            assert_eq!(a.alarm_list_kind(), expected);
            assert_eq!(a.write(), raw);
        }
        raw[10] = 2;
        let mut node = Node::new_leaf(guid_bytes(GUID_ALARM_SUMMARY).unwrap(), "List", [0, 0, 320, 176], &EMPTY_EXTENSION, &raw).unwrap();
        for bad in ["0,40,52,60", "20,40", "20,40,52,70000"] {
            let props = [("column_widths".into(), bad.into())].into();
            assert!(set_alarm_summary_properties(&mut node, &props, |_| unreachable!()).is_err());
            assert_eq!(node.class_data(), raw);
        }
        let props = [("column_widths".into(), "200,60,55,50".into())].into();
        set_alarm_summary_properties(&mut node, &props, |_| unreachable!()).unwrap();
        let mut expected = AlarmSummary::parse(&raw).unwrap();
        for (index, width) in [(5, 200), (1, 60), (12, 55), (0, 50)] {
            expected.columns[index].width = width;
        }
        assert_eq!(node.class_data(), expected.write());
    }

    #[test]
    fn edits_alarm_summary_group_via_properties_and_replace() {
        let a = AlarmSummary::default_alarm_summary("Alarmas_LAB3", LanguageFont::modern_8x13());
        let mut node = Node::new_leaf(
            guid_bytes(GUID_ALARM_SUMMARY).unwrap(),
            "Resumen01",
            [0, 0, 400, 200],
            &EMPTY_EXTENSION,
            &a.write(),
        )
        .unwrap();
        let resolve = |name: &str| -> R<String> {
            match name.to_ascii_lowercase().as_str() {
                "alarmas_lab3" => Ok("Alarmas_LAB3".into()),
                "alarmas_lab5" => Ok("Alarmas_LAB5".into()),
                _ => Err(format!("unknown alarm group '{name}'")),
            }
        };
        let props: BTreeMap<String, String> = [("alarmGroup".into(), "alarmas_lab5".into())].into();
        let ch = set_alarm_summary_properties(&mut node, &props, resolve).unwrap();
        assert_eq!(ch, vec!["alarm_group = Alarmas_LAB5"]);
        let back = AlarmSummary::parse(node.class_data()).unwrap();
        assert_eq!(back.alarm_group_name, "Alarmas_LAB5");
        assert_eq!(back.clip_alarm_group.as_deref(), Some("Alarmas_LAB5"));
        assert_eq!(back.write(), node.class_data());

        assert_eq!(replace_alarm_group(&mut node, "LAB5", "LAB3", resolve).unwrap(), 1);
        let back2 = AlarmSummary::parse(node.class_data()).unwrap();
        assert_eq!(back2.alarm_group_name, "Alarmas_LAB3");
        assert_eq!(back2.clip_alarm_group.as_deref(), Some("Alarmas_LAB3"));

        // Invalid group is rejected cleanly.
        let bad: BTreeMap<String, String> = [("alarm_group".into(), "NoSuchGroup".into())].into();
        assert!(set_alarm_summary_properties(&mut node, &bad, resolve).is_err());
    }

    #[test]
    fn roundtrips_real_sample_site_alarm_summaries_with_custom_buttons() {
        let p = std::path::Path::new(r"tests/fixtures/SAMPLE_LAB3_B.vdz");
        if !p.is_file() {
            return;
        }
        let mut cfb = crate::swx::open_vdz(p).unwrap();
        let all = crate::screens::list_screens(&mut cfb, 0, false);
        let mut found = 0;
        for scr in all {
            let Some(go) = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)) else { continue };
            let Ok(po) = crate::objects::PanelObjects::parse_fast(&go) else { continue };
            for (_, n) in &po.objects {
                if n.kind() == "AlarmSummary" {
                    let mut parsed = AlarmSummary::parse(n.class_data())
                        .unwrap_or_else(|e| panic!("{} {}: {e}", scr.name, n.name()));
                    assert_eq!(parsed.write(), n.class_data(), "{} {} byte-exact roundtrip", scr.name, n.name());
                    let total_btns: usize = parsed.button_groups.iter().map(Vec::len).sum();
                    assert_eq!(total_btns, 6, "{} {} custom buttons", scr.name, n.name());
                    assert!(
                        parsed.alarm_group_name == "Alarmas_LAB1" || parsed.alarm_group_name == "Alarmas_LAB3",
                        "unexpected group {}",
                        parsed.alarm_group_name
                    );
                    // Verify mutating alarm_group_name roundtrips cleanly.
                    parsed.set_alarm_group("Alarmas_LAB5");
                    let back = AlarmSummary::parse(&parsed.write()).unwrap();
                    assert_eq!(back.alarm_group_name, "Alarmas_LAB5");
                    found += 1;
                }
            }
        }
        assert_eq!(found, 6);
    }

    #[test]
    fn roundtrips_real_corpus_clipboard_and_vdz_samples() {
        // 1. Clipboard sample (`save_flags = 9`) in `Alarms.bin`.
        let clip_path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\clips\Alarms.bin"));
        if clip_path.is_file() {
            let clip = crate::objects::Clip::from_bytes(&std::fs::read(clip_path).unwrap()).unwrap();
            let node = clip.objects.iter().find(|n| n.kind() == "AlarmSummary").expect("AlarmSummary in Alarms.bin");
            let parsed = AlarmSummary::parse(node.class_data()).unwrap();
            assert_eq!(parsed.write(), node.class_data(), "Alarms.bin byte-exact roundtrip");
            assert_eq!(parsed.alarm_group_name, "AlarmGroup1");
            assert_eq!(parsed.clip_alarm_group.as_deref(), Some("AlarmGroup1"));
            assert_eq!(parsed.state_color_flags, 1);
            assert_eq!(parsed.severities.len(), 2);
        }

        // 2. On-disk samples (`save_flags = 0`) in Schneider example VDZs.
        let examples = [
            (r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Hardwired_M221.vdz", "AlarmGroup1", 1u16),
            (r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\Compact_Modbus SL_M221_Book.vdz", "AlarmCategory1", 3u16),
            (r"C:\Program Files (x86)\Schneider Electric\EcoStruxure Machine Expert - Basic\Examples\MaterialWork_Drill_HW_M221.vdz", "AlarmGroup1", 1u16),
        ];
        for (path_s, want_group, want_flags) in examples {
            let p = std::path::Path::new(path_s);
            if !p.is_file() {
                continue;
            }
            let mut cfb = crate::swx::open_vdz(p).unwrap();
            let all = crate::screens::list_screens(&mut cfb, 0, false);
            let mut found = 0;
            for scr in all {
                let Some(go) = crate::swx::stream(&mut cfb, &format!("{}/GraphicalObject", scr.dir)) else { continue };
                let Ok(po) = crate::objects::PanelObjects::parse(&go) else { continue };
                for (_, n) in &po.objects {
                    if n.kind() == "AlarmSummary" {
                        let parsed = AlarmSummary::parse(n.class_data()).unwrap();
                        assert_eq!(parsed.write(), n.class_data(), "{path_s} byte-exact roundtrip");
                        assert_eq!(parsed.alarm_group_name, want_group, "{path_s}");
                        assert_eq!(parsed.state_color_flags, want_flags, "{path_s}");
                        assert!(parsed.clip_alarm_group.is_none(), "{path_s} on-disk has no clip group");
                        found += 1;
                    }
                }
            }
            assert!(found > 0, "no AlarmSummary found in {path_s}");
        }
    }
}
