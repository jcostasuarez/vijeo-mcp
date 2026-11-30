//! Lamp (`Lamp.dll`), version 2 class data: 2-state lamps (`LampType="Lamp"`) and N-state lamps
//! (`LampType="NStateLamp"`), with per-state colors, labels, and images. Full grammar in NOTAS.md.
//!
//! ```text
//! u32 2                    class version
//! u32 save_flags           9 in clipboard (bit 0: embeds libraries, images, and native style)
//! u8  flags                bit 0 NStateLamp (+0x1BE), bit 1 VisibilityEnabled, bit 2 BlinkEnabled,
//!                          bit 3 InvisibleWhenInvalid (+0x124)
//! u16 states               NumOfStates (+0x268; 2 for LampType="Lamp")
//! u16 control              +0xE8: 0 bits (Variable / Bit), 1 WordByBitVariable, 2 WordByValueVariable
//! control 0: CExpression bit0 [+ bit1 if states > 2, bit2 if > 4, bit3 if > 8, bit4 if > 16]
//! control≠0: CExpression word value
//! flags&2: CExpression     VisibilityControl (+0x16C)
//! flags&4: CExpression + u16   BlinkControl (+0x168) + BlinkSpeed (+0x140)
//! color block              hmi::ColorBlock (FUN_610b1a20; per-state colors)
//! CLabelStorage            hmi::LabelStorage (per-state labels)
//! CImageStorage            hmi::ImageStorage (per-state images)
//! save_flags&1: CNativePart (native style, `hmi::NativePart`); otherwise: BSTR style name
//! ```
//! Body: Lamp.dll FUN_610b5c80; wrapper (version, save_flags, style): FUN_610c06f0.

use std::collections::BTreeMap;

use super::bin::{Reader, Writer, R};
use super::expr::{Expr, ValueKind};
use super::hmi::{
    label_kind, ColorBlock, ColorLibrary, ImageInfo, ImageStorage, LabelInfo, LabelStorage, LanguageData,
    LanguageDataList, LanguageFont, NativePart, PartBody, Row, Widget,
};
use crate::objects::Node;

pub const LAMP_VERSION: u32 = 2;

/// Class GUID for Lamp (first 16 bytes of the object).
pub const LAMP_CLSID: [u8; 16] =
    [0xf0, 0xd9, 0x34, 0x63, 0x2c, 0x69, 0x22, 0x40, 0xb6, 0xac, 0xd8, 0x9f, 0x10, 0xaa, 0x26, 0xbb];

/// Rows (`eRM_ROW`) and columns (`eRM_COLUMN`) of color libraries, per the tables in
/// `HMIManagers.dll` (`CResourceManager::SaveXMLRow` and the `StateType` name↔value table).
pub mod rm {
    pub const ROW_INVALID: u32 = 0;
    pub const ROW_NORMAL: u32 = 1;
    pub const ROW_MAX: u32 = 2;
    pub const ROW_HIHI: u32 = 3;
    pub const ROW_HI: u32 = 4;
    pub const ROW_LO: u32 = 5;
    pub const ROW_LOLO: u32 = 6;
    pub const ROW_MIN: u32 = 7;
    /// State rows (second list in the library, one per NStateLamp state).
    pub const ROW_STATE: u32 = 8;
    pub const ROW_ON_UP: u32 = 9;
    pub const ROW_OFF_UP: u32 = 10;
    pub const ROW_ON_DOWN: u32 = 11;
    pub const ROW_OFF_DOWN: u32 = 12;

    pub const COL_TEXT: u32 = 0x100;
    /// Note: 0x101 is Color3D and 0x109 is BackColor (verified with SwitchCMD_08 from MB_Start: Color3D=C0C0C0).
    pub const COL_COLOR_3D: u32 = 0x101;
    pub const COL_INDICATOR: u32 = 0x102;
    pub const COL_IND_BACK: u32 = 0x103;
    pub const COL_FRAME: u32 = 0x104;
    pub const COL_PLATE: u32 = 0x105;
    pub const COL_SCALE: u32 = 0x106;
    pub const COL_THRESHOLD: u32 = 0x107;
    pub const COL_FORE: u32 = 0x108;
    pub const COL_BACK: u32 = 0x109;
    pub const COL_BLINK: u32 = 0x200;
    pub const COL_PATTERN: u32 = 0x700;

