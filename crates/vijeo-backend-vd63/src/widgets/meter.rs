//! Medidor de aguja (`Meter.dll`, versión 3, XML `<Meter>`): muestra una variable analógica sobre un dial
//! circular con ángulos de inicio/fin, pivote y radio (`f32`), divisiones principales y secundarias, aguja,
//! etiquetas (`LabelStorage`), tabla de colores (`ColorBlock`) y estilo nativo (`Meter_0002`…).
//!
//! Verificado byte a byte contra `docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF`.
#![allow(dead_code)]

use super::bargraph::bar_col;
use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorBlock, LabelStorage};

/// GUID de clase de Meter (`Meter.dll`).
pub const GUID_METER: &str = "{EA3D9D75-06D9-416C-B794-7E520FD73B7A}";

const END_MARK: u32 = 0x1CED_50DA;

/// Columnas de color de `Meter` (mismo esquema que `BarGraph`: fila 1 = Normal).
pub mod meter_col {
    pub use super::bar_col::{BACK_COLOR, BORDER_COLOR, FRAME_COLOR, PLATE_COLOR, SCALE_COLOR, TEXT_COLOR};
    /// Color de la aguja / indicador (`0x107`).
    pub const NEEDLE_COLOR: u32 = super::bar_col::BAR_COLOR;
}

/// Datos de clase de un `Meter` (`Meter.dll`, versión 3).
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    pub version: u32,
    /// Banderas de guardado (0 en `.SwxCF`, bit 0 = textos/bibliotecas incrustados en portapapeles).
    pub save_flags: u8,
    pub header_flag: u8,
    /// Expresión de la variable analógica mostrada.
    pub variable: Expr,
    /// Bandera tras `variable` (`0x0E` en el corpus).
    pub var_flag: u8,
    /// Expresión del valor mínimo del rango (por defecto `"0"`).
    pub min_expr: Expr,
    /// Expresión del valor máximo del rango (por defecto `"100"`).
    pub max_expr: Expr,
    /// Banderas de visualización del dial (`0x0F` en el corpus).
    pub meter_flags: u8,
    /// Dirección del barrido (0 = Antihorario, 1 = Horario).
    pub direction: u8,
    /// Ángulo de inicio del dial en grados (225° por defecto).
    pub start_angle: u16,
    /// Ángulo final del dial en grados (315° por defecto).
    pub end_angle: u16,
    /// Divisiones principales de la escala (10 por defecto).
    pub major_divisions: u8,
    /// Divisiones secundarias / marcas totales (30 por defecto).
    pub minor_divisions: u8,
    /// Estilo de la aguja (1 por defecto).
    pub needle_style: u8,
    /// Estilo de la escala (2 por defecto).
    pub scale_style: u8,
    /// Longitud relativa de la aguja en porcentaje (50 por defecto).
    pub needle_length_pct: u8,
    pub needle_flags: u8,
    /// Radio del arco de escala en píxeles (`f32`).
    pub radius: f32,
    /// Coordenada X del pivote de la aguja en coordenadas del panel (`f32`).
    pub center_x: f32,
    /// Coordenada Y del pivote de la aguja en coordenadas del panel (`f32`).
    pub center_y: f32,
    /// Bloque intermedio de escala/imagen (19 bytes; incluye clave transparente `0x007B08FF`).
    pub scale_extra: [u8; 19],
    /// Almacén de etiquetas de la escala (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Parámetros de escala/tick tras `LabelStorage` (8 bytes).
    pub post_label: [u8; 8],
    /// Expresión auxiliar de paso/habilitación (por defecto `"1"`).
    pub scale_expr: Expr,
    /// Cadena auxiliar previa al bloque de colores.
    pub aux_bstr: String,
    /// Tabla de colores de placa, marco, aguja y bandas de alarma (`CColorLibrary`, 7 filas).
    pub colors: ColorBlock,
    /// Grupo de seguridad (`SecurityGroup`).
    pub security_group: String,
    /// Nombre del estilo nativo (p. ej. `"Meter_0002"`).
    pub style_name: String,
}

fn expr_var_name(e: &Expr) -> Option<String> {
    if let Some(first) = e.lists[0].lines().find(|l| !l.trim().is_empty()) {
        return Some(first.trim().to_owned());
    }
    let s = e.compiled.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(v) = s.strip_prefix("TagDB.") {
        let v = v.split('.').next().unwrap_or(v).trim();
        if !v.is_empty() {
            return Some(v.to_owned());
        }
    }
    None
}

