//! A `.vdz` file is a ZIP archive containing `<name>.SwxCF`, `DataFilesBackup/`, and `SymbolTables/`.
//! The project name is determined solely by the `.SwxCF` entry name: the MCP opens copies under a
//! temporary name ([`TEMP_PREFIX`]), which Vijeo unpacks into `Vijeo-Manager\<temp>`, and when saving
//! re-packages that folder under the final name.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use vijeo_core::{VijeoError, VijeoResult};

/// Prefix for MCP temporary projects in the workspace; only folders with this prefix are deleted.
pub const TEMP_PREFIX: &str = "MCP_TMP_";

/// Unique temporary project name (valid for the New Project wizard: ASCII, no dots).
pub fn temp_project_name() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("{TEMP_PREFIX}{}_{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// Packages a project folder (`Vijeo-Manager\<stored>`) as a `.vdz`: `<stored>.SwxCF` as
/// `<name>.SwxCF` (the project name), `DataFilesBackup/`, and `SymbolTables/`.
pub fn package_vdz(project_dir: &Path, stored: &str, name: &str, dest: &Path) -> VijeoResult<()> {
    use zip::write::SimpleFileOptions;
    let swx = project_dir.join(format!("{stored}.SwxCF"));
    if !swx.is_file() {
        return Err(VijeoError::Internal(format!("Vijeo did not save {}", swx.display())));
    }
    let file = std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
    let io = |e: std::io::Error| VijeoError::io(dest, e);
    let zerr = |e: zip::result::ZipError| VijeoError::io(dest, e);
    zw.start_file(format!("{name}.SwxCF"), opts).map_err(zerr)?;
    std::io::copy(&mut std::fs::File::open(&swx).map_err(|e| VijeoError::io(&swx, e))?, &mut zw).map_err(io)?;
    for dir in ["DataFilesBackup", "SymbolTables"] {
        zw.add_directory(format!("{dir}/"), opts).map_err(zerr)?;
        add_tree(&mut zw, &project_dir.join(dir), dir, opts).map_err(io)?;
    }
    zw.finish().map_err(zerr)?;
    Ok(())
}

/// Copies `src` to `dest` renaming the project to `name`. The project name is solely the
/// `<name>.SwxCF` entry in the ZIP; entries are copied without recompressing.
pub fn copy_with_project_name(src: &Path, dest: &Path, name: &str) -> VijeoResult<()> {
    fn zerr(p: &Path) -> impl Fn(zip::result::ZipError) -> VijeoError + '_ {
        move |e| VijeoError::io(p, e)
    }
    let mut za = zip::ZipArchive::new(std::fs::File::open(src).map_err(|e| VijeoError::io(src, e))?).map_err(zerr(src))?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let found = za.file_names().filter(|n| is_swx(n)).count();
    if found != 1 {
        return Err(VijeoError::invalid("path", format!("{} does not look like a Vijeo project: found {found} .SwxCF files in the ZIP root", src.display())));
    }
    let mut zw = zip::ZipWriter::new(std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?);
    for i in 0..za.len() {
        let f = za.by_index_raw(i).map_err(zerr(src))?;
        let entry = f.name().to_owned();
        if is_swx(&entry) {
            zw.raw_copy_file_rename(f, format!("{name}.SwxCF")).map_err(zerr(dest))?;
        } else {
            zw.raw_copy_file(f).map_err(zerr(dest))?;
        }
    }
    zw.finish().map_err(zerr(dest))?;
    Ok(())
}

/// File-level operation on non-`.SwxCF` entries in a `.vdz` archive (e.g. `DataFilesBackup/T_1/Splash.jpg`).
#[derive(Debug, Clone)]
pub enum DataFileOp {
    /// Add or overwrite an entry at `zip_path` (using `/` separators).
    Put { zip_path: String, bytes: Vec<u8> },
    /// Remove an existing entry matching `zip_path` (case-insensitive).
    Remove { zip_path: String },
}

/// Maps a target storage name (e.g. `"Target 1"`) to its `.vdz` data-files directory (`"DataFilesBackup/T_1"`).
pub fn target_data_backup_dir(target_storage: &str) -> Option<String> {
    let num: u32 = target_storage.trim().strip_prefix("Target")?.trim().parse().ok()?;
    Some(format!("DataFilesBackup/T_{num}"))
}

/// Copies `src` to `dest` with new contents for its `.SwxCF` (same entry name); all other entries
/// are copied without recompressing.
pub fn replace_swx(src: &Path, dest: &Path, swx: &[u8]) -> VijeoResult<()> {
    replace_swx_and_data_files(src, dest, swx, &[])
}

