//! Lista / visor de mensajes nativo (`NativeList.dll`, versión 3, XML `<MessageDisplay>`):
//! muestra texto/color según el valor de una variable entera, referenciando recursos de texto y color
//! (`TextResourceID`, `ColorResourceID`) y una parte nativa (`DD00001`…).
//!
//! Verificado byte a byte contra las 4 listas nativas reales del corpus (`LXM28.bin`, `PK_Parameters.bin`).
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorLibrary, ImageLibrary, TextLibrary};

/// GUID de clase de NativeList (`NativeList.dll`).
pub const GUID_NATIVE_LIST: &str = "{23969996-F01C-4DEA-9110-6EF30136B91D}";

const END_MARK: u32 = 0x1CED_50DA;

/// Cabecera `CNativePart` incrustada al principio de `NativeList` (`part_type = 0x100`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListNativePart {
    pub style_name: String,
    pub part_type: u32,
    pub label_type: u32,
    pub visibility: u32,
    pub v1c: u32,
    pub blink_type: u32,
    /// Cuerpo de 16 bytes (4 × `u32`) + 1 byte específico del estilo de lista (`part_type = 0x100`).
    pub body_u32: [u32; 4],
    pub body_tail: u8,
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
        let body_tail = r.u8()?;
        Ok(ListNativePart { style_name, part_type, label_type, visibility, v1c, blink_type, body_u32, body_tail })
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
        w.u8(self.body_tail);
    }
}

/// Datos de clase de un `NativeList` (`NativeList.dll`, versión 3, XML `<MessageDisplay>`).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeList {
    pub version: u8,
    pub save_flags: u32,
    pub part: ListNativePart,
    pub color_library: Option<ColorLibrary>,
    pub text_library: Option<TextLibrary>,
    pub image_library: Option<ImageLibrary>,
    /// Nombre del recurso de colores (XML `ColorResourceID`).
    pub color_resource_id: String,
    /// Nombre del recurso de textos (XML `TextResourceID`).
    pub text_resource_id: String,
    /// Expresión de la variable índice (XML `Variable`).
    pub variable: Expr,
    /// Número de estados configurados (XML `NumOfStates`).
    pub num_states: u16,
    pub direction: u8,
    /// Alineación horizontal (0 Left, 1 Center, 2 Right).
    pub h_align: u8,
    /// Alineación vertical (0 Top, 1 Middle, 2 Bottom).
    pub v_align: u8,
    /// Flags de opciones (interlock / hold delay / blink / input mode) y datos opcionales antes de `security_group`.
    pub options_raw: Vec<u8>,
    /// Grupo de seguridad (XML `SecurityGroup`).
    pub security_group: String,
}

impl NativeList {
    pub fn parse(b: &[u8]) -> R<NativeList> {
        let mut r = Reader::new(b);
        let version = r.u8()?;
        if version != 3 {
            return Err(format!("NativeList: versión {version} no soportada (se esperaba 3)"));
        }
        let save_flags = r.u32()?;
        let part = ListNativePart::parse(&mut r)?;
        let color_library = if r.u8()? != 0 { Some(ColorLibrary::parse(&mut r)?) } else { None };
        let text_library = if r.u8()? != 0 { Some(TextLibrary::parse(&mut r)?) } else { None };
        let image_library = if r.u8()? != 0 { Some(ImageLibrary::parse(&mut r)?) } else { None };
        let color_resource_id = r.bstr()?;
        let text_resource_id = r.bstr()?;
        let variable = Expr::parse(&mut r)?;
        let num_states = r.u16()?;
        let direction = r.u8()?;
        let h_align = r.u8()?;
        let v_align = r.u8()?;

        // La cola acaba en `security_group: BSTR` + `END_MARK (0x1CED50DA)`.
        // Leemos desde la posición actual hasta el final y separamos `options_raw`, `security_group` y `END_MARK`.
        let rem = r.bytes(r.left())?;
        if rem.len() < 8 {
            return Err(format!("NativeList: cola demasiado corta ({} B)", rem.len()));
        }
        let mark = u32::from_le_bytes(rem[rem.len() - 4..].try_into().unwrap());
        if mark != END_MARK {
            return Err(format!("NativeList: marca final {mark:#x} != {END_MARK:#x}"));
        }
        let before_mark = &rem[..rem.len() - 4];
        // Localizamos el último BSTR válido que acaba justo en `before_mark.len()`.
        let (options_raw, security_group) = split_trailing_bstr(before_mark)?;

        Ok(NativeList {
            version,
            save_flags,
            part,
            color_library,
            text_library,
            image_library,
            color_resource_id,
            text_resource_id,
            variable,
            num_states,
            direction,
            h_align,
            v_align,
            options_raw,
            security_group,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(self.version);
        w.u32(self.save_flags);
        self.part.write(&mut w);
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
        match &self.image_library {
            Some(i) => {
                w.u8(1);
                i.write(&mut w);
            }
            None => w.u8(0),
        }
        w.bstr(&self.color_resource_id);
        w.bstr(&self.text_resource_id);
        self.variable.write(&mut w);
        w.u16(self.num_states);
        w.u8(self.direction);
        w.u8(self.h_align);
        w.u8(self.v_align);
        w.bytes(&self.options_raw);
        w.bstr(&self.security_group);
        w.u32(END_MARK);
        w.o
    }

    /// Nombre limpio de la variable vinculada (sin prefijo `TagDB.`).
    pub fn variable_name(&self) -> Option<String> {
        if let Some(first) = self.variable.lists[0].lines().find(|l| !l.trim().is_empty()) {
            return Some(first.trim().to_owned());
        }
        let s = self.variable.compiled.trim();
        if s.is_empty() {
            return None;
        }
        Some(s.strip_prefix("TagDB.").unwrap_or(s).to_owned())
    }
}

/// Separa el `BSTR` final (`security_group`) de los bytes previos (`options_raw`).
fn split_trailing_bstr(b: &[u8]) -> R<(Vec<u8>, String)> {
    // Buscamos el offset más cercano al final que sea un BSTR completo hasta `b.len()`.
    for off in (0..=b.len().saturating_sub(6)).rev() {
        let n = u32::from_le_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        if n >= 2 && n.is_multiple_of(2) && off + 4 + n == b.len() {
            let mut r = Reader::at(b, off);
            if let Ok(s) = r.bstr() {
                if r.left() == 0 {
                    return Ok((b[..off].to_vec(), s));
                }
            }
        }
    }
    Err("NativeList: no se encontró el BSTR final SecurityGroup".into())
}
