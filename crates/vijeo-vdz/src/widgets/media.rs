//! Media & hardware-view widgets (following the common header and `0x1CED50DA` marker):
//!
//! - [`JpegViewer`] (`JpegViewer.dll`, v1): Image Capture / JPEG Viewer (`ImageCaptureViewer`).
//! - [`Video`] (`Video.dll`, v1): Live Camera / Movie Video Display (`VideoDisplay`).
//! - [`TabletPart`] (`TabletPart.dll`, v2): Tablet/Hardware panel part (`TabletPart`).
//!
//! Layouts verified directly from `IPersistStream::Load`/`Save` in `JpegViewer.dll`, `Video.dll`,
//! and `TabletPart.dll` and tested byte-for-byte against Vijeo 6.2 SP9 samples.

use super::bin::{Reader, Writer, R};
use super::expr::Expr;

const END_MARK: u32 = 0x1CED_50DA;

pub const GUID_JPEG_VIEWER: &str = "{C1EA5369-C4ED-433D-9057-CCFA2DB2DB5B}";
pub const GUID_VIDEO: &str = "{C49EBE06-AFBE-4FE1-8C39-2A9728A815B2}";
pub const GUID_TABLET_PART: &str = "{3030F383-8DB4-47E6-A77A-1E63AD52D861}";

// ---------------------------------------------------------------------------------------------------------
// JpegViewer (`JpegViewer.dll`, v1)
// ---------------------------------------------------------------------------------------------------------

/// Source mode of a [`JpegViewer`] widget.
#[derive(Debug, Clone, PartialEq)]
pub enum JpegSource {
    /// `display_mode == 1`: static / indexed capture slot (`u16`).
    Indexed(u16),
    /// `display_mode == 2`: dynamic expression (`CExpression`).
    Dynamic(Box<Expr>),
    /// Any other `display_mode` (e.g. `0`): no additional payload.
    Other(u16),
}

/// Class data for a `JpegViewer` (`ImageCaptureViewer`) widget (`JpegViewer.dll`, version 1).
#[derive(Debug, Clone, PartialEq)]
pub struct JpegViewer {
    pub version: u32,
    pub save_flags: u32,
    /// Non-zero when viewer control buttons / options are enabled.
    pub use_control: u8,
    pub source: JpegSource,
    /// Present when `use_control != 0`.
    pub control_option: Option<u16>,
    /// Folder or image name BSTR.
    pub image_name: String,
}