/// Copies `src` to `dest` with new contents for its `.SwxCF` (same entry name) and applies any
/// `DataFileOp` additions/replacements/removals (such as bundling a custom Welcome Screen image
/// under `DataFilesBackup/T_<N>/<filename>`). All untouched entries are copied without recompressing.
pub fn replace_swx_and_data_files(src: &Path, dest: &Path, swx: &[u8], ops: &[DataFileOp]) -> VijeoResult<()> {
    use std::collections::HashSet;
    use std::io::Write;
    fn zerr(p: &Path) -> impl Fn(zip::result::ZipError) -> VijeoError + '_ {
        move |e| VijeoError::io(p, e)
    }
    let norm = |s: &str| s.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
    let mut skip: HashSet<String> = HashSet::new();
    for op in ops {
        match op {
            DataFileOp::Put { zip_path, .. } | DataFileOp::Remove { zip_path } => {
                skip.insert(norm(zip_path));
            }
        }
    }

    let mut za = zip::ZipArchive::new(std::fs::File::open(src).map_err(|e| VijeoError::io(src, e))?).map_err(zerr(src))?;
    let is_swx = |n: &str| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf");
    let mut zw = zip::ZipWriter::new(std::fs::File::create(dest).map_err(|e| VijeoError::io(dest, e))?);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
    let mut replaced = false;
    let mut existing_dirs: HashSet<String> = HashSet::new();
    for i in 0..za.len() {
        let f = za.by_index_raw(i).map_err(zerr(src))?;
        let ename = f.name().to_owned();
        if ename.ends_with('/') {
            existing_dirs.insert(norm(&ename));
        }
        if is_swx(&ename) && !replaced {
            drop(f);
            zw.start_file(ename, opts).map_err(zerr(dest))?;
            zw.write_all(swx).map_err(|e| VijeoError::io(dest, e))?;
            replaced = true;
        } else if skip.contains(&norm(&ename)) {
            drop(f);
        } else {
            zw.raw_copy_file(f).map_err(zerr(dest))?;
        }
    }
    if !replaced {
        return Err(VijeoError::io(src, "the .vdz does not contain any .SwxCF file"));
    }
    // Emit added/updated files (ensuring parent directories exist in the archive).
    for op in ops {
        if let DataFileOp::Put { zip_path, bytes } = op {
            let clean = zip_path.replace('\\', "/");
            let clean = clean.trim_start_matches('/');
            let mut prefix = String::new();
            let parts: Vec<&str> = clean.split('/').collect();
            for dir in &parts[..parts.len().saturating_sub(1)] {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(dir);
                let dir_entry = format!("{prefix}/");
                if existing_dirs.insert(norm(&dir_entry)) {
                    zw.add_directory(&dir_entry, opts).map_err(zerr(dest))?;
                }
            }
            zw.start_file(clean, opts).map_err(zerr(dest))?;
            zw.write_all(bytes).map_err(|e| VijeoError::io(dest, e))?;
        }
    }
    zw.finish().map_err(zerr(dest))?;
    Ok(())
}

fn add_tree(zw: &mut zip::ZipWriter<std::fs::File>, dir: &Path, prefix: &str, opts: zip::write::SimpleFileOptions) -> std::io::Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(()) };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let rel = format!("{prefix}/{}", e.file_name().to_string_lossy());
        if e.file_type()?.is_dir() {
            zw.add_directory(format!("{rel}/"), opts)?;
            add_tree(zw, &e.path(), &rel, opts)?;
        } else {
            zw.start_file(rel, opts)?;
            std::io::copy(&mut std::fs::File::open(e.path())?, zw)?;
        }
    }
    Ok(())
}

/// Removes a temporary project folder from the workspace. Only accepts `<workspace>\MCP_TMP_*`; retries
/// for a bit because Vijeo may take a moment to release file handles on exit.
pub fn remove_temp_project(workspace: &Path, name: &str) -> VijeoResult<()> {
    if !name.starts_with(TEMP_PREFIX) || name.contains(['\\', '/', '.']) {
        return Err(VijeoError::Internal(format!("refused to delete '{name}' from workspace: not an MCP temporary project")));
    }
    let dir = workspace.join(name);
    let mut last = None;
    for _ in 0..20 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(VijeoError::io(&dir, last.map(|e| e.to_string()).unwrap_or_default()))
}

type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

