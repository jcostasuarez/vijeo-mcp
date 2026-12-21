//! Selector switch (`Selector.dll`, version 5, XML `<Selector>`): rotary or linear multi-position
//! selector switch with bound variable, per-position action lists (`CNativeAction`), plate/indicator
//! image (`CImageInfo`), position labels (`CLabelStorage`), colors (`ColorBlock`), security group,
//! and native style (`RotarySelector_0031`, ...).
//!
//! Layout verified via disassembly of `Selector.dll` (`0x10046f90..0x10047e8e` + wrapper
//! `0x1004b4f0..0x1004b720`) and byte-for-byte against Vijeo-Designer 6.2 samples.
#![allow(dead_code)]

use super::action::Action;
use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorBlock, ImageInfo, LabelStorage, NativePart};

/// Class GUID for Selector (`Selector.dll`).
pub const GUID_SELECTOR: &str = "{93DFF242-5B73-4354-BC32-DC7248C981A9}";

const END_MARK: u32 = 0x1CED_50DA;

/// Selector geometry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorKind {
    Circular,
    Linear,
    Other(u16),
}

impl SelectorKind {
    pub fn from_u16(v: u16) -> Self {
        match v {
            0 => Self::Circular,
            1 => Self::Linear,
            n => Self::Other(n),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Circular => "Circular",
            Self::Linear => "Linear",
            Self::Other(_) => "Other",
        }
    }
}

/// Auxiliary 6-byte sub-record written by `Selector.dll` (`0x10026bf0`) when `extra_flag != 0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectorExtra {
    pub a: u16,
    pub b: u32,
}

impl SelectorExtra {
    pub fn parse(r: &mut Reader) -> R<Self> {
        Ok(Self { a: r.u16()?, b: r.u32()? })
    }
    pub fn write(&self, w: &mut Writer) {
        w.u16(self.a);
        w.u32(self.b);
    }
}

/// Class data for a `Selector` (`Selector.dll`, version 5).
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    pub version: u32,
    pub save_flags: u8,
    /// `0` = Circular/Rotary, `1` = Linear.
    pub selector_type: u16,
    /// Number of selector positions (e.g. 2, 3, ...).
    pub num_positions: u16,
    /// Variable value mode (`2` = numeric, `3` = string list).
    pub var_type: u16,
    /// Per-position string values (present only when `var_type == 3`).
    pub string_values: Vec<String>,
    /// Expression for the bound selector variable.
    pub variable: Expr,
    /// Linear selector geometry parameters (4 × `u16`, present only when `selector_type != 0`).
    pub linear_geom: Option<[u16; 4]>,
    /// Start angle in degrees (e.g. 225).
    pub start_angle: u16,
    /// End angle in degrees (e.g. 315).
    pub end_angle: u16,
    /// Dial/knob radius (`f32`).
    pub radius: f32,
    /// Indicator style code.
    pub indicator_style: u16,
    /// Mid-record feature flags:
    /// - bit 0 (`0x01`): `extra_pair` present
    /// - bit 2 (`0x04`): `position_actions` present
    /// - bit 4 (`0x10`): transparent color enabled
    pub mid_flags: u8,
    /// Optional 2 × `u16` pair gated by `mid_flags & 0x01`.
    pub extra_pair: Option<(u16, u16)>,
    /// Per-position action lists gated by `mid_flags & 0x04`.
    pub position_actions: Option<Vec<Vec<Action>>>,
    /// Transparent color (`COLORREF`, default `0x007B08FF`).
    pub transparent_color: u32,
    /// Plate/knob image info (`CImageInfo`).
    pub image: ImageInfo,
    /// Image placement/display mode.
    pub image_mode: u16,
    /// Position labels (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Label flag written when `labels.kind != 0` (`CLabelStorage::IsLabelEnabled`).
    pub label_flag: Option<u8>,
    /// Tail feature flags:
    /// - bit 0 (`0x01`): `hold_delay` (`u16`)
    /// - bit 2 (`0x04`): `interlock_expr` (`Expr`)
    /// - bit 3 (`0x08`): `aux_expr_pair` (`Expr`, `u16`)
    /// - bit 4 (`0x10`): `extra_expr` (`Expr`)
    pub tail_flags: u8,
    /// Extra sub-record flag (non-zero triggers a 12-byte `SelectorExtra` block).
    pub extra_flag: u16,
    pub extra: Option<SelectorExtra>,
    pub hold_delay: Option<u16>,
    pub interlock_expr: Option<Expr>,
    pub aux_expr_pair: Option<(Expr, u16)>,
    pub extra_expr: Option<Expr>,
    pub aux_bstr: String,
    pub colors: ColorBlock,
    pub security_group: String,
    pub style_name: String,
    pub native_part: Option<NativePart>,
}

