//! Gráfico de tendencias (`TrendGraph.dll`, versión 3, XML `<TrendGraph>`): configuración de ejes,
//! muestreo, rangos y los 8 canales con sus expresiones de variable y estilo de línea.
//!
//! Verificado byte a byte contra `docs/reference/vd-6.3/corpus/clips/PK_Trace.bin` y `Packaging_TempCtrl_HW_M221.vxml`.
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::{raw_ref, Expr};
use super::shapes::Color;

/// GUID de clase de TrendGraph (`TrendGraph.dll`).
pub const GUID_TREND_GRAPH: &str = "{7C30E94E-FE74-483D-A082-4E5636774390}";

/// Número fijo de canales serializados en `TrendGraph` v3.
pub const CHANNEL_COUNT: usize = 8;

/// Paleta por defecto de colores de línea (COLORREF `0x00BBGGRR`) para los 8 canales.
pub const DEFAULT_CHANNEL_COLORS: [u32; CHANNEL_COUNT] = [
    0x0000_00FF, // #FF0000 rojo
    0x0000_FF00, // #00FF00 verde
    0x00FF_8000, // #0080FF azul
    0x0000_FFFF, // #FFFF00 amarillo
    0x00FF_00FF, // #FF00FF magenta
    0x00FF_FF00, // #00FFFF cian
    0x0000_80FF, // #FF8000 naranja
    0x00FF_FFFF, // #FFFFFF blanco
];

/// Bloque de layout/etiqueta del eje de datos de Vijeo 6.3 (`PK_Trace.bin`, 51 bytes).
const DEFAULT_AXIS_LABEL_BLOCK: [u8; 51] = [
    37, 0, 0, 0, // plot left (37 px)
    3, 0, 0, 0, // plot top (3 px)
    232, 1, 0, 0, // plot width (488 px para width=521)
    54, 1, 0, 0, // plot height (310 px para height=320)
    13, 0, 0, 0, // font height (GPFontModern8x13)
    9, 0, 0, 0, // font face
    8, 0, 0, 0, // font width
    255, 255, // label enabled (0xFFFF)
    0, 0, 0, 0, // text color (black)
    0, 0, // decimals (0)
    1, 0, 0, 0, // spacing (1)
    3, 0, 104, 0, 0, 0, 1, 0, 0, 0, 0,
];

/// Estilo de línea/relleno de un canal (`<Color LineForeColor BackColor LineBlink BackBlink LineWidth LineStyle FillPattern>`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelStyle {
    pub version: u32,
    pub flags: u16,
    pub line_fore_color: Color,
    pub back_color: Color,
    pub line_blink: u16,
    pub back_blink: u16,
    pub line_width: f64,
    pub line_style: u32,
    pub reserved1: u32,
    pub fill_pattern: u16,
    pub min_val: f64,
    pub max_val: f64,
}

impl ChannelStyle {
    fn parse(r: &mut Reader) -> R<ChannelStyle> {
        Ok(ChannelStyle {
            version: r.u32()?,
            flags: r.u16()?,
            line_fore_color: Color(r.u32()?),
            back_color: Color(r.u32()?),
            line_blink: r.u16()?,
            back_blink: r.u16()?,
            line_width: r.f64()?,
            line_style: r.u32()?,
            reserved1: r.u32()?,
            fill_pattern: r.u16()?,
            min_val: r.f64()?,
            max_val: r.f64()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.flags);
        w.u32(self.line_fore_color.0);
        w.u32(self.back_color.0);
        w.u16(self.line_blink);
        w.u16(self.back_blink);
        w.f64(self.line_width);
        w.u32(self.line_style);
        w.u32(self.reserved1);
        w.u16(self.fill_pattern);
        w.f64(self.min_val);
        w.f64(self.max_val);
    }
}

/// Un canal del gráfico de tendencias (XML `<Channel ChannelIndex="1..8">`).
#[derive(Debug, Clone, PartialEq)]
pub struct TrendChannel {
    pub version: u32,
    /// `0xFFFF` si el canal está habilitado, `0` si está inactivo.
    pub enabled: u16,
    pub mark: u16,
    pub base_line: u16,
    /// 0 = Line, etc.
    pub display_format: u16,
    /// Expresión de la variable del canal.
    pub variable: Expr,
    pub pre_style: u32,
    /// Estilo principal de la curva.
    pub style: ChannelStyle,
    /// Estilo secundario (línea base / marcado).
    pub secondary_style: ChannelStyle,
    pub tail: u32,
}

impl TrendChannel {
    fn parse(r: &mut Reader) -> R<TrendChannel> {
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("TrendChannel: versión {version} no soportada en {:#x}", r.p - 4));
        }
        let enabled = r.u16()?;
        let mark = r.u16()?;
        let base_line = r.u16()?;
        let display_format = r.u16()?;
        let variable = Expr::parse(r)?;
        let pre_style = r.u32()?;
        let style = ChannelStyle::parse(r)?;
        let secondary_style = ChannelStyle::parse(r)?;
        let tail = r.u32()?;
        Ok(TrendChannel { version, enabled, mark, base_line, display_format, variable, pre_style, style, secondary_style, tail })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.enabled);
        w.u16(self.mark);
        w.u16(self.base_line);
        w.u16(self.display_format);
        self.variable.write(w);
        w.u32(self.pre_style);
        self.style.write(w);
        self.secondary_style.write(w);
        w.u32(self.tail);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled != 0
    }

    /// Nombre de la variable configurada en este canal (si está habilitado y tiene expresión).
    pub fn variable_name(&self) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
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

