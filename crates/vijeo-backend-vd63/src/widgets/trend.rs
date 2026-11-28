//! Gráfico de tendencias (`TrendGraph.dll`, versión 3, XML `<TrendGraph>`): configuración de ejes,
//! muestreo, rangos y los 8 canales con sus expresiones de variable y estilo de línea.
//!
//! Verificado byte a byte contra `docs/reference/vd-6.3/corpus/clips/PK_Trace.bin` y `Packaging_TempCtrl_HW_M221.vxml`.
#![allow(dead_code)]

use super::bin::{Reader, Writer, R};
use super::expr::Expr;
use super::shapes::Color;

/// GUID de clase de TrendGraph (`TrendGraph.dll`).
pub const GUID_TREND_GRAPH: &str = "{7C30E94E-FE74-483D-A082-4E5636774390}";

/// Número fijo de canales serializados en `TrendGraph` v3.
pub const CHANNEL_COUNT: usize = 8;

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
}
