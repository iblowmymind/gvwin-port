//! Packaged builds: the GVWin installation (disk, GVWIN.INI, germ, keyboard and help files)
//! travels inside the application as one xz-compressed tar archive, and runs from a per-user
//! data directory (see docs/packaging.md):
//!
//! - Windows: `%APPDATA%\gvwin-port`
//! - macOS: `~/Library/Application Support/gvwin-port`
//! - elsewhere: `$XDG_DATA_HOME/gvwin-port` (default `~/.local/share/gvwin-port`)
//!
//! (`GVWIN_DATA_DIR` names another directory.) When gvwin starts without `--dir` and finds the
//! archive, it uses that directory as its GVWin directory. If GVWIN.INI or the disk it names is
//! missing there, the archive is unpacked into it first; files already there are kept, so
//! GVWIN.INI, once created, stays the user's. Everything GlobalView writes (the disk, OUTLOAD,
//! SPOOL, GVWIN.INI) is in that directory.
//!
//! The archive is found next to the program: `../Resources/` (macOS app bundle),
//! `../share/gvwin-port/` (AppImage), the program's own directory, or appended to the
//! program itself (Windows): archive, then its length (u64 little-endian) and [`TRAILER_MAGIC`].
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

/// The archive's file name.
pub const PAYLOAD_NAME: &str = "gvwin-data.tar.xz";
/// Ends a program with an appended archive.
pub const TRAILER_MAGIC: &[u8; 8] = b"GVWPAYL1";

/// The per-user data directory (not created).
pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("GVWIN_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else {
        match std::env::var_os("XDG_DATA_HOME").filter(|d| Path::new(d).is_absolute()) {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("gvwin-port"))
}

/// Where the archive is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    File(PathBuf),
    /// appended to a program: `len` bytes at `offset`
    Appended { file: PathBuf, offset: u64, len: u64 },
}

impl Payload {
    pub fn open(&self) -> std::io::Result<Box<dyn Read>> {
        match self {
            Payload::File(p) => Ok(Box::new(File::open(p)?)),
            Payload::Appended { file, offset, len } => {
                let mut f = File::open(file)?;
                f.seek(SeekFrom::Start(*offset))?;
                Ok(Box::new(f.take(*len)))
            }
        }
    }
}

/// An archive appended to `file`, if there is one.
pub fn appended(file: &Path) -> Option<Payload> {
    let mut f = File::open(file).ok()?;
    let size = f.seek(SeekFrom::End(0)).ok()?;
    if size < 16 {
        return None;
    }
    f.seek(SeekFrom::End(-16)).ok()?;
    let mut t = [0u8; 16];
    f.read_exact(&mut t).ok()?;
    if &t[8..] != TRAILER_MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(t[..8].try_into().unwrap());
    (len <= size - 16).then(|| Payload::Appended { file: file.to_path_buf(), offset: size - 16 - len, len })
}

/// The archive that came with this program.
pub fn find_payload() -> Option<Payload> {
    if let Some(p) = std::env::var_os("GVWIN_PAYLOAD").filter(|p| !p.is_empty()) {
        return Some(Payload::File(p.into()));
    }
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe.parent()?;
    for cand in [dir.join("../Resources").join(PAYLOAD_NAME), dir.join("../share/gvwin-port").join(PAYLOAD_NAME), dir.join(PAYLOAD_NAME)] {
        if cand.is_file() {
            return Some(Payload::File(cand));
        }
    }
    appended(&exe)
}

/// True when `dir` holds a GVWin installation: GVWIN.INI and the disk it names.
pub fn installed(dir: &Path) -> bool {
    disk_path(dir).is_some()
}

/// The disk GVWIN.INI names, if it exists.
fn disk_path(dir: &Path) -> Option<PathBuf> {
    let ini = super::ini::Ini::load(&dir.join("GVWIN.INI")).ok()?;
    let disk = ini.get_or("Disk", "DiskPath", "GVWIN001.DSK").trim().to_string();
    let p = Path::new(&disk);
    if p.is_absolute() && !disk.contains('\\') && p.is_file() {
        return Some(p.to_path_buf());
    }
    find_ci(dir, disk.rsplit(['\\', '/']).next().unwrap_or(""))
}

/// `name` in `dir`, matching regardless of case (DOS names).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name) && e.path().is_file()).map(|e| e.path())
}

