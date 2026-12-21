//! Vijeo-Designer installations discovered from the Windows registry:
//! `HKLM\SOFTWARE\(WOW6432Node\)Schneider Electric\Vijeo-Designer*\<NN.NN>`.

use std::path::{Path, PathBuf};

use vijeo_core::{Installation, Version};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
use windows::Win32::System::Registry::*;

const VENDOR_KEY: &str = r"SOFTWARE\Schneider Electric";

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Opens in the 32-bit registry view (Vijeo is x86).
fn open(root: HKEY, path: &str) -> Option<Key> {
    let mut h = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ | KEY_WOW64_32KEY, &mut h) };
    (r == ERROR_SUCCESS).then_some(Key(h))
}

fn subkeys(k: &Key) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0.. {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let r = unsafe { RegEnumKeyExW(k.0, i, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
        if r != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

/// `REG_SZ` value of `k\sub` (`value = None` -> default value).
fn get_sz(k: &Key, sub: &str, value: Option<&str>) -> Option<String> {
    let sub_h = HSTRING::from(sub);
    let val_h = value.map(HSTRING::from);
    let sub_p = if sub.is_empty() { PCWSTR::null() } else { PCWSTR(sub_h.as_ptr()) };
    let val_p = val_h.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null());
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(k.0, sub_p, val_p, flags, None, None, Some(&mut size)) != ERROR_SUCCESS || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        if RegGetValueW(k.0, sub_p, val_p, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// Fixed `FileVersion` of the executable.
pub(crate) fn file_version(exe: &Path) -> Option<Version> {
    let path = HSTRING::from(exe.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr().cast(), &HSTRING::from("\\"), &mut p, &mut len).as_bool() || p.is_null() {
            return None;
        }
        let fi = &*(p as *const VS_FIXEDFILEINFO);
        Some(Version::new(
            (fi.dwFileVersionMS >> 16) as u16,
            (fi.dwFileVersionMS & 0xFFFF) as u16,
            (fi.dwFileVersionLS >> 16) as u16,
            (fi.dwFileVersionLS & 0xFFFF) as u16,
        ))
    }
}

fn is_version_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5 && b[2] == b'.' && b.iter().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit())
}

fn norm_dir_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Deduplicates installations pointing to the same `Vijeo-Frame` directory (e.g. Vijeo 6.2 SP9
/// registers both `Vijeo-Designer62\06.20` and `Vijeo-Designer62B\06.20` for the same folder),
/// preferring the entry with the highest `(product_version, registry_version, registry_key)`.
fn dedupe_installations(entries: Vec<(Installation, Version)>) -> Vec<Installation> {
    let mut best_by_dir: std::collections::BTreeMap<String, (Installation, Version)> = std::collections::BTreeMap::new();
    for (inst, reg_ver) in entries {
        let key = norm_dir_key(&inst.frame_dir);
        let replace = match best_by_dir.get(&key) {
            None => true,
            Some((cur, cur_reg)) => {
                (inst.product_version, reg_ver, inst.registry_key.as_str())
                    > (cur.product_version, *cur_reg, cur.registry_key.as_str())
            }
        };
        if replace {
            best_by_dir.insert(key, (inst, reg_ver));
        }
    }
    let mut out: Vec<Installation> = best_by_dir.into_values().map(|(i, _)| i).collect();
    out.sort_by_key(|i| std::cmp::Reverse(i.product_version));
    out
}

/// Lists discovered installations, sorted from highest version to lowest.
pub fn discover_installations() -> Vec<Installation> {
    let Some(vendor) = open(HKEY_LOCAL_MACHINE, VENDOR_KEY) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for product in subkeys(&vendor).into_iter().filter(|k| k.starts_with("Vijeo-Designer")) {
        let Some(pk) = open(HKEY_LOCAL_MACHINE, &format!(r"{VENDOR_KEY}\{product}")) else { continue };
        for ver in subkeys(&pk).into_iter().filter(|k| is_version_key(k)) {
            let frame_dir = get_sz(&pk, &format!(r"{ver}\Path"), Some("Path"))
                .map(PathBuf::from)
                .or_else(|| get_sz(&pk, &format!(r"{ver}\Install"), Some("Path")).map(|p| PathBuf::from(p).join("Vijeo-Frame")));
            let Some(frame_dir) = frame_dir else { continue };
            let exe = frame_dir.join("Vijeo-Frame.exe");
            if !exe.is_file() {
                tracing::debug!("{} does not exist; skipping registry key {product}\\{ver}", exe.display());
                continue;
            }
            let reg_ver = get_sz(&pk, &ver, Some("Version")).and_then(|v| Version::parse(&v));
            let product_version = file_version(&exe).or(reg_ver).unwrap_or_default();
            out.push((
                Installation { product_version, frame_dir, registry_key: format!(r"HKLM\{VENDOR_KEY}\{product}\{ver}") },
                reg_ver.unwrap_or_default(),
            ));
        }
    }
    dedupe_installations(out)
}

/// Reads `SupportsXMLImportExport` (DWORD) under `Vijeo-Frame\Options` for the installation.
pub fn xml_import_export_enabled(inst: &Installation) -> Option<bool> {
    // `inst.registry_key` has the form `HKLM\SOFTWARE\Schneider Electric\Vijeo-Designer63\06.30`.
    let rel = inst.registry_key.strip_prefix(r"HKLM\").unwrap_or(&inst.registry_key);
    let product_key = rel.rsplit_once('\\')?.0;
    let opts = open(HKEY_LOCAL_MACHINE, &format!(r"{product_key}\Vijeo-Frame\Options"))?;
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let name = HSTRING::from("SupportsXMLImportExport");
    let r = unsafe {
        RegGetValueW(
            opts.0,
            PCWSTR::null(),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut val as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (r == ERROR_SUCCESS).then_some(val != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_keys() {
        assert!(is_version_key("06.30"));
        assert!(!is_version_key("Vijeo-Frame"));
        assert!(!is_version_key("6.30"));
    }

    #[test]
    fn dedupes_same_frame_dir_preferring_sp_key() {
        let dir = PathBuf::from(r"C:\Program Files (x86)\Schneider Electric\Vijeo-Designer 6.2\Vijeo-Frame");
        let base = Installation {
            product_version: Version::new(6, 2, 9, 36),
            frame_dir: dir.clone(),
            registry_key: r"HKLM\SOFTWARE\Schneider Electric\Vijeo-Designer62\06.20".into(),
        };
        let sp9 = Installation {
            product_version: Version::new(6, 2, 9, 36),
            frame_dir: PathBuf::from(r"c:\program files (x86)\schneider electric\vijeo-designer 6.2\vijeo-frame\"),
            registry_key: r"HKLM\SOFTWARE\Schneider Electric\Vijeo-Designer62B\06.20".into(),
        };
        let res = dedupe_installations(vec![
            (base, Version::new(6, 2, 0, 0)),
            (sp9, Version::new(6, 2, 9, 0)),
        ]);
        assert_eq!(res.len(), 1);
        assert!(res[0].registry_key.contains("Vijeo-Designer62B"));
    }

    /// Informative: prints discovered Vijeo installations on the current machine.
    #[test]
    fn discover_does_not_panic() {
        for i in discover_installations() {
            eprintln!("{i:?}");
        }
    }
}
