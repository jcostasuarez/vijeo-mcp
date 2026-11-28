//! Gráfico de barras (`BarGraph.dll`, versión 3, XML `<BarGraph>`): muestra una variable analógica como
//! barra proporcional entre un rango mínimo y máximo (`Expr`), con dirección, divisiones de escala, zonas de
//! alarma, etiquetas (`LabelStorage`), tabla de colores (`ColorBlock`) y estilo nativo (`BarGraph_0001`…).
//!
//! Verificado byte a byte contra `docs/reference/vd-6.3/corpus/analogicalarm/analogicalarm.SwxCF`.
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::hmi::{ColorBlock, LabelStorage};

/// GUID de clase de BarGraph (`BarGraph.dll`).
pub const GUID_BAR_GRAPH: &str = "{1231AE6C-E4DB-415C-B71B-086B3BC2788B}";

const END_MARK: u32 = 0x1CED_50DA;

/// Columnas de color observadas en la tabla `ColorBlock` de `BarGraph` / `Meter` (fila 1 = Normal).
pub mod bar_col {
    pub const PLATE_COLOR: u32 = 0x100;
    pub const SCALE_COLOR: u32 = 0x101;
    pub const BACK_COLOR: u32 = 0x102;
    pub const FRAME_COLOR: u32 = 0x104;
    pub const BORDER_COLOR: u32 = 0x105;
    pub const TEXT_COLOR: u32 = 0x106;
    pub const BAR_COLOR: u32 = 0x107;
}

/// Dirección / orientación de crecimiento de la barra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarDirection {
    Left,
    Right,
    Up,
    Down,
    Other(u16),
}

impl BarDirection {
    pub fn from_u16(v: u16) -> BarDirection {
        match v {
            0 => BarDirection::Left,
            1 => BarDirection::Right,
            2 => BarDirection::Up,
            3 => BarDirection::Down,
            o => BarDirection::Other(o),
        }
    }

    pub fn to_u16(self) -> u16 {
        match self {
            BarDirection::Left => 0,
            BarDirection::Right => 1,
            BarDirection::Up => 2,
            BarDirection::Down => 3,
            BarDirection::Other(o) => o,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BarDirection::Left => "Left",
            BarDirection::Right => "Right",
            BarDirection::Up => "Up",
            BarDirection::Down => "Down",
            BarDirection::Other(_) => "Other",
        }
    }
}