/// Reads only the bytes of `<project>.SwxCF` from a `.vdz` archive.
#[allow(dead_code)]
pub fn read_swx_bytes(vdz: &Path) -> VijeoResult<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(vdz).map_err(|e| VijeoError::io(vdz, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| VijeoError::io(vdz, format!("not a valid .vdz file: {e}")))?;
    let name = zip
        .file_names()
        .find(|n| !n.contains('/') && n.to_ascii_lowercase().ends_with(".swxcf"))
        .map(str::to_owned)
        .ok_or_else(|| VijeoError::io(vdz, "the .vdz does not contain any .SwxCF file"))?;
    let mut buf = Vec::new();
    zip.by_name(&name).and_then(|mut f| f.read_to_end(&mut buf).map_err(Into::into)).map_err(|e| VijeoError::io(vdz, e))?;
    Ok(buf)
}

/// Reads only the streams under storage `prefix` (e.g., `/Targets/Target 1`) whose `/`-normalized paths
/// match `predicate`. Avoids walking and reading unrelated storages in the `.SwxCF`.
pub fn streams_under_matching<F>(cfb: &mut Cfb, prefix: &str, predicate: F) -> Vec<(String, Vec<u8>)>
where
    F: Fn(&str) -> bool,
{
    let Ok(walk) = cfb.walk_storage(prefix) else { return Vec::new() };
    let paths: Vec<String> = walk
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| predicate(p))
        .collect();
    paths.into_iter().filter_map(|p| crate::swx::stream(cfb, &p).map(|b| (p, b))).collect()
}

/// Reads all streams under `prefix` (`/`-normalized paths).
pub fn streams_under(cfb: &mut Cfb, prefix: &str) -> Vec<(String, Vec<u8>)> {
    streams_under_matching(cfb, prefix, |_| true)
}

/// Reads only streams belonging to `target_index` (plus shared root streams, excluding other targets)
/// whose `/`-normalized paths match `predicate`.
#[allow(dead_code)]
pub fn target_streams_matching<F>(cfb: &mut Cfb, target_index: usize, predicate: F) -> Vec<(String, Vec<u8>)>
where
    F: Fn(&str) -> bool,
{
    let others: Vec<String> = crate::swx::target_storages(cfb)
        .into_iter()
        .enumerate()
        .filter(|(i, _)| *i != target_index)
        .map(|(_, s)| format!("/Targets/{s}/"))
        .collect();
    let paths: Vec<String> = cfb
        .walk()
        .filter(|e| e.is_stream())
        .map(|e| e.path().to_string_lossy().replace('\\', "/"))
        .filter(|p| !others.iter().any(|o| p.starts_with(o.as_str())) && predicate(p))
        .collect();
    paths.into_iter().filter_map(|p| crate::swx::stream(cfb, &p).map(|b| (p, b))).collect()
}