/// Escala o cuadrícula de un eje (`DataAxisScale`, `DataAxisGridLine`, `TimeAxisScale`, `TimeAxisGridLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxisStyle {
    pub version: u32,
    pub enabled: u16,
    pub divisions_or_count: u32,
    pub spacing: u32,
    pub line_color: Color,
    pub flags: u32,
}

impl AxisStyle {
    fn parse(r: &mut Reader) -> R<AxisStyle> {
        let version = r.u32()?;
        if version != 4 {
            return Err(format!("TrendGraph AxisStyle: versión {version} en {:#x}", r.p - 4));
        }
        Ok(AxisStyle {
            version,
            enabled: r.u16()?,
            divisions_or_count: r.u32()?,
            spacing: r.u32()?,
            line_color: Color(r.u32()?),
            flags: r.u32()?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.version);
        w.u16(self.enabled);
        w.u32(self.divisions_or_count);
        w.u32(self.spacing);
        w.u32(self.line_color.0);
        w.u32(self.flags);
    }
}

/// Datos de clase de un `TrendGraph` (`TrendGraph.dll`, versión 3).
#[derive(Debug, Clone, PartialEq)]
pub struct TrendGraph {
    pub version: u32,
    pub description: String,
    pub plate_color: Color,
    pub border_color: Color,
    pub graph_type: u16,
    pub reserved0: u16,
    pub reserved1: u16,
    /// Dirección del desplazamiento (0 = Right, 1 = Left…).
    pub direction: u16,
    /// Ubicación del eje de datos (2 = Left…).
    pub data_location: u16,
    /// Ubicación del eje de tiempo (1 = Bottom…).
    pub time_location: u16,
    /// Número de muestras (XML `NumOfSamples`).
    pub num_samples: u16,
    /// Paso en píxeles (XML `Pitch`).
    pub pitch: u16,
    /// Desplazamiento en muestras (XML `Scroll`).
    pub scroll: u16,
    pub enable_trigger_clear: u16,
    pub trigger_clear: Expr,
    pub value_range_from: f64,
    pub value_range_to: f64,
    pub display_range_min: f64,
    pub display_range_max: f64,
    /// Bloque de layout y etiqueta del eje de datos (51 bytes en v3: dimensiones del área de trazado,
    /// fuente del eje, color de texto, decimales y espaciado).
    pub axis_label_block: [u8; 51],
    pub data_axis_scale: AxisStyle,
    pub data_axis_grid: AxisStyle,
    pub time_axis_scale: AxisStyle,
    pub time_axis_grid: AxisStyle,
    /// Los 8 canales del gráfico.
    pub channels: Vec<TrendChannel>,
}

impl TrendGraph {
    pub fn parse(b: &[u8]) -> R<TrendGraph> {
        let mut r = Reader::new(b);
        let version = r.u32()?;
        if version != 3 {
            return Err(format!("TrendGraph: versión {version} no soportada (se esperaba 3)"));
        }
        let description = r.bstr()?;
        let plate_color = Color(r.u32()?);
        let border_color = Color(r.u32()?);
        let graph_type = r.u16()?;
        let reserved0 = r.u16()?;
        let reserved1 = r.u16()?;
        let direction = r.u16()?;
        let data_location = r.u16()?;
        let time_location = r.u16()?;
        let num_samples = r.u16()?;
        let pitch = r.u16()?;
        let scroll = r.u16()?;
        let enable_trigger_clear = r.u16()?;
        let trigger_clear = Expr::parse(&mut r)?;
        let value_range_from = r.f64()?;
        let value_range_to = r.f64()?;
        let display_range_min = r.f64()?;
        let display_range_max = r.f64()?;
        let axis_label_block: [u8; 51] = r.bytes(51)?.try_into().unwrap();
        let data_axis_scale = AxisStyle::parse(&mut r)?;
        let data_axis_grid = AxisStyle::parse(&mut r)?;
        let time_axis_scale = AxisStyle::parse(&mut r)?;
        let time_axis_grid = AxisStyle::parse(&mut r)?;
        let mut channels = Vec::with_capacity(CHANNEL_COUNT);
        for _ in 0..CHANNEL_COUNT {
            channels.push(TrendChannel::parse(&mut r)?);
        }
        if r.left() != 0 {
            return Err(format!("TrendGraph: sobran {} bytes en {:#x}", r.left(), r.p));
        }
        Ok(TrendGraph {
            version,
            description,
            plate_color,
            border_color,
            graph_type,
            reserved0,
            reserved1,
            direction,
            data_location,
            time_location,
            num_samples,
            pitch,
            scroll,
            enable_trigger_clear,
            trigger_clear,
            value_range_from,
            value_range_to,
            display_range_min,
            display_range_max,
            axis_label_block,
            data_axis_scale,
            data_axis_grid,
            time_axis_scale,
            time_axis_grid,
            channels,
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.bstr(&self.description);
        w.u32(self.plate_color.0);
        w.u32(self.border_color.0);
        w.u16(self.graph_type);
        w.u16(self.reserved0);
        w.u16(self.reserved1);
        w.u16(self.direction);
        w.u16(self.data_location);
        w.u16(self.time_location);
        w.u16(self.num_samples);
        w.u16(self.pitch);
        w.u16(self.scroll);
        w.u16(self.enable_trigger_clear);
        self.trigger_clear.write(&mut w);
        w.f64(self.value_range_from);
        w.f64(self.value_range_to);
        w.f64(self.display_range_min);
        w.f64(self.display_range_max);
        w.bytes(&self.axis_label_block);
        self.data_axis_scale.write(&mut w);
        self.data_axis_grid.write(&mut w);
        self.time_axis_scale.write(&mut w);
        self.time_axis_grid.write(&mut w);
        for ch in &self.channels {
            ch.write(&mut w);
        }
        w.o
    }

    /// Variables configuradas en los canales habilitados (más `trigger_clear` si está activo).
    pub fn variables(&self) -> Vec<String> {
        let mut vars: Vec<String> = self.channels.iter().filter_map(|c| c.variable_name()).collect();
        if self.enable_trigger_clear != 0 {
            let v = self
                .trigger_clear
                .lists[0]
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_owned())
                .or_else(|| {
                    let s = self.trigger_clear.compiled.trim();
                    (!s.is_empty()).then(|| s.strip_prefix("TagDB.").unwrap_or(s).to_owned())
                });
            if let Some(v) = v {
                if !vars.contains(&v) {
                    vars.push(v);
                }
            }
        }
        vars
    }

    /// Número de canales habilitados.
    pub fn active_channels(&self) -> usize {
        self.channels.iter().filter(|c| c.is_enabled()).count()
    }

    /// Expresión vacía de `trigger_clear` tal como la serializa Vijeo 6.3.
    pub fn empty_trigger_clear() -> Expr {
        Expr {
            raw: String::new(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 2,
            l28: 2,
            l2c: 0x20,
            lists: Default::default(),
            l30: 2,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Expresión de variable de un canal activo de `TrendGraph` (`TagDB.Var`, atributos Vijeo 6.3).
    pub fn channel_expr(variable: &str) -> Expr {
        let var = variable.trim();
        let tag = format!("TagDB.{var}");
        Expr {
            raw: raw_ref(var),
            compiled: tag.clone(),
            compiled2: tag.clone(),
            kind: 0,
            l24: 0x80,
            l28: 0x2002,
            l2c: 2,
            lists: [
                format!("{var}\n"),
                format!("{tag}\n"),
                String::new(),
                format!("{tag}\n"),
                String::new(),
                String::new(),
                String::new(),
            ],
            l30: 0x80,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Expresión vacía de un canal inactivo de `TrendGraph`.
    pub fn empty_channel_expr() -> Expr {
        Expr {
            raw: String::new(),
            compiled: String::new(),
            compiled2: String::new(),
            kind: 0xFFFF,
            l24: 0x80,
            l28: 0x2002,
            l2c: 0x20,
            lists: Default::default(),
            l30: 0x20,
            flags: 6,
            placeholders: Vec::new(),
        }
    }

    /// Bloque de layout del eje de datos ajustado al tamaño `(width, height)` del widget.
    pub fn default_axis_label_block(width: i32, height: i32) -> [u8; 51] {
        let mut blk = DEFAULT_AXIS_LABEL_BLOCK;
        let plot_w = (width - 33).max(20) as u32;
        let plot_h = (height - 10).max(20) as u32;
        blk[8..12].copy_from_slice(&plot_w.to_le_bytes());
        blk[12..16].copy_from_slice(&plot_h.to_le_bytes());
        blk
    }

    /// Construye un `TrendGraph` v3 con valores por defecto de Vijeo 6.3 y 8 canales inactivos.
    pub fn default_trend(width: i32, height: i32) -> TrendGraph {
        TrendGraph {
            version: 3,
            description: String::new(),
            plate_color: Color::BLACK,
            border_color: Color::WHITE,
            graph_type: 0,
            reserved0: 0,
            reserved1: 0,
            direction: 0,
            data_location: 2,
            time_location: 1,
            num_samples: 480,
            pitch: 1,
            scroll: 10,
            enable_trigger_clear: 0,
            trigger_clear: Self::empty_trigger_clear(),
            value_range_from: 0.0,
            value_range_to: 100.0,
            display_range_min: 0.0,
            display_range_max: 100.0,
            axis_label_block: Self::default_axis_label_block(width, height),
            data_axis_scale: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x00FF_00FF),
                flags: 0,
            },
            data_axis_grid: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x0099_9999),
                flags: 0,
            },
            time_axis_scale: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x00FF_00FF),
                flags: 0x0001_0000,
            },
            time_axis_grid: AxisStyle {
                version: 4,
                enabled: 0xFFFF,
                divisions_or_count: 10,
                spacing: 1,
                line_color: Color(0x0099_9999),
                flags: 0,
            },
            channels: (0..CHANNEL_COUNT).map(|_| TrendChannel::inactive()).collect(),
        }
    }
}

impl TrendChannel {
    /// Crea un canal activo de `TrendGraph` v3.
    pub fn active(variable: &str, line_color: Color, line_width: f64, min_val: f64, max_val: f64) -> TrendChannel {
        TrendChannel {
            version: 3,
            enabled: 0xFFFF,
            mark: 0,
            base_line: 0,
            display_format: 0,
            variable: TrendGraph::channel_expr(variable),
            pre_style: 0,
            style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: line_color,
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val,
                max_val,
            },
            secondary_style: ChannelStyle {
                version: 2,
                flags: 0,
                line_fore_color: Color(0x0000_00FF),
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            tail: 0,
        }
    }