    /// Library object type (`v28` field of CColorLibrary and `v14` of CImageStorage).
    pub const OBJ_SWITCH: u32 = 16;
    pub const OBJ_LAMP: u32 = 32;
    pub const OBJ_DATA_DISPLAY: u32 = 64;

    /// Blink (Blink / BlinkSpeed): None 0, Slow 1, Fast 2.
    pub const BLINK_NONE: u8 = 0;
    pub const BLINK_SLOW: u8 = 1;
    pub const BLINK_FAST: u8 = 2;
}

/// State source (u16 `control`, +0xE8).
pub mod control {
    /// One expression per bit of the state index: LampTag (2 states) or `<Bit Variable=...>` elements.
    pub const BITS: u16 = 0;
    /// `WordByBitVariable`: state is the index of the active bit in a word.
    pub const WORD_BY_BIT: u16 = 1;
    /// `WordByValueVariable`: state is the value of a word.
    pub const WORD_BY_VALUE: u16 = 2;
}

/// Lamp state source.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum LampSource {
    /// `control` 0: one expression per bit of the state number (bit 0 first). With 2 states, a single
    /// boolean condition (XML `Variable`).
    Bits(Vec<Expr>),
    /// `control` 1 (WordByBit) or 2 (WordByValue): integer value of a word.
    Word { control: u16, expr: Expr },
}

