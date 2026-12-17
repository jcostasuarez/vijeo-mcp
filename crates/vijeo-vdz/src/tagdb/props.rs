//! Binary properties of variables and members in `TagDatabase`.

use super::{prop, u32_at, utf16, utf16_bytes};

/// Property of a variable: id, value type, and raw value bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub id: u32,
    pub ty: u32,
    pub raw: Vec<u8>,
}

const STR_TYPES: [u32; 2] = [4, 0x17];

impl Prop {
    pub fn text(&self) -> Option<String> {
        STR_TYPES.contains(&self.ty).then(|| utf16(self.raw.get(4..)?)).flatten()
    }

    /// Numeric value (byte or u32); `None` for strings, doubles, and other types.
    pub fn int(&self) -> Option<u32> {
        match self.raw.len() {
            1 => Some(self.raw[0] as u32),
            4 if !STR_TYPES.contains(&self.ty) => u32_at(&self.raw, 0),
            _ => None,
        }
    }

    pub fn double(&self) -> Option<f64> {
        (self.ty == 5).then(|| Some(f64::from_le_bytes(self.raw.as_slice().try_into().ok()?))).flatten()
    }

    /// Display representation of the value.
    pub fn display(&self) -> String {
        if let Some(t) = self.text() {
            t
        } else if let Some(d) = self.double() {
            d.to_string()
        } else if let Some(i) = self.int() {
            i.to_string()
        } else {
            self.raw.iter().map(|b| format!("{b:02x}")).collect()
        }
    }

    pub fn text_value(id: u32, s: &str) -> Self {
        let mut raw = (s.encode_utf16().count() as u32).to_le_bytes().to_vec();
        raw.extend(utf16_bytes(s));
        Prop { id, ty: 4, raw }
    }

    pub fn u32_value(id: u32, ty: u32, v: u32) -> Self {
        Prop { id, ty, raw: v.to_le_bytes().to_vec() }
    }

    pub fn byte_value(id: u32, v: u8) -> Self {
        Prop { id, ty: 2, raw: vec![v] }
    }

    pub fn double_value(id: u32, v: f64) -> Self {
        Prop { id, ty: 5, raw: v.to_le_bytes().to_vec() }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.id.to_le_bytes());
        out.extend(self.ty.to_le_bytes());
        out.extend(&self.raw);
    }
}

fn value_size(b: &[u8], ty: u32, at: usize) -> Option<usize> {
    Some(match ty {
        4 | 0x17 => 4 + 2 * u32_at(b, at)? as usize,
        0 => 0,
        2 => 1,
        5 => 8,
        0x13 => 12,
        _ => 4,
    })
}

/// `u32 n | n × (u32 id, u32 type, value)` at `p`: returns (properties, end offset).
pub(super) fn parse_props(b: &[u8], mut p: usize) -> Option<(Vec<Prop>, usize)> {
    let n = u32_at(b, p)?;
    if n > 256 {
        return None;
    }
    p += 4;
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let (id, ty) = (u32_at(b, p)?, u32_at(b, p + 4)?);
        p += 8;
        let size = value_size(b, ty, p)?;
        out.push(Prop { id, ty, raw: b.get(p..p + size)?.to_vec() });
        p += size;
    }
    Some((out, p))
}

/// Properties sorted by id, as stored by Vijeo.
pub(super) fn encode_props(props: &[Prop]) -> Vec<u8> {
    let mut sorted: Vec<&Prop> = props.iter().collect();
    sorted.sort_by_key(|p| p.id);
    let mut out = (sorted.len() as u32).to_le_bytes().to_vec();
    for p in sorted {
        p.encode(&mut out);
    }
    out
}

pub(super) fn get(props: &[Prop], id: u32) -> Option<&Prop> {
    props.iter().find(|p| p.id == id)
}

pub(super) fn set(props: &mut Vec<Prop>, p: Prop) {
    props.retain(|x| x.id != p.id);
    props.push(p);
}

/// Text property: empty string removes it.
pub(super) fn set_text(props: &mut Vec<Prop>, id: u32, text: &str) {
    if text.is_empty() {
        props.retain(|x| x.id != id);
    } else {
        set(props, Prop::text_value(id, text));
    }
}

/// Initial value as stored by Vijeo: integer (type 3, also BOOL 0/1), double (REAL), or text (STRING).
pub(super) fn initial(ty: &str, v: &str) -> Result<Prop, String> {
    match ty {
        "STRING" => Ok(Prop::text_value(prop::INITIAL, v)),
        "REAL" => v.parse::<f64>().map(|d| Prop::double_value(prop::INITIAL, d)).map_err(|_| format!("initial_value '{v}' is not a number")),
        "BOOL" => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "enabled" | "on" => Ok(Prop::u32_value(prop::INITIAL, 3, 1)),
            "0" | "false" | "disabled" | "off" => Ok(Prop::u32_value(prop::INITIAL, 3, 0)),
            _ => Err(format!("initial_value '{v}' for BOOL must be 0/1 or true/false")),
        },
        _ => {
            let n: i64 = v.parse().map_err(|_| format!("initial_value '{v}' is not an integer"))?;
            let (lo, hi) = match ty {
                "INT" => (i16::MIN as i64, i16::MAX as i64),
                "UINT" => (0, u16::MAX as i64),
                "UDINT" => (0, u32::MAX as i64),
                _ => (i32::MIN as i64, i32::MAX as i64),
            };
            if !(lo..=hi).contains(&n) {
                return Err(format!("initial_value {n} out of range for {ty} ({lo}..{hi})"));
            }
            Ok(Prop::u32_value(prop::INITIAL, 3, n as u32))
        }
    }
}