/// Screen metadata and object streams for a target (`WindowList`, `FolderList`, `WindowEditorProperties`,
/// `WindowObject`, `PopupWindows`, `PageListProperties`, and optionally `GraphicalObject`). Skips images,
/// JPEG thumbnails, symbol tables, and other targets.
pub fn target_screen_streams(cfb: &mut Cfb, target_index: usize, include_graphical: bool) -> Vec<(String, Vec<u8>)> {
    let Some(storage) = crate::swx::target_storages(cfb).into_iter().nth(target_index) else { return Vec::new() };
    let base = format!("/Targets/{storage}");
    streams_under_matching(cfb, &base, |p| {
        let in_screens = p.contains("/WindowList/") || p.contains("/PopupWindowList/");
        if !in_screens {
            return false;
        }
        let name = p.rsplit('/').next().unwrap_or("");
        matches!(name, "WindowList" | "FolderList" | "WindowEditorProperties" | "WindowObject" | "PopupWindows" | "PageListProperties")
            || (include_graphical && name == "GraphicalObject")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_names_are_valid_and_unique() {
        let (a, b) = (temp_project_name(), temp_project_name());
        assert_ne!(a, b);
        assert!(a.starts_with(TEMP_PREFIX));
        crate::validate::name("name", &a).unwrap();
    }

    #[test]
    fn only_temp_projects_are_removed() {
        let ws = std::env::temp_dir().join("vijeo-mcp-test-ws");
        for bad in ["PLANTA_SET3", "MCP_TMP_..\\x", "", "MCP_TMP_a.b"] {
            assert!(remove_temp_project(&ws, bad).is_err(), "{bad}");
        }
        assert!(remove_temp_project(&ws, "MCP_TMP_no_existe").is_ok());
    }

    #[test]
    fn renames_project_entry_only() {
        use std::io::{Read, Write};
        use zip::write::SimpleFileOptions;
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("src.vdz"), dir.join("dest.vdz"));
        let write = |path: &Path, entries: &[(&str, &[u8])]| {
            let mut zw = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
            for (n, data) in entries {
                if n.ends_with('/') {
                    zw.add_directory(*n, opts).unwrap();
                } else {
                    zw.start_file(*n, opts).unwrap();
                    zw.write_all(data).unwrap();
                }
            }
            zw.finish().unwrap();
        };
        write(&src, &[("Compact_Modbus SL_M221 Book.SwxCF", b"cfb"), ("DataFilesBackup/", b""), ("DataFilesBackup/T_1/Splash.jpg", b"jpg")]);
        copy_with_project_name(&src, &dest, "MCP_TMP_B1").unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        assert_eq!(z.file_names().collect::<std::collections::BTreeSet<_>>(), ["DataFilesBackup/", "DataFilesBackup/T_1/Splash.jpg", "MCP_TMP_B1.SwxCF"].into());
        let mut s = String::new();
        z.by_name("MCP_TMP_B1.SwxCF").unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "cfb");

        // Without a .SwxCF in the root it is not a valid project.
        write(&src, &[("sub/x.SwxCF", b"cfb")]);
        assert!(copy_with_project_name(&src, &dest, "MCP_TMP_B1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_swx_and_selective_stream_readers() {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;
        let dir = std::env::temp_dir().join(format!("vijeo-mcp-vdz-sel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("proj.vdz");
        let dst = dir.join("proj_out.vdz");

        // Build a synthetic CFB with 2 targets, screen streams, and large dummy data.
        let mut cfb = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for st in [
            "/Targets",
            "/Targets/Target 1",
            "/Targets/Target 1/Component 1",
            "/Targets/Target 1/Component 1/WindowList",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0",
            "/Targets/Target 1/Component 1/WindowList/BasePanelsList/JpegList1",
            "/Targets/Target 2",
            "/Targets/Target 2/Component 1",
            "/Targets/Target 2/Component 1/WindowList",
            "/Targets/Target 2/Component 1/WindowList/BasePanelsList",
            "/Services",
        ] {
            cfb.create_storage(st).unwrap();
        }
        let put = |c: &mut Cfb, p: &str, data: &[u8]| c.create_stream(p).unwrap().write_all(data).unwrap();
        put(&mut cfb, "/Services/TagDatabase", b"tags");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList", b"wl1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/WindowObject", b"wo1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/GraphicalObject", b"go1");
        put(&mut cfb, "/Targets/Target 1/Component 1/WindowList/BasePanelsList/JpegList1/JpegImageData", &[0xAA; 1024]);
        put(&mut cfb, "/Targets/Target 2/Component 1/WindowList/BasePanelsList/WindowList", b"wl2");
        cfb.flush().unwrap();
        let swx_bytes = cfb.into_inner().into_inner();

        {
            let mut zw = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
            let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1));
            zw.start_file("Demo.SwxCF", opts).unwrap();
            zw.write_all(&swx_bytes).unwrap();
            zw.add_directory("DataFilesBackup/", opts).unwrap();
            zw.finish().unwrap();
        }

        // read_swx_bytes + replace_swx (Deflate level 1)
        assert_eq!(read_swx_bytes(&src).unwrap(), swx_bytes);
        replace_swx(&src, &dst, &swx_bytes).unwrap();
        assert_eq!(read_swx_bytes(&dst).unwrap(), swx_bytes);

        // Selective readers
        let mut reopened = cfb::CompoundFile::open(Cursor::new(swx_bytes)).unwrap();
        let meta_only = target_screen_streams(&mut reopened, 0, false);
        let meta_paths: Vec<&str> = meta_only.iter().map(|(p, _)| p.as_str()).collect();
        assert!(meta_paths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList"));
        assert!(meta_paths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/Panel0/WindowObject"));
        assert!(!meta_paths.iter().any(|p| p.ends_with("GraphicalObject")));
        assert!(!meta_paths.iter().any(|p| p.contains("JpegImageData")));
        assert!(!meta_paths.iter().any(|p| p.contains("Target 2")));

        let with_go = target_screen_streams(&mut reopened, 0, true);
        assert!(with_go.iter().any(|(p, _)| p.ends_with("GraphicalObject")));
        assert!(!with_go.iter().any(|(p, _)| p.contains("JpegImageData")));

        let matched = target_streams_matching(&mut reopened, 0, |p| p.ends_with("TagDatabase") || p.ends_with("WindowList"));
        let mpaths: Vec<&str> = matched.iter().map(|(p, _)| p.as_str()).collect();
        assert!(mpaths.contains(&"/Services/TagDatabase"));
        assert!(mpaths.contains(&"/Targets/Target 1/Component 1/WindowList/BasePanelsList/WindowList"));
        assert!(!mpaths.iter().any(|p| p.contains("Target 2")));

        let under_t2 = streams_under(&mut reopened, "/Targets/Target 2");
        assert_eq!(under_t2.len(), 1);
        assert_eq!(under_t2[0].1, b"wl2");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