/// Datos de clase de un `BarGraph` (`BarGraph.dll`, versión 3).
#[derive(Debug, Clone, PartialEq)]
pub struct BarGraph {
    pub version: u32,
    /// Banderas de guardado (0 en `.SwxCF`, bit 0 = bibliotecas/textos incrustados en portapapeles).
    pub save_flags: u8,
    /// Banderas de configuración/estilo en cabecera (`0xEC` en el corpus).
    pub style_flags: u8,
    pub reserved_hdr: u16,
    /// Expresión de la variable analógica mostrada.
    pub variable: Expr,
    /// Expresión del valor mínimo del rango (por defecto `"0"`).
    pub min_expr: Expr,
    /// Expresión del valor máximo del rango (por defecto `"100"`).
    pub max_expr: Expr,
    /// Dirección de crecimiento de la barra (`BarDirection`: 2 = Up en vertical).
    pub direction: u16,
    /// Tipo / estilo de barra (3 en el corpus).
    pub bar_style: u16,
    pub display_mode: u16,
    /// Divisiones principales de la escala (10 por defecto).
    pub major_divisions: u16,
    /// Porcentaje de anchura de barra (70 por defecto).
    pub bar_width_pct: u16,
    /// Divisiones secundarias / subdivisiones.
    pub minor_divisions: u16,
    pub scale_flags: u8,
    /// Modo de zonas de alarma / color.
    pub alarm_mode: u16,
    /// Umbral inferior porcentual (50 por defecto).
    pub alarm_low: u16,
    pub alarm_low_flag: u16,
    /// Umbral superior porcentual (50 por defecto).
    pub alarm_high: u16,
    pub alarm_high_flag: u16,
    /// Bloque intermedio de configuración de escala/imagen (18 bytes; incluye clave transparente `0x007B08FF`).
    pub scale_extra: [u8; 18],
    /// Almacén de etiquetas de la escala (`CLabelStorage`).
    pub labels: LabelStorage,
    /// Parámetros de escala/tick tras `LabelStorage` (10 bytes).
    pub post_label: [u8; 10],
    /// Expresión auxiliar de paso/habilitación (por defecto `"1"`).
    pub scale_expr: Expr,
    /// Cadena auxiliar previa al bloque de colores.
    pub aux_bstr: String,
    /// Tabla de colores de placa, marco, barra y bandas de alarma (`CColorLibrary`, 7 filas).
    pub colors: ColorBlock,
    /// Grupo de seguridad (`SecurityGroup`).
    pub security_group: String,
    /// Nombre del estilo nativo (p. ej. `"BarGraph_0001"`).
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

impl BarGraph {
    pub fn parse(b: &[u8]) -> R<BarGraph> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("BarGraph: versión {version} no soportada (se esperaba 3)"));
        }
        let save_flags = r.u8()?;
        let style_flags = r.u8()?;
        let reserved_hdr = r.u16()?;
        let variable = Expr::parse(&mut r)?;
        let min_expr = Expr::parse(&mut r)?;
        let max_expr = Expr::parse(&mut r)?;
        let direction = r.u16()?;
        let bar_style = r.u16()?;
        let display_mode = r.u16()?;
        let major_divisions = r.u16()?;
        let bar_width_pct = r.u16()?;
        let minor_divisions = r.u16()?;
        let scale_flags = r.u8()?;
        let alarm_mode = r.u16()?;
        let alarm_low = r.u16()?;
        let alarm_low_flag = r.u16()?;
        let alarm_high = r.u16()?;
        let alarm_high_flag = r.u16()?;
        let scale_extra: [u8; 18] = r.bytes(18)?.try_into().unwrap();
        let labels = LabelStorage::parse(&mut r, save_flags as u32)?;
        let post_label: [u8; 10] = r.bytes(10)?.try_into().unwrap();
        let scale_expr = Expr::parse(&mut r)?;
        let aux_bstr = r.bstr()?;
        let colors = ColorBlock::parse(&mut r)?;
        let security_group = r.bstr()?;
        let style_name = r.bstr()?;
        r.expect_u32(END_MARK, "BarGraph END_MARK")?;
        if r.left() != 0 {
            return Err(format!("BarGraph: sobran {} bytes en {:#x}", r.left(), r.p));
        }
        Ok(BarGraph {
            version,
            save_flags,
            style_flags,
            reserved_hdr,
            variable,
            min_expr,
            max_expr,
            direction,
            bar_style,
            display_mode,
            major_divisions,
            bar_width_pct,
            minor_divisions,
            scale_flags,
            alarm_mode,
            alarm_low,
            alarm_low_flag,
            alarm_high,
            alarm_high_flag,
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
        w.u8(self.style_flags);
        w.u16(self.reserved_hdr);
        self.variable.write(&mut w);
        self.min_expr.write(&mut w);
        self.max_expr.write(&mut w);
        w.u16(self.direction);
        w.u16(self.bar_style);
        w.u16(self.display_mode);
        w.u16(self.major_divisions);
        w.u16(self.bar_width_pct);
        w.u16(self.minor_divisions);
        w.u8(self.scale_flags);
        w.u16(self.alarm_mode);
        w.u16(self.alarm_low);
        w.u16(self.alarm_low_flag);
        w.u16(self.alarm_high);
        w.u16(self.alarm_high_flag);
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

    /// Dirección tipada de crecimiento de la barra.
    pub fn bar_direction(&self) -> BarDirection {
        BarDirection::from_u16(self.direction)
    }

    /// Nombre limpio de la variable principal del gráfico de barras (si está enlazada).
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

    /// Color de la fila Normal (`row == 1`) para una columna (`bar_col::*`).
    pub fn normal_color(&self, col: u32) -> Option<u32> {
        self.colors.library.as_ref()?.row(1)?.color(col)
    }

    pub fn bar_color(&self) -> Option<u32> {
        self.normal_color(bar_col::BAR_COLOR)
    }

    pub fn plate_color(&self) -> Option<u32> {
        self.normal_color(bar_col::PLATE_COLOR)
    }

    pub fn frame_color(&self) -> Option<u32> {
        self.normal_color(bar_col::FRAME_COLOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::PanelObjects;
    use std::io::Read;

    #[test]
    fn roundtrip_corpus_analogicalarm_bargraph() {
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
        let (_, node) = panel.objects.iter().find(|(_, n)| n.kind() == "BarGraph").expect("BarGraph01");
        assert_eq!(node.guid(), GUID_BAR_GRAPH);
        let mut bg = BarGraph::parse(node.class_data()).unwrap();
        assert_eq!(bg.write(), node.class_data(), "BarGraph byte-for-byte roundtrip");
        assert_eq!(bg.version, 3);
        assert_eq!(bg.style_name, "BarGraph_0001");
        assert_eq!(bg.min_text(), "0");
        assert_eq!(bg.max_text(), "100");
        assert_eq!(bg.bar_direction(), BarDirection::Up);
        assert_eq!(bg.major_divisions, 10);
        assert_eq!(bg.bar_width_pct, 70);
        assert_eq!(bg.bar_color(), Some(0x00FF_0000));
        assert_eq!(bg.plate_color(), Some(0x00FF_FFFF));
        assert_eq!(bg.frame_color(), Some(0x0070_7070));
        assert_eq!(bg.variable_name(), None);

        // Bind a variable and verify roundtrip + extraction.
        bg.variable = Expr::int_value("Tank.Level");
        let re = BarGraph::parse(&bg.write()).unwrap();
        assert_eq!(re.variable_name().as_deref(), Some("Tank.Level"));
        assert_eq!(re.variables(), vec!["Tank.Level"]);
    }
}
