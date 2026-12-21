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

    /// Numeric value (byte or u32); `None` for strings, doubles, action blobs, and other types.
    pub fn int(&self) -> Option<u32> {
        match self.raw.len() {
            1 => Some(self.raw[0] as u32),
            4 if !STR_TYPES.contains(&self.ty) && self.ty != 0x12 => u32_at(&self.raw, 0),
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
        4 | 0x17 => 4usize.checked_add(2usize.checked_mul(u32_at(b, at)? as usize)?)?,
        0 => 0,
        2 => 1,
        5 => 8,
        0x12 => {
            // Alarm action list (props 0x0E / 0x0F):
            // u32 count | count × (u32 key, u32 blob_len, [u8; blob_len]).
            let count = u32_at(b, at)? as usize;
            let mut cur = at.checked_add(4)?;
            for _ in 0..count {
                let len = u32_at(b, cur.checked_add(4)?)? as usize;
                cur = cur.checked_add(8)?.checked_add(len)?;
                if cur > b.len() {
                    return None;
                }
            }
            cur - at
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_ty12_raw(entries: &[(u32, &[u8])]) -> Vec<u8> {
        let mut raw = (entries.len() as u32).to_le_bytes().to_vec();
        for &(key, blob) in entries {
            raw.extend(key.to_le_bytes());
            raw.extend((blob.len() as u32).to_le_bytes());
            raw.extend(blob);
        }
        raw
    }

    #[test]
    fn parse_and_roundtrip_ty12_empty_single_and_multi() {
        for entries in [
            vec![],
            vec![(3u32, b"\x06\x00\x70\x00F1PopupPanel".as_slice())],
            vec![(3u32, b"first".as_slice()), (7u32, b"second-blob-payload".as_slice())],
        ] {
            let p_actions = Prop { id: 0x0E, ty: 0x12, raw: encode_ty12_raw(&entries) };
            let p_group = Prop::u32_value(0x4D, 0x14, 10);
            let p_parent = Prop::u32_value(0x51, 0x15, 12);
            let input = vec![p_actions.clone(), p_group.clone(), p_parent.clone()];

            let bytes = encode_props(&input);
            let (parsed, end) = parse_props(&bytes, 0).expect("parse ty=0x12 props");
            assert_eq!(end, bytes.len());
            assert_eq!(parsed, input);
            assert_eq!(parsed[0].int(), None, "ty=0x12 must never be treated as numeric");
        }
    }

    #[test]
    fn parse_ty12_rejects_truncated_and_overflow() {
        // Count = 1 but missing key/len header.
        let mut buf = 1u32.to_le_bytes().to_vec();
        buf.extend(0x0Eu32.to_le_bytes());
        buf.extend(0x12u32.to_le_bytes());
        buf.extend(1u32.to_le_bytes());
        assert!(parse_props(&buf, 0).is_none());

        // Count = 1, key = 3, len = 100, but only 2 payload bytes present.
        buf.extend(3u32.to_le_bytes());
        buf.extend(100u32.to_le_bytes());
        buf.extend([0xAA, 0xBB]);
        assert!(parse_props(&buf, 0).is_none());

        // Huge count must bail out cleanly without panicking.
        let mut huge = 1u32.to_le_bytes().to_vec();
        huge.extend(0x0Eu32.to_le_bytes());
        huge.extend(0x12u32.to_le_bytes());
        huge.extend(u32::MAX.to_le_bytes());
        assert!(parse_props(&huge, 0).is_none());
    }
}