impl Selector {
    pub fn parse(b: &[u8]) -> R<Self> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if !(1..=5).contains(&version) {
            return Err(format!("Selector: unsupported version {version}"));
        }
        let save_flags = r.u8()?;
        let selector_type = r.u16()?;
        let num_positions = r.u16()?;
        let var_type = r.u16()?;
        let string_values = if var_type == 3 {
            let n = r.u32()? as usize;
            if n > 256 {
                return Err(format!("Selector: implausible string_values count {n}"));
            }
            (0..n).map(|_| r.bstr()).collect::<R<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let variable = Expr::parse(&mut r)?;
        let linear_geom = if selector_type != 0 {
            Some([r.u16()?, r.u16()?, r.u16()?, r.u16()?])
        } else {
            None
        };
        let start_angle = r.u16()?;
        let end_angle = r.u16()?;
        let radius = r.f32()?;
        let indicator_style = r.u16()?;
        let mid_flags = r.u8()?;
        let extra_pair = if mid_flags & 0x01 != 0 { Some((r.u16()?, r.u16()?)) } else { None };
        let position_actions = if mid_flags & 0x04 != 0 {
            let list_count = r.u16()? as usize;
            if list_count > 128 {
                return Err(format!("Selector: implausible action list count {list_count}"));
            }
            let mut lists = Vec::with_capacity(list_count);
            for _ in 0..list_count {
                let op_count = r.u16()? as usize;
                if op_count > 256 {
                    return Err(format!("Selector: implausible action op count {op_count}"));
                }
                let mut ops = Vec::with_capacity(op_count);
                for _ in 0..op_count {
                    ops.push(Action::parse(&mut r)?);
                }
                lists.push(ops);
            }
            Some(lists)
        } else {
            None
        };
        let transparent_color = r.u32()?;
        let image = ImageInfo::parse(&mut r, save_flags as u32)?;
        let image_mode = r.u16()?;
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let label_flag = if labels.kind != 0 { Some(r.u8()?) } else { None };
        let tail_flags = r.u8()?;
        let extra_flag = r.u16()?;
        let extra = if extra_flag != 0 {
            Some(SelectorExtra::parse(&mut r)?)
        } else {
            None
        };
        let hold_delay = if tail_flags & 0x01 != 0 { Some(r.u16()?) } else { None };
        let interlock_expr = if tail_flags & 0x04 != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let aux_expr_pair = if tail_flags & 0x08 != 0 { Some((Expr::parse(&mut r)?, r.u16()?)) } else { None };
        let extra_expr = if tail_flags & 0x10 != 0 { Some(Expr::parse(&mut r)?) } else { None };
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "Selector END_MARK")?;
        let native_part = if r.left() > 0 { Some(NativePart::parse(&mut r)?) } else { None };
        if r.left() != 0 {
            return Err(format!("Selector: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Self {
            version,
            save_flags,
            selector_type,
            num_positions,
            var_type,
            string_values,
            variable,
            linear_geom,
            start_angle,
            end_angle,
            radius,
            indicator_style,
            mid_flags,
            extra_pair,
            position_actions,
            transparent_color,
            image,
            image_mode,
            labels,
            label_flag,
            tail_flags,
            extra_flag,
            extra,
            hold_delay,
            interlock_expr,
            aux_expr_pair,
            extra_expr,
            aux_bstr,
            colors,
            security_group,
            style_name,
            native_part,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u8(self.save_flags);
        w.u16(self.selector_type);
        w.u16(self.num_positions);
        w.u16(self.var_type);
        if self.var_type == 3 {
            w.u32(self.string_values.len() as u32);
            for s in &self.string_values {
                w.bstr(s);
            }
        }
        self.variable.write(&mut w);
        if self.selector_type != 0 {
            for v in self.linear_geom.unwrap_or([0; 4]) {
                w.u16(v);
            }
        }
        w.u16(self.start_angle);
        w.u16(self.end_angle);
        w.f32(self.radius);
        w.u16(self.indicator_style);
        w.u8(self.mid_flags);
        if self.mid_flags & 0x01 != 0 {
            let (a, b) = self.extra_pair.unwrap_or((0, 0));
            w.u16(a);
            w.u16(b);
        }
        if self.mid_flags & 0x04 != 0 {
            if let Some(lists) = &self.position_actions {
                w.u16(lists.len() as u16);
                for ops in lists {
                    w.u16(ops.len() as u16);
                    for a in ops {
                        a.write(&mut w);
                    }
                }
            } else {
                w.u16(0);
            }
        }
        w.u32(self.transparent_color);
        self.image.write(&mut w);
        w.u16(self.image_mode);
        self.labels.write(&mut w);
        if self.labels.kind != 0 {
            w.u8(self.label_flag.unwrap_or(0));
        }
        w.u8(self.tail_flags);
        w.u16(self.extra_flag);
        if self.extra_flag != 0 {
            if let Some(ex) = &self.extra {
                ex.write(&mut w);
            }
        }
        if self.tail_flags & 0x01 != 0 {
            w.u16(self.hold_delay.unwrap_or(0));
        }
        if self.tail_flags & 0x04 != 0 {
            if let Some(e) = &self.interlock_expr {
                e.write(&mut w);
            }
        }
        if self.tail_flags & 0x08 != 0 {
            if let Some((e, mode)) = &self.aux_expr_pair {
                e.write(&mut w);
                w.u16(*mode);
            }
        }
        if self.tail_flags & 0x10 != 0 {
            if let Some(e) = &self.extra_expr {
                e.write(&mut w);
            }
        }
        w.bstr(&self.aux_bstr);
        self.colors.write(&mut w);
        w.bstr(&self.security_group);
        w.bstr(&self.style_name);
        w.u32(END_MARK);
        if let Some(np) = &self.native_part {
            np.write(&mut w);
        }
        w.o
    }

    pub fn kind(&self) -> SelectorKind {
        SelectorKind::from_u16(self.selector_type)
    }

    /// Clean name of the selector's primary bound variable (if any).
    pub fn variable_name(&self) -> Option<String> {
        self.variable.referenced_vars().into_iter().next()
    }

    /// All variables referenced by the selector's expressions and per-position actions.
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_expr = |e: &Expr| {
            for v in e.referenced_vars() {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        };
        push_expr(&self.variable);
        if let Some(e) = &self.interlock_expr {
            push_expr(e);
        }
        if let Some((e, _)) = &self.aux_expr_pair {
            push_expr(e);
        }
        if let Some(e) = &self.extra_expr {
            push_expr(e);
        }
        if let Some(lists) = &self.position_actions {
            fn visit_actions(ops: &[Action], push: &mut impl FnMut(&Expr)) {
                use super::action::Op;
                for a in ops {
                    match &a.op {
                        Op::BitSet(e) | Op::BitReset(e) | Op::BitToggle(e) | Op::BitMomentaryOn(e) | Op::BitMomentaryOff(e) => push(e),
                        Op::WordSet { dest, value } | Op::WordAdd { dest, value } | Op::WordSubtract { dest, value } => {
                            push(dest);
                            push(value);
                        }
                        Op::PopupOpen { x, y, .. } => {
                            push(x);
                            push(y);
                        }
                        Op::Decision { cond, if_true, if_false } => {
                            push(cond);
                            visit_actions(if_true, push);
                            visit_actions(if_false, push);
                        }
                        Op::Other { exprs, .. } => {
                            for e in exprs {
                                push(e);
                            }
                        }
                        Op::ChangePanel(_) | Op::PreviousPanel | Op::PopupOpenCentered(_) | Op::PopupClose(_) | Op::Script { .. } => {}
                    }
                }
            }
            for ops in lists {
                visit_actions(ops, &mut push_expr);
            }
        }
        out
    }

    /// Total number of actions across all selector positions.
    pub fn action_count(&self) -> usize {
        self.position_actions.as_ref().map(|l| l.iter().map(|ops| ops.len()).sum()).unwrap_or(0)
    }
}