impl JpegViewer {
    pub fn parse(b: &[u8]) -> R<JpegViewer> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 1 {
            return Err(format!("JpegViewer: unsupported version {version}"));
        }
        let save_flags = r.u32()?;
        let use_control = r.u8()?;
        let mode = r.u16()?;
        let source = match mode {
            1 => JpegSource::Indexed(r.u16()?),
            2 => JpegSource::Dynamic(Box::new(Expr::parse(&mut r)?)),
            other => JpegSource::Other(other),
        };
        let control_option = if use_control != 0 { Some(r.u16()?) } else { None };
        let image_name = r.bstr()?;
        let mark = r.u32()?;
        if mark != END_MARK {
            return Err(format!("JpegViewer: expected END_MARK 0x1CED50DA, got {mark:#x}"));
        }
        if r.left() != 0 {
            return Err(format!("JpegViewer: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(JpegViewer { version, save_flags, use_control, source, control_option, image_name })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.save_flags);
        w.u8(self.use_control);
        match &self.source {
            JpegSource::Indexed(id) => {
                w.u16(1);
                w.u16(*id);
            }
            JpegSource::Dynamic(expr) => {
                w.u16(2);
                expr.write(&mut w);
            }
            JpegSource::Other(mode) => {
                w.u16(*mode);
            }
        }
        if self.use_control != 0 {
            w.u16(self.control_option.unwrap_or(0));
        }
        w.bstr(&self.image_name);
        w.u32(END_MARK);
        w.o
    }
}

// ---------------------------------------------------------------------------------------------------------
// Video (`Video.dll`, v1)
// ---------------------------------------------------------------------------------------------------------

/// Payload specific to a [`Video`] widget's `source_type` (`0` = live camera, `1` = movie/file).
#[derive(Debug, Clone, PartialEq)]
pub enum VideoPayload {
    /// `source_type == 1` (movie / recorded video playback).
    Movie {
        /// `mode == 1`: static alias/file BSTR.
        file_alias: Option<String>,
        /// `mode == 2`: dynamic expression.
        source_expr: Option<Box<Expr>>,
        /// Display size / format enum (`[edi + 0x13c]`).
        display_format: u16,
    },
    /// `source_type != 1` (live camera input).
    Live {
        /// Present when `flags & 0x01 != 0`.
        channel_param: Option<u16>,
        /// Present when `flags & 0x02 != 0`.
        control_expr: Option<Box<Expr>>,
        /// Present when `flags & 0x04 != 0` (`CExpression` + `u16`).
        capture: Option<Box<(Expr, u16)>>,
        /// Present when `flags & 0x08 != 0`.
        status_expr: Option<Box<Expr>>,
    },
}

/// Class data for a `Video` (`VideoDisplay`) widget (`Video.dll`, version 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Video {
    pub version: u8,
    pub save_flags: u32,
    /// Bitmask of optional live-video fields: bit0=`channel_param`, bit1=`control_expr`,
    /// bit2=`capture`, bit3=`status_expr`.
    pub flags: u8,
    /// `0` = Live/Camera, `1` = Movie/File.
    pub source_type: u8,
    /// Sub-mode (`1` = static BSTR, `2` = dynamic expression when `source_type == 1`).
    pub mode: u8,
    pub payload: VideoPayload,
}

impl Video {
    pub fn parse(b: &[u8]) -> R<Video> {
        let mut r = Reader::new(b);
        let version = r.u8()?;
        if version != 1 {
            return Err(format!("Video: unsupported version {version}"));
        }
        let save_flags = r.u32()?;
        let flags = r.u8()?;
        let source_type = r.u8()?;
        let mode = r.u8()?;
        let payload = if source_type == 1 {
            let file_alias = if mode == 1 { Some(r.bstr()?) } else { None };
            let source_expr = if mode == 2 { Some(Box::new(Expr::parse(&mut r)?)) } else { None };
            let display_format = r.u16()?;
            VideoPayload::Movie { file_alias, source_expr, display_format }
        } else {
            let channel_param = if (flags & 0x01) != 0 { Some(r.u16()?) } else { None };
            let control_expr = if (flags & 0x02) != 0 { Some(Box::new(Expr::parse(&mut r)?)) } else { None };
            let capture = if (flags & 0x04) != 0 { Some(Box::new((Expr::parse(&mut r)?, r.u16()?))) } else { None };
            let status_expr = if (flags & 0x08) != 0 { Some(Box::new(Expr::parse(&mut r)?)) } else { None };
            VideoPayload::Live { channel_param, control_expr, capture, status_expr }
        };
        let mark = r.u32()?;
        if mark != END_MARK {
            return Err(format!("Video: expected END_MARK 0x1CED50DA, got {mark:#x}"));
        }
        if r.left() != 0 {
            return Err(format!("Video: {} trailing bytes at {:#x}", r.left(), r.p));
        }
        Ok(Video { version, save_flags, flags, source_type, mode, payload })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.version);
        w.u32(self.save_flags);
        w.u8(self.flags);
        w.u8(self.source_type);
        w.u8(self.mode);
        match &self.payload {
            VideoPayload::Movie { file_alias, source_expr, display_format } => {
                if self.mode == 1 {
                    w.bstr(file_alias.as_deref().unwrap_or(""));
                } else if self.mode == 2 {
                    if let Some(expr) = source_expr {
                        expr.write(&mut w);
                    }
                }
                w.u16(*display_format);
            }
            VideoPayload::Live { channel_param, control_expr, capture, status_expr } => {
                if (self.flags & 0x01) != 0 {
                    w.u16(channel_param.unwrap_or(0));
                }
                if (self.flags & 0x02) != 0 {
                    if let Some(expr) = control_expr {
                        expr.write(&mut w);
                    }
                }
                if (self.flags & 0x04) != 0 {
                    if let Some(cap) = capture {
                        cap.0.write(&mut w);
                        w.u16(cap.1);
                    }
                }
                if (self.flags & 0x08) != 0 {
                    if let Some(expr) = status_expr {
                        expr.write(&mut w);
                    }
                }
            }
        }
        w.u32(END_MARK);
        w.o
    }
}

// ---------------------------------------------------------------------------------------------------------
// TabletPart (`TabletPart.dll`, v1..=2)
// ---------------------------------------------------------------------------------------------------------

/// Class data for a `TabletPart` widget (`TabletPart.dll`, version 1..=2).
#[derive(Debug, Clone, PartialEq)]
pub struct TabletPart {
    pub version: u32,
    pub save_flags: u32,
    pub name_or_id: String,
    pub style_primary: String,
    pub style_secondary: String,
    /// Optional trailing embedded style/object bytes before `END_MARK (0x1CED50DA)`.
    pub embedded: Vec<u8>,
}

impl TabletPart {
    pub fn parse(b: &[u8]) -> R<TabletPart> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version == 0 || version > 2 {
            return Err(format!("TabletPart: unsupported version {version}"));
        }
        let save_flags = r.u32()?;
        let name_or_id = r.bstr()?;
        let style_primary = r.bstr()?;
        let style_secondary = r.bstr()?;
        if r.left() < 4 {
            return Err("TabletPart: truncated before END_MARK".into());
        }
        let tail_len = r.left() - 4;
        let embedded = r.bytes(tail_len)?.to_vec();
        let mark = r.u32()?;
        if mark != END_MARK {
            return Err(format!("TabletPart: expected END_MARK 0x1CED50DA, got {mark:#x}"));
        }
        Ok(TabletPart { version, save_flags, name_or_id, style_primary, style_secondary, embedded })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.save_flags);
        w.bstr(&self.name_or_id);
        w.bstr(&self.style_primary);
        w.bstr(&self.style_secondary);
        w.bytes(&self.embedded);
        w.u32(END_MARK);
        w.o
    }
}