    /// Crea un canal inactivo de `TrendGraph` v3 (relleno hasta 8 canales).
    pub fn inactive() -> TrendChannel {
        TrendChannel {
            version: 3,
            enabled: 0,
            mark: 0,
            base_line: 0,
            display_format: 0,
            variable: TrendGraph::empty_channel_expr(),
            pre_style: 0,
            style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: Color::WHITE,
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            secondary_style: ChannelStyle {
                version: 2,
                flags: 0xFFFF,
                line_fore_color: Color(0x0000_00FF),
                back_color: Color::BLACK,
                line_blink: 0,
                back_blink: 0,
                line_width: 1.0,
                line_style: 0,
                reserved1: 0,
                fill_pattern: 1,
                min_val: 0.0,
                max_val: 100.0,
            },
            tail: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_built_trend_graph() {
        let mut tg = TrendGraph::default_trend(400, 240);
        tg.description = "Temp trend".into();
        tg.value_range_from = 0.0;
        tg.value_range_to = 200.0;
        tg.display_range_min = 0.0;
        tg.display_range_max = 200.0;
        tg.channels[0] = TrendChannel::active("Tank.Temp", Color(0x0000_00FF), 2.0, 0.0, 200.0);
        tg.channels[1] = TrendChannel::active("Tank.Setpoint", Color(0x0000_FF00), 1.5, 0.0, 200.0);

        let raw = tg.write();
        let parsed = TrendGraph::parse(&raw).unwrap();
        assert_eq!(parsed, tg);
        assert_eq!(parsed.write(), raw);
        assert_eq!(parsed.active_channels(), 2);
        assert_eq!(parsed.variables(), vec!["Tank.Temp", "Tank.Setpoint"]);
        assert_eq!(parsed.channels.len(), CHANNEL_COUNT);
        assert_eq!(parsed.channels[0].style.line_width, 2.0);
        assert_eq!(parsed.channels[0].style.max_val, 200.0);
        assert!(!parsed.channels[2].is_enabled());
    }

    #[test]
    fn default_axis_label_block_matches_pk_trace_corpus() {
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\docs\reference\vd-6.3\corpus\clips\PK_Trace.bin"));
        if !path.is_file() {
            return;
        }
        let raw = std::fs::read(path).unwrap();
        let clip = crate::objects::Clip::from_bytes(&raw).unwrap();
        let node = clip.objects.iter().find(|n| n.kind() == "TrendGraph").expect("TrendGraph in PK_Trace.bin");
        let real = TrendGraph::parse(node.class_data()).unwrap();
        assert_eq!(TrendGraph::default_axis_label_block(521, 320), real.axis_label_block);
        assert_eq!(TrendGraph::empty_trigger_clear(), real.trigger_clear);
        assert_eq!(TrendChannel::inactive(), real.channels[3]);
    }
}