impl Meter {
    pub fn parse(b: &[u8]) -> R<Meter> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("Meter: versión {version} no soportada (se esperaba 3)"));
        }
        let save_flags = r.u8()?;
        let header_flag = r.u8()?;
        let variable = Expr::parse(&mut r)?;
        let var_flag = r.u8()?;
        let min_expr = Expr::parse(&mut r)?;
        let max_expr = Expr::parse(&mut r)?;
        let meter_flags = r.u8()?;
        let direction = r.u8()?;
        let start_angle = r.u16()?;
        let end_angle = r.u16()?;
        let major_divisions = r.u8()?;
        let minor_divisions = r.u8()?;
        let needle_style = r.u8()?;
        let scale_style = r.u8()?;
        let needle_length_pct = r.u8()?;
        let needle_flags = r.u8()?;
        let radius = r.f32()?;
        let center_x = r.f32()?;
        let center_y = r.f32()?;
        let scale_extra: [u8; 19] = r.bytes(19)?.try_into().unwrap();
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let post_label: [u8; 8] = r.bytes(8)?.try_into().unwrap();
        let scale_expr = Expr::parse(&mut r)?;
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "Meter END_MARK")?;
        if r.left() != 0 {
            return Err(format!("Meter: sobran {} bytes en {:#x}", r.left(), r.p));
        }
        Ok(Meter {
            version,
            save_flags,
            header_flag,
            variable,
            var_flag,
            min_expr,
            max_expr,
            meter_flags,
            direction,
            start_angle,
            end_angle,
            major_divisions,
            minor_divisions,
            needle_style,
            scale_style,
            needle_length_pct,
            needle_flags,
            radius,
            center_x,
            center_y,
            scale_extra,
            labels,
            post_label,
            scale_expr,
            aux_bstr,
            colors,
            security_group,
            style_name,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u8(self.save_flags);
        w.u8(self.header_flag);
        self.variable.write(&mut w);
        w.u8(self.var_flag);
        self.min_expr.write(&mut w);
        self.max_expr.write(&mut w);
        w.u8(self.meter_flags);
        w.u8(self.direction);
        w.u16(self.start_angle);
        w.u16(self.end_angle);
        w.u8(self.major_divisions);
        w.u8(self.minor_divisions);
        w.u8(self.needle_style);
        w.u8(self.scale_style);
        w.u8(self.needle_length_pct);
        w.u8(self.needle_flags);
        w.f32(self.radius);
        w.f32(self.center_x);
        w.f32(self.center_y);
        w.bytes(&self.scale_extra);
        self.labels.write(&mut w);
        w.bytes(&self.post_label);
        self.scale_expr.write(&mut w);
        w.bstr(&self.aux_bstr);
        self.colors.write(&mut w);
        w.bstr(&self.security_group);
        w.bstr(&self.style_name);
        w.u32(END_MARK);
        w.o
    }

    /// Nombre limpio de la variable principal del medidor (si está enlazada).
    pub fn variable_name(&self) -> Option<String> {
        expr_var_name(&self.variable)
    }

    /// Todas las variables referenciadas en las expresiones del widget (`variable`, `min_expr`, `max_expr`, `scale_expr`).
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in [&self.variable, &self.min_expr, &self.max_expr, &self.scale_expr] {
            if let Some(v) = expr_var_name(e) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Valor mínimo de la escala (texto de `min_expr`).
    pub fn min_text(&self) -> &str {
        if !self.min_expr.raw.is_empty() {
            &self.min_expr.raw
        } else {
            &self.min_expr.compiled
        }
    }

    /// Valor máximo de la escala (texto de `max_expr`).
    pub fn max_text(&self) -> &str {
        if !self.max_expr.raw.is_empty() {
            &self.max_expr.raw
        } else {
            &self.max_expr.compiled
        }
    }

    /// Color de la fila Normal (`row == 1`) para una columna (`meter_col::*`).
    pub fn normal_color(&self, col: u32) -> Option<u32> {
        self.colors.library.as_ref()?.row(1)?.color(col)
    }

    pub fn needle_color(&self) -> Option<u32> {
        self.normal_color(meter_col::NEEDLE_COLOR)
    }

    pub fn plate_color(&self) -> Option<u32> {
        self.normal_color(meter_col::PLATE_COLOR)
    }

    pub fn frame_color(&self) -> Option<u32> {
        self.normal_color(meter_col::FRAME_COLOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use std::io::Read;

    #[test]
    fn roundtrip_corpus_analogicalarm_meter() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF");
        if !path.exists() {
            return;
        }
        let buf = std::fs::read(&path).unwrap();
        let mut cfb = cfb::CompoundFile::open(std::io::Cursor::new(buf)).unwrap();
        let mut go = Vec::new();
        cfb.open_stream("/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/GraphicalObject")
            .unwrap()
            .read_to_end(&mut go)
            .unwrap();
        let panel = PanelObjects::parse(&go).unwrap();
        let (_, node) = panel.objects.iter().find(|(_, n)| n.kind() == "Meter").expect("Meter01");
        assert_eq!(node.guid(), GUID_METER);
        let mut m = Meter::parse(node.class_data()).unwrap();
        assert_eq!(m.write(), node.class_data(), "Meter byte-for-byte roundtrip");
        assert_eq!(m.version, 3);
        assert_eq!(m.style_name, "Meter_0002");
        assert_eq!(m.min_text(), "0");
        assert_eq!(m.max_text(), "100");
        assert_eq!(m.start_angle, 225);
        assert_eq!(m.end_angle, 315);
        assert_eq!(m.major_divisions, 10);
        assert_eq!(m.minor_divisions, 30);
        assert!((m.radius - 46.5).abs() < 1e-4);
        assert!((m.center_x - 519.5).abs() < 1e-4);
        assert_eq!(m.needle_color(), Some(0x00FF_0000));
        assert_eq!(m.plate_color(), Some(0x00FF_FFFF));
        assert_eq!(m.frame_color(), Some(0x0070_7070));
        assert_eq!(m.variable_name(), None);

        // Bind a variable and verify roundtrip + extraction.
        m.variable = Expr::float_value("Motor.Speed");
        let re = Meter::parse(&m.write()).unwrap();
        assert_eq!(re.variable_name().as_deref(), Some("Motor.Speed"));
        assert_eq!(re.variables(), vec!["Motor.Speed"]);
    }
}
