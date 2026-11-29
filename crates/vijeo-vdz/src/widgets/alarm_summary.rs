//! Visor de alarmas (`Alarm.dll`, versión 34, XML `<AlarmSummary>`): tabla de alarmas activas/históricas
//! con 16 columnas configurables, títulos, colores por estado/severidad y enlace al grupo de alarmas.
//!
//! Verificado byte a byte contra `docs/reference/vd-6.3/corpus/clips/Alarms.bin` (portapapeles `save_flags = 9`)
//! y contra los `.vdz` reales en disco (`save_flags = 0`: `Compact_Hardwired_M221.vdz`,
//! `Compact_Modbus SL_M221_Book.vdz` y `MaterialWork_Drill_HW_M221.vdz`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::hmi::{LanguageData, LanguageDataList, LanguageFont};
use super::shapes::Color;

/// GUID de clase de `AlarmSummary` (`Alarm.dll`).
pub const GUID_ALARM_SUMMARY: &str = "{86C17F2F-F0DF-4BC0-9DC0-68AB418587C3}";

/// Número fijo de columnas serializadas en `AlarmSummary` v34.
pub const COLUMN_COUNT: usize = 16;

/// Índices de las columnas más usadas en `AlarmSummary` v34 (verificados contra los XML del corpus).
pub mod col_idx {
    pub const STATE: usize = 0;
    pub const DATE: usize = 1;
    pub const MESSAGE: usize = 5;
    pub const TIME: usize = 12;
}

/// Estilo de marco o separador de filas (24 bytes: `Frame`, `RowSeparator`).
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

/// Referencia a un texto/fuente en `LangTable` (`string_id` + `save_flags`: `0` en disco, `9` en portapapeles).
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

    /// Crea una etiqueta en formato portapapeles (`save_flags = 9`) con texto y fuente opcional.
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

/// Una columna de `AlarmSummary` (versión 7).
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
            return Err(format!("AlarmColumn: versión {version} no soportada en {:#x}", r.p - 4));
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

/// Cabecera de títulos de columna (`<Columns ShowColumnTitle TitleTextColor TitleBackColor>`).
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
            return Err(format!("AlarmSummary ColumnTitle: versión {version} en {:#x}", r.p - 4));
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

/// Color de fondo y parpadeo de un estado de alarma (Active, ACK, RTN, UNACK; 10 bytes).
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

/// Entrada de colores por severidad (`<Colors SeverityValue="…">`, 88 bytes).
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

/// Datos de clase de un `AlarmSummary` (`Alarm.dll`, versión 34).
#[derive(Debug, Clone, PartialEq)]
pub struct AlarmSummary {
    pub version: u32,
    /// Tipo de lista de alarmas (`2` = Active, `0` = History, `1` = Log…).
    pub alarm_list: u32,
    /// Tipo de visor (`0` = AlarmSummary).
    pub summary_type: u32,
    pub reserved0: u16,
    /// `0` = sin botones, `1` = botones pequeños (`Small`).
    pub show_buttons: u16,
    pub reserved1: u16,
    pub reserved2: u32,
    /// `0` = SingleLine, `1` = DoubleLine.
    pub display_mode: u32,
    pub scroll_or_cursor: u32,
    pub reserved3: u32,
    /// Formato de fecha (`4` = `yy/mm/dd`, `7` = `dd/mm/yy`).
    pub date_format: u32,
    pub reserved4: [u8; 32],
    pub grid_color: Color,
    /// Color de fondo del área de alarmas (`BackColor`).
    pub back_color: Color,
    pub frame: BorderStyle,
    pub row_separator: BorderStyle,
    pub direct_selection: u32,
    pub layout_flags: u32,
    /// Las 16 columnas del visor.
    pub columns: Vec<AlarmColumn>,
    pub column_title: ColumnTitle,
    pub reserved5: u32,
    pub message_font: AlarmLabel,
    pub reserved6: u16,
    /// Flags de colores de estado (`1` en Hardwired/Drill, `3` en Modbus).
    pub state_color_flags: u16,
    pub active_color: AlarmStateColor,
    pub ack_color: AlarmStateColor,
    pub rtn_color: AlarmStateColor,
    pub unack_color: AlarmStateColor,
    /// Nombre del grupo en copias de portapapeles (`save_flags == 9`).
    pub clip_alarm_group: Option<String>,
    pub footer_prefix: [u8; 26],
    pub use_severity_colors: u32,
    pub severity_mode: u16,
    pub severities: Vec<SeverityEntry>,
    pub group_flag: u8,
    /// Nombre del grupo de alarmas (`AlarmGroup="AlarmGroup1"`).
    pub alarm_group_name: String,
    pub tail: [u8; 5],
}

impl AlarmSummary {
    pub fn parse(b: &[u8]) -> R<Self> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 34 {
            return Err(format!("AlarmSummary: versión {version} no soportada (se esperaba 34)"));
        }
        let alarm_list = r.u32()?;
        let summary_type = r.u32()?;
        let reserved0 = r.u16()?;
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
        let footer_prefix: [u8; 26] = r.bytes(26)?.try_into().unwrap();
        let use_severity_colors = r.u32()?;
        let severity_mode = r.u16()?;
        let sev_count = r.u16()? as usize;
        if sev_count > 64 {
            return Err(format!("AlarmSummary: demasiadas severidades ({sev_count}) en {:#x}", r.p - 2));
        }
        let mut severities = Vec::with_capacity(sev_count);
        for _ in 0..sev_count {
            severities.push(SeverityEntry::parse(&mut r)?);
        }
        let group_flag = r.u8()?;
        let alarm_group_name = r.bstr()?;
        let tail: [u8; 5] = r.bytes(5)?.try_into().unwrap();
        if r.left() != 0 {
            return Err(format!("AlarmSummary: sobran {} bytes en {:#x}", r.left(), r.p));
        }
        Ok(Self {
            version,
            alarm_list,
            summary_type,
            reserved0,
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
            footer_prefix,
            use_severity_colors,
            severity_mode,
            severities,
            group_flag,
            alarm_group_name,
            tail,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.alarm_list);
        w.u32(self.summary_type);
        w.u16(self.reserved0);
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
        w.bytes(&self.footer_prefix);
        w.u32(self.use_severity_colors);
        w.u16(self.severity_mode);
        w.u16(self.severities.len() as u16);
        for s in &self.severities {
            s.write(&mut w);
        }
        w.u8(self.group_flag);
        w.bstr(&self.alarm_group_name);
        w.bytes(&self.tail);
        w.o
    }

    /// Construye un `AlarmSummary` v34 con valores por defecto de Vijeo 6.3 en formato portapapeles (`save_flags = 9`).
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

        let mut footer_prefix = [0u8; 26];
        footer_prefix[0..4].copy_from_slice(&4u32.to_le_bytes());
        footer_prefix[8..12].copy_from_slice(&40u32.to_le_bytes());

        Self {
            version: 34,
            alarm_list: 2,
            summary_type: 0,
            reserved0: 0,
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
            footer_prefix,
            use_severity_colors: 0,
            severity_mode: 2,
            severities: vec![SeverityEntry::default_entry(1)],
            group_flag: 0,
            alarm_group_name: alarm_group.to_owned(),
            tail: [0u8; 5],
        }
    }

    /// Todos los `AlarmLabel` del objeto (títulos de columnas visibles, fuente de títulos y fuente de mensajes).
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

    /// Todos los `string_id` en disco (`save_flags == 0`) de este `AlarmSummary`.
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

#[cfg(test)]
mod tests {
    use super::*;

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