/// Unpack the archive into `dir`, leaving the files already there alone. Returns the number of
/// files written.
pub fn unpack(payload: &Payload, dir: &Path) -> Result<usize, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir_all(dir).map_err(fail)?;
    let xz = lzma_rust2::XzReader::new(std::io::BufReader::with_capacity(1 << 16, payload.open().map_err(fail)?), false);
    let mut tar = tar::Archive::new(xz);
    let mut n = 0;
    for e in tar.entries().map_err(fail)? {
        let mut e = e.map_err(fail)?;
        let rel = e.path().map_err(fail)?.into_owned();
        // only plain relative names: nothing outside dir
        if rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            continue;
        }
        let dest = dir.join(&rel);
        match e.header().entry_type() {
            tar::EntryType::Directory => std::fs::create_dir_all(&dest).map_err(fail)?,
            tar::EntryType::Regular => {
                let parent = dest.parent().unwrap_or(dir);
                let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if find_ci(parent, &name).is_some() {
                    continue;
                }
                std::fs::create_dir_all(parent).map_err(fail)?;
                // written under a temporary name first: an interrupted unpack leaves no partial file
                let tmp = parent.join(format!(".{name}.part"));
                let mut out = File::create(&tmp).map_err(fail)?;
                std::io::copy(&mut e, &mut out).map_err(|err| format!("{}: {err}", dest.display()))?;
                drop(out);
                std::fs::rename(&tmp, &dest).map_err(fail)?;
                n += 1;
            }
            _ => {}
        }
    }
    Ok(n)
}

/// For a packaged gvwin started without `--dir`: the data directory, set up from the archive
/// when it holds no installation yet. None when this is not a packaged gvwin.
pub fn prepare(args: &[String]) -> Option<Result<PathBuf, String>> {
    if args.iter().any(|a| a == "--dir" || a == "-h" || a == "--help") {
        return None;
    }
    let payload = find_payload()?;
    let Some(dir) = data_dir() else { return Some(Err("no per-user data directory (HOME or APPDATA is not set)".into())) };
    if !installed(&dir) {
        eprintln!("gvwin: unpacking GlobalView into {}", dir.display());
        if let Err(e) = unpack(&payload, &dir) {
            return Some(Err(e));
        }
        if !installed(&dir) {
            return Some(Err(format!("{}: the packaged GlobalView has no GVWIN.INI or disk", dir.display())));
        }
        // as GVWin Setup did for the time zone chosen at installation: the host's
        if let (Some(tp), Some(disk)) = (crate::hosttz::host(), disk_path(&dir)) {
            if let Ok(mut d) = pilotfs::open_disk(&disk) {
                let _ = pilotfs::timeparams::set_time_parameters(d.as_mut(), &tp);
            }
        }
    }
    Some(Ok(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut t = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            t.append_data(&mut h, name, *data).unwrap();
        }
        let tar = t.into_inner().unwrap();
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6)).unwrap();
        w.write_all(&tar).unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn unpack_keeps_existing_files() {
        let tmp = std::env::temp_dir().join(format!("gvwin-userdata-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("data");
        let xz = archive(&[("GVWIN.INI", b"[Disk]\nDiskPath=GVWIN001.DSK\n"), ("GVWIN001.DSK", b"disk"), ("FONTS/A.TTF", b"font")]);
        // appended to a "program"
        let exe = tmp.join("prog");
        std::fs::create_dir_all(&tmp).unwrap();
        let mut f = File::create(&exe).unwrap();
        f.write_all(b"program code").unwrap();
        f.write_all(&xz).unwrap();
        f.write_all(&(xz.len() as u64).to_le_bytes()).unwrap();
        f.write_all(TRAILER_MAGIC).unwrap();
        drop(f);
        let p = appended(&exe).unwrap();
        assert_eq!(p, Payload::Appended { file: exe.clone(), offset: 12, len: xz.len() as u64 });
        assert!(!installed(&dir));
        assert_eq!(unpack(&p, &dir).unwrap(), 3);
        assert!(installed(&dir));
        assert_eq!(std::fs::read(dir.join("FONTS/A.TTF")).unwrap(), b"font");
        // the user's GVWIN.INI stays; a missing disk comes back
        std::fs::write(dir.join("GVWIN.INI"), "[Disk]\nDiskPath=GVWIN001.DSK\n[Print]\nPaper=A4\n").unwrap();
        std::fs::remove_file(dir.join("GVWIN001.DSK")).unwrap();
        assert!(!installed(&dir));
        assert_eq!(unpack(&p, &dir).unwrap(), 1);
        assert!(std::fs::read_to_string(dir.join("GVWIN.INI")).unwrap().contains("A4"));
        assert_eq!(std::fs::read(dir.join("GVWIN001.DSK")).unwrap(), b"disk");
        assert!(appended(&dir.join("GVWIN.INI")).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
