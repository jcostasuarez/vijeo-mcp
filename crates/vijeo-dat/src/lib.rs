//! Decryption of Vijeo-Designer `.dat` files (`TargetInfo\*.dat`, `XML\*.dat`).
//!
//! Format, obtained from `INDEXML.dll` 6.3 (`CXMLFileFormatUtility::DecryptBuffer` / `TEAn`):
//! - TEA in Wheeler and Needham's `tean` variant, 8 cycles, fixed key `"InDE eLeCtRoNiCs"`
//!   (with a space; Ghidra displays it as `s_InDE_eLeCtRoNiCs` because its labels cannot contain spaces).
//! - Independent 8-byte blocks (ECB); size is zero-padded to a multiple of 8.
//! - The decrypted payload is UTF-16LE text starting at byte 2 and terminated by NUL.

const DELTA: u32 = 0x9E37_79B9;
const ROUNDS: u32 = 8;
const KEY: &[u8; 16] = b"InDE eLeCtRoNiCs";

fn key_words() -> [u32; 4] {
    let mut k = [0u32; 4];
    for (i, w) in k.iter_mut().enumerate() {
        *w = u32::from_le_bytes(KEY[i * 4..i * 4 + 4].try_into().unwrap());
    }
    k
}

fn tean_decode(y: &mut u32, z: &mut u32, k: &[u32; 4]) {
    let mut sum = DELTA.wrapping_mul(ROUNDS);
    while sum != 0 {
        *z = z.wrapping_sub(
            ((*y >> 5 ^ *y << 4).wrapping_add(*y)) ^ k[(sum >> 11 & 3) as usize].wrapping_add(sum),
        );
        sum = sum.wrapping_sub(DELTA);
        *y = y.wrapping_sub(((*z >> 5 ^ *z << 4).wrapping_add(*z)) ^ k[(sum & 3) as usize].wrapping_add(sum));
    }
}

fn tean_encode(y: &mut u32, z: &mut u32, k: &[u32; 4]) {
    let limit = DELTA.wrapping_mul(ROUNDS);
    let mut sum = 0u32;
    while sum != limit {
        *y = y.wrapping_add(((*z >> 5 ^ *z << 4).wrapping_add(*z)) ^ k[(sum & 3) as usize].wrapping_add(sum));
        sum = sum.wrapping_add(DELTA);
        *z = z.wrapping_add(
            ((*y >> 5 ^ *y << 4).wrapping_add(*y)) ^ k[(sum >> 11 & 3) as usize].wrapping_add(sum),
        );
    }
}

fn for_each_block(buf: &mut [u8], f: impl Fn(&mut u32, &mut u32, &[u32; 4])) {
    let k = key_words();
    for block in buf.as_chunks_mut::<8>().0 {
        let mut y = u32::from_le_bytes(block[0..4].try_into().unwrap());
        let mut z = u32::from_le_bytes(block[4..8].try_into().unwrap());
        f(&mut y, &mut z, &k);
        block[0..4].copy_from_slice(&y.to_le_bytes());
        block[4..8].copy_from_slice(&z.to_le_bytes());
    }
}

/// Decrypts complete 8-byte blocks in place (like `DecryptBuffer`).
pub fn decrypt_in_place(buf: &mut [u8]) {
    for_each_block(buf, tean_decode);
}

/// Encrypts complete 8-byte blocks in place (inverse of [`decrypt_in_place`]).
pub fn encrypt_in_place(buf: &mut [u8]) {
    for_each_block(buf, tean_encode);
}

#[derive(Debug)]
pub enum DatError {
    TooShort,
    InvalidUtf16,
}

impl std::fmt::Display for DatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DatError::TooShort => write!(f, "file too short"),
            DatError::InvalidUtf16 => write!(f, "decrypted content is not valid UTF-16"),
        }
    }
}

impl std::error::Error for DatError {}

/// Decrypts the full contents of a `.dat` file and returns the XML text inside.
pub fn decrypt_dat(raw: &[u8]) -> Result<String, DatError> {
    if raw.len() < 8 {
        return Err(DatError::TooShort);
    }
    let mut buf = raw.to_vec();
    buf.resize(raw.len().div_ceil(8) * 8, 0);
    decrypt_in_place(&mut buf);
    let units: Vec<u16> = buf[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16(&units).map_err(|_| DatError::InvalidUtf16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut data: Vec<u8> = (0u8..64).collect();
        let orig = data.clone();
        encrypt_in_place(&mut data);
        assert_ne!(data, orig);
        decrypt_in_place(&mut data);
        assert_eq!(data, orig);
    }

    #[test]
    fn decrypt_text() {
        // Builds a .dat just as Vijeo does: 2 leading bytes + UTF-16LE + NUL, encrypted.
        let text = "<Targets/>";
        let mut plain = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            plain.extend_from_slice(&u.to_le_bytes());
        }
        plain.extend_from_slice(&[0, 0]);
        plain.resize(plain.len().div_ceil(8) * 8, 0);
        encrypt_in_place(&mut plain);
        assert_eq!(decrypt_dat(&plain).unwrap(), text);
    }
}
