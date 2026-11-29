//! Imagen (`Bitmap.dll`, versión 15, XML `<Image>`): imagen incrustada BMP o EMF (Enhanced Metafile),
//! ruta de archivo original, modo de visualización (Stretch / ProportionalStretch), transparencia y color
//! transparente (BMP y EMF).
//!
//! Verificado byte a byte contra las 124 imágenes reales del corpus (`docs/reference/vd-6.3/corpus/clips/*.bin`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::shapes::Color;

/// GUID de clase de Image (`Bitmap.dll`).
pub const GUID_IMAGE: &str = "{C29C3B73-7AD6-4E52-A271-30A8376E05C2}";
/// GUID antiguo de Image (cabecera v2).
pub const GUID_IMAGE_OLD: &str = "{B926ADF7-AF05-11D2-8CDB-00A0C9A0FF8F}";

/// Marca de 4 bytes que precede al tamaño del payload EMF en `Bitmap.dll` v15.
const EMF_TAG: u32 = 0x0000_746C;

/// Formato de la imagen incrustada en un objeto `Image`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagePayload {
    /// Mapa de bits Windows (`BM…`).
    Bmp(Vec<u8>),
    /// Enhanced Metafile (`ENHMETAHEADER` + registros).
    Emf {
        /// Etiqueta de cabecera (`0x0000746C` en todo el corpus).
        tag: u32,
        data: Vec<u8>,
    },
    /// Sin datos incrustados (`save_flags & 1 == 0`).
    None,
}

impl ImagePayload {
    pub fn format_name(&self) -> &'static str {
        match self {
            ImagePayload::Bmp(_) => "BMP",
            ImagePayload::Emf { .. } => "EMF",
            ImagePayload::None => "None",
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            ImagePayload::Bmp(d) | ImagePayload::Emf { data: d, .. } => d.len(),
            ImagePayload::None => 0,
        }
    }
}

/// Modo de ajuste de la imagen dentro del rectángulo (XML `DisplayMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    ProportionalStretch,
    Stretch,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayMode::ProportionalStretch => "ProportionalStretch",
            DisplayMode::Stretch => "Stretch",
        }
    }
}

/// Datos de clase de un objeto `Image` (`Bitmap.dll`, versión 15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub version: u32,
    /// Ruta original de importación (XML `OriginalFilePath`, o `"Clipboard Enhanced Metafile"`).
    pub original_path: String,
    /// Flags byte 0 (bit 0 = transparencia activada; bit 1 observado en imágenes con filtro/compresión).
    pub trans_flags: u8,
    /// Flags byte 1 (bit 0: `1` = `Stretch`, `0` = `ProportionalStretch`; `0x19` / `0x18` en el corpus).
    pub mode_flags: u8,
    /// Flags byte 2 (bit 3 = `0x08`: `1` = EMF, `0` = BMP; `0x8C` / `0x84` en el corpus).
    pub format_flags: u8,
    /// Flags byte 3 (`0x8C` en EMF, `0x0C` en BMP).
    pub extra_flags: u8,
    /// Campo reservado (`u32`, 0 en todo el corpus).
    pub reserved: u32,
    /// Profundidad de color / bits por píxel (8 o 6 en el corpus).
    pub color_depth: u16,
    /// Color transparente (XML `TransparentColor`, COLORREF `0x00BBGGRR`).
    pub transparent_color: Color,
    /// Banderas de guardado (9 en el portapapeles; bit 0 = imagen incrustada).
    pub save_flags: u32,
    /// Datos binarios incrustados (BMP o EMF).
    pub payload: ImagePayload,
    /// Flags finales (4 bytes: `0x000001C0` con `TransparentColorEMF`, `0x50`/`0x60`/`0` en otros casos).
    pub tail_flags: u32,
    /// Byte intermedio de cola (`0` en el corpus).
    pub tail_byte: u8,
    /// Color transparente EMF (XML `TransparentColorEMF`; `0x00000008` en EMFs con fondo transparente).
    pub emf_transparent_color: Color,
}

impl Image {
    pub fn parse(b: &[u8]) -> R<Image> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 15 {
            return Err(format!("Image: versión {version} no soportada (se esperaba 15)"));
        }
        let original_path = r.bstr()?;
        let trans_flags = r.u8()?;
        let mode_flags = r.u8()?;
        let format_flags = r.u8()?;
        let extra_flags = r.u8()?;
        let reserved = r.u32()?;
        let color_depth = r.u16()?;
        let transparent_color = Color(r.u32()?);
        let save_flags = r.u32()?;

        let is_emf = format_flags & 0x08 != 0;
        let payload = if save_flags & 1 != 0 {
            if is_emf {
                let tag = r.u32()?;
                let n = r.u32()? as usize;
                let data = r.bytes(n)?.to_vec();
                ImagePayload::Emf { tag, data }
            } else {
                let n = r.u32()? as usize;
                let data = r.bytes(n)?.to_vec();
                ImagePayload::Bmp(data)
            }
        } else {
            ImagePayload::None
        };

        let tail_flags = r.u32()?;
        let tail_byte = r.u8()?;
        let emf_transparent_color = Color(r.u32()?);

        if r.left() != 0 {
            return Err(format!("Image: sobran {} bytes en {:#x}", r.left(), r.p));
        }

        Ok(Image {
            version,
            original_path,
            trans_flags,
            mode_flags,
            format_flags,
            extra_flags,
            reserved,
            color_depth,
            transparent_color,
            save_flags,
            payload,
            tail_flags,
            tail_byte,
            emf_transparent_color,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.bstr(&self.original_path);
        w.u8(self.trans_flags);
        w.u8(self.mode_flags);
        w.u8(self.format_flags);
        w.u8(self.extra_flags);
        w.u32(self.reserved);
        w.u16(self.color_depth);
        w.u32(self.transparent_color.0);
        w.u32(self.save_flags);
        if self.save_flags & 1 != 0 {
            match &self.payload {
                ImagePayload::Bmp(data) => {
                    w.u32(data.len() as u32);
                    w.bytes(data);
                }
                ImagePayload::Emf { tag, data } => {
                    w.u32(*tag);
                    w.u32(data.len() as u32);
                    w.bytes(data);
                }
                ImagePayload::None => {
                    if self.format_flags & 0x08 != 0 {
                        w.u32(EMF_TAG);
                    }
                    w.u32(0);
                }
            }
        }
        w.u32(self.tail_flags);
        w.u8(self.tail_byte);
        w.u32(self.emf_transparent_color.0);
        w.o
    }

    /// Si la transparencia está habilitada (bit 0 de `trans_flags`).
    pub fn transparency_enabled(&self) -> bool {
        self.trans_flags & 1 != 0
    }

    /// Modo de ajuste (`Stretch` si bit 0 de `mode_flags` es 1, si no `ProportionalStretch`).
    pub fn display_mode(&self) -> DisplayMode {
        if self.mode_flags & 1 != 0 {
            DisplayMode::Stretch
        } else {
            DisplayMode::ProportionalStretch
        }
    }

    /// Si la imagen es un metaarchivo EMF.
    pub fn is_emf(&self) -> bool {
        self.format_flags & 0x08 != 0
    }

    /// Nombre de archivo (último componente de `original_path`, o `original_path` entero si no tiene separadores).
    pub fn resource_name(&self) -> &str {
        self.original_path.rsplit(['\\', '/']).next().unwrap_or(&self.original_path)
    }
}