/// Lamp style: full native part copy (clipboard) or just the style name.
#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    Native(NativePart),
    Name(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lamp {
    pub save_flags: u32,
    /// LampType: false "Lamp" (2 states), true "NStateLamp".
    pub n_state: bool,
    /// InvisibleWhenInvalid (NStateLamp only).
    pub invisible_when_invalid: bool,
    /// NumOfStates.
    pub states: u16,
    pub source: LampSource,
    /// VisibilityControl (flags bit 1).
    pub visibility: Option<Expr>,
    /// BlinkControl + BlinkSpeed (flags bit 2).
    pub blink: Option<(Expr, u16)>,
    pub colors: ColorBlock,
    pub labels: LabelStorage,
    pub images: ImageStorage,
    pub style: Style,
}

/// Number of bit expressions for `states` states (thresholds 2, 4, 8, 16 from Lamp.dll).
pub fn bit_count(states: u16) -> usize {
    1 + [2u16, 4, 8, 16].iter().filter(|&&t| states > t).count()
}

impl Lamp {
    pub fn parse(b: &[u8]) -> R<Lamp> {
        let mut r = Reader::new(b);
        let l = Lamp::read(&mut r)?;
        if r.left() != 0 {
            return Err(format!("{} trailing bytes after Lamp at {:#x}", r.left(), r.p));
        }
        Ok(l)
    }

    pub fn read(r: &mut Reader) -> R<Lamp> {
        r.expect_u32(LAMP_VERSION, "Lamp version")?;
        let save_flags = r.u32()?;
        let at = r.p;
        let flags = r.u8()?;
        if flags & 0xF0 != 0 {
            return Err(format!("unknown Lamp flags {flags:#x} at {at:#x}"));
        }
        let states = r.u16()?;
        let control = r.u16()?;
        let source = if control == control::BITS {
            let mut v = Vec::new();
            for _ in 0..bit_count(states) {
                v.push(Expr::parse(r)?);
            }
            LampSource::Bits(v)
        } else {
            LampSource::Word { control, expr: Expr::parse(r)? }
        };
        let visibility = if flags & 2 != 0 { Some(Expr::parse(r)?) } else { None };
        let blink = if flags & 4 != 0 { Some((Expr::parse(r)?, r.u16()?)) } else { None };
        let colors = ColorBlock::parse(r)?;
        let labels = LabelStorage::parse(r, save_flags)?;
        let images = ImageStorage::parse(r, save_flags)?;
        let style = if save_flags & 1 != 0 { Style::Native(NativePart::parse(r)?) } else { Style::Name(r.bstr()?) };
        Ok(Lamp {
            save_flags,
            n_state: flags & 1 != 0,
            invisible_when_invalid: flags & 8 != 0,
            states,
            source,
            visibility,
            blink,
            colors,
            labels,
            images,
            style,
        })
    }

    pub fn flags(&self) -> u8 {
        self.n_state as u8
            | (self.visibility.is_some() as u8) << 1
            | (self.blink.is_some() as u8) << 2
            | (self.invisible_when_invalid as u8) << 3
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(LAMP_VERSION);
        w.u32(self.save_flags);
        w.u8(self.flags());
        w.u16(self.states);
        match &self.source {
            LampSource::Bits(v) => {
                w.u16(control::BITS);
                for e in v {
                    e.write(w);
                }
            }
            LampSource::Word { control, expr } => {
                w.u16(*control);
                expr.write(w);
            }
        }
        if let Some(e) = &self.visibility {
            e.write(w);
        }
        if let Some((e, v)) = &self.blink {
            e.write(w);
            w.u16(*v);
        }
        self.colors.write(w);
        self.labels.write(w);
        self.images.write(w);
        match &self.style {
            Style::Native(p) => p.write(w),
            Style::Name(s) => w.bstr(s),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::new();
        self.write(&mut w);
        w.o
    }
}

// ---------------------------------------------------------------------------------------------
// Creating new lamps
// ---------------------------------------------------------------------------------------------

/// Colors for one lamp state (XML `<State>` attributes; COLORREF 0x00BBGGRR).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LampColors {
    pub fore: u32,
    pub back: u32,
    pub frame: u32,
    pub text: u32,
    pub color_3d: u32,
    /// Pattern (1 = solid).
    pub pattern: u8,
    /// Blink (0 None, 1 Slow, 2 Fast).
    pub blink: u8,
}

impl LampColors {
    /// Fill color `fore` with 707070 frame and black text (matching corpus lamps).
    pub fn fill(fore: u32) -> LampColors {
        LampColors { fore, back: 0, frame: 0x707070, text: 0, color_3d: 0, pattern: 1, blink: 0 }
    }
    /// Default invalid state: C0C0C0 gray, white text.
    pub fn invalid() -> LampColors {
        LampColors { fore: 0xC0C0C0, back: 0, frame: 0x707070, text: 0xFFFFFF, color_3d: 0, pattern: 1, blink: 0 }
    }
    /// Library row with cells in corpus order (PK_Parameters Lamp01).
    pub fn row(&self, row: u32) -> Row {
        Row {
            row,
            cells: vec![
                (rm::COL_PATTERN, Widget::Pattern(self.pattern)),
                (rm::COL_BLINK, Widget::Blink(self.blink)),
                (rm::COL_TEXT, Widget::Color(self.text)),
                (rm::COL_COLOR_3D, Widget::Color(self.color_3d)),
                (rm::COL_FRAME, Widget::Color(self.frame)),
                (rm::COL_FORE, Widget::Color(self.fore)),
                (rm::COL_BACK, Widget::Color(self.back)),
            ],
        }
    }
}

/// Corpus label font: GP "GPFontModern8x13" (face 10) with Arial -19 fallback,
/// `bold` = FontStyle Bold.
pub fn font_8x13(bold: bool) -> LanguageFont {
    LanguageFont {
        font_type: 0,
        style: bold as u32,
        tt_height: -19,
        tt_width: if bold { 700 } else { 400 },
        tt_face: "Arial".into(),
        gp_height: 13,
        gp_width: 8,
        gp_face: 10,
        b8: 0,
        psp_size: -19,
        psp_face: 4,
    }
}

/// Base text font (first font of every `LanguageData`): Arial -19, GP 8x13 across the corpus.
pub fn base_font() -> LanguageFont {
    font_8x13(false)
}

/// Text in language 1; `None` = null BSTR (empty label, e.g. the Invalid state).
pub fn label(text: Option<&str>, font: &LanguageFont, string_id: u32) -> LabelInfo {
    LabelInfo {
        string_id,
        texts: Some(LanguageDataList {
            items: vec![LanguageData {
                language: "Language1".into(),
                text: text.unwrap_or("").into(),
                text_null: text.is_none(),
                base_font: base_font(),
                font: Some(font.clone()),
                tail_a: 1,
                tail_b: 0,
            }],
        }),
    }
}

/// Labels for a new lamp.
#[derive(Debug, Clone)]
pub enum LampLabels<'a> {
    /// No label.
    None,
    /// One label for all states (label_kind STATIC, XML `<Labels><Label>`).
    Static(&'a str),
    /// Per-state text (2 states: ON_OFF, XML `State StateName="Off"/"On"`; N states: USER_DEFINED,
    /// XML `StateName="0".."N-1"`, plus an empty label for "Invalid").
    PerState(Vec<&'a str>),
}

/// Native style for a new lamp: `.NPS` name and the accompanying u32 `v34` from the corpus.
#[derive(Debug, Clone, Copy)]
pub struct LampStyle {
    pub name: &'static str,
    pub v34: u32,
}

/// Rectangle with label (XML ObjectStyle 000000): MB_RFID_Overview, NStateLamp*.
pub const STYLE_BLANK_AREA: LampStyle = LampStyle { name: "BlankArea", v34: 2 };
/// Square (XML ObjectStyle 20057): PK_Parameters Lamp01..04.
pub const STYLE_SQUARE70: LampStyle = LampStyle { name: "Square70", v34: 1 };
/// Round indicator without label: MB_Wireless.
pub const STYLE_ROUND04: LampStyle = LampStyle { name: "Round04", v34: 0 };

/// Parameters for a new lamp.
#[derive(Debug, Clone)]
pub struct LampSpec<'a> {
    /// Variable (`Folder.Var`).
    pub variable: &'a str,
    /// Per-state colors: 2 states = [Off, On]; N states = one per value 0..N-1.
    pub states: Vec<LampColors>,
    pub invalid: LampColors,
    pub labels: LampLabels<'a>,
    pub font: LanguageFont,
    /// HAlign 0 Left, 1 Center, 2 Right; VAlign 0 Top, 1 Middle, 2 Bottom.
    pub halign: u32,
    pub valign: u32,
    pub style: LampStyle,
    /// First string ID for labels (Vijeo reassigns them on paste; see NOTAS.md).
    pub string_id: u32,
}

impl<'a> LampSpec<'a> {
    /// Bit lamp: gray when off, green when on, no label, BlankArea style.
    pub fn bool(variable: &'a str) -> LampSpec<'a> {
        LampSpec {
            variable,
            states: vec![LampColors::fill(0xC0C0C0), LampColors::fill(0x00FF00)],
            invalid: LampColors::invalid(),
            labels: LampLabels::None,
            font: font_8x13(false),
            halign: 1,
            valign: 1,
            style: STYLE_BLANK_AREA,
            string_id: 0,
        }
    }
}

/// Integer word value for WordByValue/WordByBit lamps: attributes (0x40, 0x804, 2, 0x40).
pub fn word_value(path: &str) -> Expr {
    let mut e = Expr::int_value(path);
    e.l28 = 0x804;
    e
}

fn library(rows: Vec<Row>, states: Vec<Row>) -> ColorBlock {
    ColorBlock {
        resource: String::new(),
        flag_c: 0,
        flag_d: 0,
        library: Some(ColorLibrary { name: String::new(), v28: rm::OBJ_LAMP, rows, states }),
    }
}

fn label_storage(kind: u8, labels: Vec<LabelInfo>, s: &LampSpec) -> LabelStorage {
    LabelStorage {
        kind,
        numeric: 0,
        halign: s.halign,
        valign: s.valign,
        numeric_font: None,
        labels,
        text_library: None,
        font_library: None,
    }
}

fn native(style: LampStyle, control: u16, states: u16) -> Style {
    Style::Native(NativePart {
        name: style.name.into(),
        part_type: 2,
        label_type: style.v34,
        visibility: 0,
        v1c: 0,
        blink_type: 0,
        body: PartBody::Lamp(control, states),
    })
}

fn images(flags: u8, n: usize) -> ImageStorage {
    ImageStorage { flags, transparent: 0x7B08FF, v14: rm::OBJ_LAMP, images: vec![ImageInfo::empty(); n], library: None }
}

impl Lamp {
    /// 2-state lamp (LampType "Lamp") bound to a boolean variable: on when `!= 0`.
    /// `s.states` = [off, on]. Labels: None, Static, or PerState([off, on]).
    pub fn new_bool(s: &LampSpec) -> Lamp {
        assert_eq!(s.states.len(), 2, "a bit lamp must have 2 states");
        let (kind, labels) = match &s.labels {
            LampLabels::None => (label_kind::NONE, vec![]),
            LampLabels::Static(t) => (label_kind::STATIC, vec![label(Some(t), &s.font, s.string_id)]),
            LampLabels::PerState(v) => {
                assert_eq!(v.len(), 2, "On/Off requires two labels");
                (
                    label_kind::ON_OFF,
                    v.iter().enumerate().map(|(i, t)| label(Some(t), &s.font, s.string_id + i as u32)).collect(),
                )
            }
        };
        Lamp {
            save_flags: 9,
            n_state: false,
            invisible_when_invalid: false,
            states: 2,
            source: LampSource::Bits(vec![Expr::cond(s.variable)]),
            visibility: None,
            blink: None,
            colors: library(
                vec![s.states[0].row(rm::ROW_OFF_UP), s.states[1].row(rm::ROW_ON_UP), s.invalid.row(rm::ROW_INVALID)],
                vec![],
            ),
            labels: label_storage(kind, labels, s),
            images: images(0x10, 2),
            style: native(s.style, control::BITS, 2),
        }
    }

    /// N-state lamp (`NStateLamp`) driven by an integer word value (`WordByValueVariable`):
    /// state k is shown when the variable equals k. `s.states` = colors for states 0..N-1;
    /// labels: None, Static, or PerState (one text per state; an empty "Invalid" label is appended).
    pub fn new_word_by_value(s: &LampSpec) -> Lamp {
        let n = s.states.len();
        assert!((2..=255).contains(&n), "NumOfStates must be between 2 and 255");
        let (kind, labels) = match &s.labels {
            LampLabels::None => (label_kind::NONE, vec![]),
            LampLabels::Static(t) => (label_kind::STATIC, vec![label(Some(t), &s.font, s.string_id)]),
            LampLabels::PerState(v) => {
                assert_eq!(v.len(), n, "one label per state required");
                let mut l: Vec<LabelInfo> =
                    v.iter().enumerate().map(|(i, t)| label(Some(t), &s.font, s.string_id + i as u32)).collect();
                l.push(label(None, &font_8x13(false), s.string_id + n as u32));
                (label_kind::USER_DEFINED, l)
            }
        };
        Lamp {
            save_flags: 9,
            n_state: true,
            invisible_when_invalid: false,
            states: n as u16,
            source: LampSource::Word { control: control::WORD_BY_VALUE, expr: word_value(s.variable) },
            visibility: None,
            blink: None,
            colors: library(
                vec![
                    s.invalid.row(rm::ROW_INVALID),
                    LampColors::fill(0x0000FF).row(rm::ROW_ON_UP),
                    LampColors::fill(0x00FF00).row(rm::ROW_OFF_UP),
                ],
                s.states.iter().map(|c| c.row(rm::ROW_STATE)).collect(),
            ),
            labels: label_storage(kind, labels, s),
            images: images(0x12, n + 1),
            style: native(s.style, control::WORD_BY_VALUE, n as u16),
        }
    }
}

/// Updates properties on a `Lamp` / `NStateLamp` node (`variable`, `bit0`..`bit4`, `visibility`, `blink`).
/// Passing an empty string for `visibility` or `blink` clears it.
/// Returns `(changes, referenced_variables)`.
pub fn set_lamp_properties(node: &mut Node, props: &BTreeMap<String, String>) -> R<(Vec<String>, Vec<String>)> {
    if node.kind() != "Lamp" {
        return Err(format!("'{}' is a {}, not a Lamp", node.name(), node.kind()));
    }
    if props.is_empty() {
        return Err("no properties specified".into());
    }
    let mut lm = Lamp::parse(node.class_data())?;
    let mut changes = Vec::new();
    let mut vars = Vec::new();
    let mut push_vars = |e: &Expr| {
        for var in e.referenced_vars() {
            if !vars.contains(&var) {
                vars.push(var);
            }
        }
    };
    for (key, value) in props {
        let v = value.trim();
        let lower = key.to_ascii_lowercase();
        match lower.as_str() {
            "variable" | "var" | "tag" => {
                if v.is_empty() {
                    return Err(format!("Lamp '{}' property 'variable' cannot be empty", node.name()));
                }
                match &mut lm.source {
                    LampSource::Bits(bits) if bits.len() == 1 => {
                        let old_flags = bits[0].flags;
                        let mut e = Expr::parse_cond(v)?;
                        if old_flags != 0 {
                            e.flags = old_flags;
                        }
                        push_vars(&e);
                        let ui = e.ui_string();
                        bits[0] = e;
                        changes.push(format!("variable = {ui}"));
                    }
                    LampSource::Bits(bits) => {
                        return Err(format!(
                            "N-state bit Lamp '{}' has {} bit expressions: specify bit0..bit{} instead of 'variable'",
                            node.name(),
                            bits.len(),
                            bits.len() - 1
                        ));
                    }
                    LampSource::Word { expr, .. } => {
                        let old_l28 = if expr.l28 != 0 { expr.l28 } else { 0x804 };
                        let old_flags = expr.flags;
                        let mut e = Expr::parse_value(v, ValueKind::Int, old_l28)?;
                        if old_flags != 0 {
                            e.flags = old_flags;
                        }
                        push_vars(&e);
                        let ui = e.ui_string();
                        *expr = e;
                        changes.push(format!("variable = {ui}"));
                    }
                }
            }
            "bit0" | "bit1" | "bit2" | "bit3" | "bit4" | "bit_0" | "bit_1" | "bit_2" | "bit_3" | "bit_4" => {
                if v.is_empty() {
                    return Err(format!("Lamp '{}' property '{key}' cannot be empty", node.name()));
                }
                let idx = lower.chars().last().unwrap().to_digit(10).unwrap() as usize;
                let LampSource::Bits(bits) = &mut lm.source else {
                    return Err(format!(
                        "Lamp '{}' is word-controlled: use 'variable' instead of '{key}'",
                        node.name()
                    ));
                };
                if idx >= bits.len() {
                    return Err(format!(
                        "Lamp '{}' only has {} bit expression(s) (bit0..bit{}), got '{key}'",
                        node.name(),
                        bits.len(),
                        bits.len() - 1
                    ));
                }
                let old_flags = bits[idx].flags;
                let mut e = Expr::parse_cond(v)?;
                if old_flags != 0 {
                    e.flags = old_flags;
                }
                push_vars(&e);
                let ui = e.ui_string();
                bits[idx] = e;
                changes.push(format!("bit{idx} = {ui}"));
            }
            "visibility" | "visibility_control" | "visibilitycontrol" => {
                if v.is_empty() {
                    lm.visibility = None;
                    if let Style::Native(p) = &mut lm.style {
                        p.visibility = 0;
                    }
                    changes.push("visibility = (cleared)".into());
                } else {
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
                    let ui = e.ui_string();
                    lm.visibility = Some(e);
                    if let Style::Native(p) = &mut lm.style {
                        p.visibility = 1;
                    }
                    changes.push(format!("visibility = {ui}"));
                }
            }
            "blink" | "blink_control" | "blinkcontrol" => {
                if v.is_empty() {
                    lm.blink = None;
                    changes.push("blink = (cleared)".into());
                } else {
                    let speed = lm.blink.as_ref().map(|(_, s)| *s).unwrap_or(1);
                    let e = Expr::parse_cond(v)?;
                    push_vars(&e);
                    let ui = e.ui_string();
                    lm.blink = Some((e, speed));
                    changes.push(format!("blink = {ui}"));
                }
            }
            _ => {
                return Err(format!(
                    "Lamp '{}' does not support property '{key}' (supported: variable, bit0..bit4, visibility, blink)",
                    node.name()
                ));
            }
        }
    }
    node.set_class_data(&lm.to_bytes())?;
    Ok((changes, vars))
}

/// Replaces `old` with `new` inside structured expressions of a `Lamp` (`source`, `visibility`, `blink`),
/// recompiling matched expressions so `raw`, `compiled`, `compiled2`, and `lists` stay in sync.
pub fn replace_lamp_expressions(node: &mut Node, old: &str, new: &str) -> R<usize> {
    if node.kind() != "Lamp" {
        return Ok(0);
    }
    let Ok(mut lm) = Lamp::parse(node.class_data()) else {
        return Ok(0);
    };
    let mut hits = 0;
    match &mut lm.source {
        LampSource::Bits(bits) => {
            for e in bits {
                if e.replace_expr(old, new)? {
                    hits += 1;
                }
            }
        }
        LampSource::Word { expr, .. } => {
            if expr.replace_expr(old, new)? {
                hits += 1;
            }
        }
    }
    if let Some(e) = &mut lm.visibility {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if let Some((e, _)) = &mut lm.blink {
        if e.replace_expr(old, new)? {
            hits += 1;
        }
    }
    if hits > 0 {
        node.set_class_data(&lm.to_bytes())?;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::EMPTY_EXTENSION;

    fn sample_bit_lamp() -> Node {
        let spec = LampSpec::bool("SET3_Run");
        let lm = Lamp::new_bool(&spec);
        Node::new_leaf(LAMP_CLSID, "Lamp01", [0, 0, 32, 32], &EMPTY_EXTENSION, &lm.to_bytes()).unwrap()
    }

    #[test]
    fn rebind_lamp_variable_visibility_blink_and_nstate() {
        let mut node = sample_bit_lamp();
        let props: BTreeMap<String, String> = [
            ("variable".into(), "SET5_Run".into()),
            ("visibility".into(), "HMI_Local_SET == 5".into()),
            ("blink".into(), "SET5_Alarm".into()),
        ]
        .into();
        let (ch, vars) = set_lamp_properties(&mut node, &props).unwrap();
        assert_eq!(ch.len(), 3);
        assert!(vars.contains(&"SET5_Run".to_owned()));
        assert!(vars.contains(&"HMI_Local_SET".to_owned()));
        assert!(vars.contains(&"SET5_Alarm".to_owned()));

        let lm = Lamp::parse(node.class_data()).unwrap();
        assert_eq!(lm.to_bytes(), node.class_data());
        match &lm.source {
            LampSource::Bits(bits) => {
                assert_eq!(bits.len(), 1);
                assert_eq!(bits[0].compiled, "(TagDB.SET5_Run.getIntValue(0) != 0)");
            }
            _ => panic!("expected Bits"),
        }
        assert_eq!(lm.visibility.as_ref().unwrap().ui_string(), "HMI_Local_SET == 5");
        if let Style::Native(p) = &lm.style {
            assert_eq!(p.visibility, 1);
        }
        assert!(lm.blink.is_some());

        // Replace expression on lamp updates compiled + raw.
        assert_eq!(replace_lamp_expressions(&mut node, "SET5_Run", "SET5_Run2").unwrap(), 1);
        let lm2 = Lamp::parse(node.class_data()).unwrap();
        let LampSource::Bits(bits) = &lm2.source else { panic!() };
        assert_eq!(bits[0].compiled, "(TagDB.SET5_Run2.getIntValue(0) != 0)");

        // N-state bit lamp rejects `variable` and accepts `bit0`/`bit1`.
        let mut nlm = lm2.clone();
        nlm.n_state = true;
        nlm.states = 4;
        nlm.source = LampSource::Bits(vec![Expr::cond("BitA"), Expr::cond("BitB")]);
        node.set_class_data(&nlm.to_bytes()).unwrap();

        let err = set_lamp_properties(&mut node, &[("variable".into(), "BitC".into())].into()).unwrap_err();
        assert!(err.contains("bit0..bit1"), "unexpected err: {err}");
        let (ch2, vars2) = set_lamp_properties(&mut node, &[("bit1".into(), "BitC".into())].into()).unwrap();
        assert_eq!(ch2, vec!["bit1 = BitC"]);
        assert_eq!(vars2, vec!["BitC"]);

        // Word lamp accepts `variable`.
        let mut wlm = nlm.clone();
        wlm.source = LampSource::Word {
            control: control::WORD_BY_VALUE,
            expr: Expr::parse_value("SET3_Mode", ValueKind::Int, 0x804).unwrap(),
        };
        node.set_class_data(&wlm.to_bytes()).unwrap();
        set_lamp_properties(&mut node, &[("variable".into(), "SET5_Mode".into())].into()).unwrap();
        let wparsed = Lamp::parse(node.class_data()).unwrap();
        let LampSource::Word { expr, .. } = &wparsed.source else { panic!() };
        assert_eq!(expr.compiled, "(TagDB.SET5_Mode.getIntValue(0))");
        assert_eq!(expr.l28, 0x804);
    }
}
