//! PC File Access: the native counterpart of PCFILACC.EXE ("Guam File Server", server 1).
//! GlobalView's PC File Access icon shows PC directories as file drawers and copies files
//! both ways through it. Several connections may be open at once.
//!
//! Requests are records whose first byte is the command (PCFILACC dispatch 0x1bae); words and
//! dwords are little-endian. Every command answers with zero or more records and then the
//! status record {0}; an error is the record {0xff, word code, word length, text} (text =
//! GMESSAGE 0x14 + code) followed by {0}.
//!
//! | cmd | request | action |
//! |---|---|---|
//! | 1 | {1, word n, path} | set the absolute directory (drive required: 0x22); at a root {1} precedes {0} |
//! | 2 | {2, word n, name} | enter a subdirectory (no drive: 0x21) |
//! | 3 | {3} | go to the parent (at a root: 0x1c) |
//! | 4 | {4, word n, pattern} | list the directory (`*.*` if empty): one entry record each |
//! | 5 | {5, word n, name} | entry record of one file or directory |
//! | 6 | entry record | delete the file (LZOpenFile OF_DELETE); here it is kept in `DELETED` ([`super::keep`]), and nothing is deleted through a link to a directory |
//! | 7 | entry record | open the file for reading (LZOpenFile: SZDD-compressed files are read expanded) |
//! | 0xa | entry record | create (replace) the file for writing, a replaced one is kept as for 6; time and attributes are applied at close |
//! | 8 | {8} | read the open file: {5, dword size, bytes} as one record |
//! | 9 | {9} | entry record of the open file |
//! | 0xb | {0xb, dword n, bytes} | write to the open file |
//! | 0xc | {0xc} | nothing |
//! | 0xd | {0xd} | close the open file |
//! | 0xe | {0xe} | release the temporary drive alias used for `\\` paths (GVWin 2.3) |
//! | 0x64 | {0x64} | free bytes on the current drive: {0x64, dword bytes} (GVWin 2.3) |
//! | 0x65 | {0x65, byte typeMask} | drive letters: {5, dword count, letters}; mask bit0 fixed, bit1 remote, bit2 removable (GVWin 2.3) |
//! | 0xff | {0xff} | {0}, then the connection is closed |
//!
//! Entry record: {4, dword 0, dword time, dword size, byte attributes, byte name length, name};
//! attributes 0x01 read-only, 0x08 directory, 0x20 archive. Time is in seconds since 1 Jan 1901
//! (PCFILACC: Microsoft C 7 `mktime`, epoch 31 Dec 1899, plus 0xFE1D7B00 = -366 days).
use super::dospath::Drives;
use super::keep::Keep;
use super::xccs;
use mesa::agents::StreamService;
use std::collections::HashSet;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

pub const SERVER: u32 = 1;
/// Seconds between 1 Jan 1901 (Pilot) and 1 Jan 1970 (Unix).
const PILOT_UNIX: i64 = 2_177_452_800;

pub const MESSAGES: [&str; 0x24] = [
    "Press ENTER to continue.",
    "System Error.",
    "Bad Handle.",
    "Bad Parameter.",
    "Ill-behaved Agent, Boot Agent.",
    "No StrExit from Previous Session.",
    "No Message File Found.",
    "Invalid Message File.",
    "Undefined Return Code.",
    "Disk is Full.",
    "No Access to File.",
    "Date Cannot Be Set.",
    "File Cannot Be Resized.",
    "Cannot Create File.",
    "Write Failed.",
    "Read Failed.",
    "File Already Open.",
    "No File Open.",
    "Drive Either Invalid or Inaccessible.",
    "Invalid Path.",
    "Invalid Filename.",
    "File Not Found.",
    "File Size Does Not Match.",
    "Last Modified Date Does Not Match.",
    "File Attributes Do Not Match.",
    "File Types Do Not Match.",
    "Cannot Delete File.",
    "Cannot Pop Root Directory.",
    "Access Denied to Directory File.",
    "Access Denied to System File.",
    "Access Denied to Hidden File.",
    "Change Directory Failed.",
    "Drive May Not Be Specified.",
    "Drive Must Be Specified.",
    "DOS System Error.",
    "Invalid Command Received.",
];

mod err {
    pub const DISK_FULL: u16 = 0xa;
    pub const NO_ACCESS: u16 = 0xb;
    pub const CANNOT_CREATE: u16 = 0xe;
    pub const WRITE_FAILED: u16 = 0xf;
    #[allow(dead_code)]
    pub const READ_FAILED: u16 = 0x10;
    pub const ALREADY_OPEN: u16 = 0x11;
    pub const NO_FILE: u16 = 0x12;
    pub const BAD_DRIVE: u16 = 0x13;
    pub const BAD_PATH: u16 = 0x14;
    pub const NOT_FOUND: u16 = 0x16;
    pub const SIZE_MISMATCH: u16 = 0x17;
    pub const DATE_MISMATCH: u16 = 0x18;
    pub const POP_ROOT: u16 = 0x1c;
    pub const ACCESS_DIR: u16 = 0x1d;
    pub const NO_DRIVE_ALLOWED: u16 = 0x21;
    pub const DRIVE_REQUIRED: u16 = 0x22;
    pub const DOS_ERROR: u16 = 0x23;
}

enum Open {
    /// contents as LZRead returns them: SZDD-compressed files expanded (PCFILACC opens files
    /// with LZOpenFile)
    Read(Vec<u8>),
    Write { path: PathBuf, file: File, time: u32 },
}

pub struct PcFileService {
    drives: Drives,
    /// current directory as a DOS path, e.g. `C:\` or `C:\DOCS`
    cwd: String,
    open: Option<Open>,
    /// size and name (without directory) of the file last opened for reading: what cmd 9
    /// reports (conn+0x278 and the _splitpath name of cmd 7)
    last: (u32, String),
    /// files this connection opened for reading: deleting one of them is likely a Move
    read: HashSet<PathBuf>,
    keep: Keep,
    done: bool,
}

fn error(code: u16) -> Vec<u8> {
    let text = MESSAGES.get(code as usize - 1).copied().unwrap_or("");
    let mut r = vec![0xff];
    r.extend_from_slice(&code.to_le_bytes());
    r.extend_from_slice(&(text.len() as u16).to_le_bytes());
    r.extend_from_slice(text.as_bytes());
    r
}

fn str_arg(r: &[u8]) -> String {
    let n = u16::from_le_bytes([r.get(1).copied().unwrap_or(0), r.get(2).copied().unwrap_or(0)]) as usize;
    let s = r.get(3..(3 + n).min(r.len())).unwrap_or(&[]);
    winhelp::latin1(s).trim_end_matches('\0').to_string()
}

/// Entry-record requests (6, 7, 0xa): (time, size, name bytes, second name bytes). The second
/// name {byte m, name} after the first is the long name of cmd 0xa in long-file-name mode.
fn entry_arg(r: &[u8]) -> (u32, u32, Vec<u8>, Option<Vec<u8>>) {
    let le = |o: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| r.get(o + i).copied().unwrap_or(0)));
    let strip = |b: &[u8]| -> Vec<u8> { b.split(|&c| c == 0).next().unwrap_or(&[]).to_vec() };
    let n = r.get(0xe).copied().unwrap_or(0) as usize;
    let name = strip(r.get(0xf..(0xf + n).min(r.len())).unwrap_or(&[]));
    let long = r.get(0xf + n).map(|&m| strip(r.get(0x10 + n..(0x10 + n + m as usize).min(r.len())).unwrap_or(&[])));
    (le(5), le(9), name, long.filter(|l| !l.is_empty()))
}

/// A name from a delete or open request: XCCS -> ANSI (PCFILACC 0x10), then code page 1252.
fn request_name(b: &[u8]) -> String {
    winhelp::latin1(&xccs::to_ansi(b))
}

/// DOS and Windows cannot name a file with these; a host name that has them is not listed
/// (Pilot would send it back as a different path) and a request that has them fails.
fn bad_name(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20 || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

/// A wildcard in the last component of a request path: stat/OpenFile fail on it.
fn wild_name(s: &str) -> bool {
    s.rsplit(['\\', ':']).next().is_some_and(|l| l.contains(['?', '*']))
}

/// Free bytes on the file system holding `p`, capped at 32 bits like _dos_getdiskfree's
/// product (0x2c1e); None if unknown.
fn free_bytes(p: &std::path::Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64).min(u32::MAX as u64) as u32)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut a, mut t, mut f) = (0u64, 0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut a, &mut t, &mut f) } == 0 {
            return None;
        }
        Some(a.min(u32::MAX as u64) as u32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = p;
        None
    }
}

pub(crate) fn pilot_time(t: std::time::SystemTime) -> u32 {
    let unix = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    (unix + PILOT_UNIX).clamp(0, u32::MAX as i64) as u32
}

fn file_time(meta: &std::fs::Metadata) -> u32 {
    meta.modified().map(pilot_time).unwrap_or(0)
}

/// Drives selected by cmd 0x65's type mask, as FIL.EXE filters GetDriveType: removable
/// (type 2) is bit 2, fixed (type 3) bit 0, and remote (type 4) bit 1. Non-Windows
/// drive letters are the port's configured virtual mappings and count as fixed.
fn drive_letters(drives: &Drives, mask: u8) -> Vec<char> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let _ = drives;
        let mut out = Vec::new();
        for n in 0..26u8 {
            let c = (b'A' + n) as char;
            let root = format!("{c}:\\");
            let wide: Vec<u16> = std::ffi::OsStr::new(&root).encode_wide().chain(Some(0)).collect();
            let bit = match unsafe { GetDriveTypeW(wide.as_ptr()) } { 2 => 4, 3 => 1, 4 => 2, _ => 0 };
            if mask & bit != 0 {
                out.push(c);
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        if mask & 1 != 0 { drives.drives() } else { Vec::new() }
    }
}

/// Entry record {4, dword type, dword time, dword size, byte attributes, byte n, name}.
/// Attributes as 0x2840 maps them: archive 0x20, read-only 0x01, directory 0x08.
fn entry_raw(name: &[u8], kind: u32, meta: &std::fs::Metadata) -> Vec<u8> {
    let mut attr = if meta.is_dir() { 0x08 } else { 0x20 };
    if meta.permissions().readonly() {
        attr |= 0x01;
    }
    let size = if meta.is_dir() { 0 } else { meta.len().min(u32::MAX as u64) as u32 };
    let name = &name[..name.len().min(255)];
    let mut r = vec![4];
    r.extend_from_slice(&kind.to_le_bytes());
    r.extend_from_slice(&file_time(meta).to_le_bytes());
    r.extend_from_slice(&size.to_le_bytes());
    r.push(attr);
    r.push(name.len() as u8);
    r.extend_from_slice(name);
    r
}

/// Read a file as LZOpenFile/LZRead do: SZDD-compressed files expanded.
fn lz_read(p: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let raw = std::fs::read(p)?;
    Ok(crate::szdd::expand(&raw).unwrap_or(raw))
}

/// The GlobalView-document check of directory listings (0x3f80): a file of at least 0x82
/// bytes whose (LZ-expanded) header starts 17 EE 00 is a serialized GlobalView file. Its entry
/// carries the file type (big-endian dword at 0x0C) and the name "DOSNAME?GlobalView name"
/// (name at 0x1C, length byte at 0x81). Err if the file cannot be read.
fn gv_header(p: &std::path::Path) -> Result<Option<(u32, Vec<u8>)>, ()> {
    let mut head = [0u8; 4];
    {
        use std::io::Read;
        let mut f = File::open(p).map_err(|_| ())?;
        let n = f.read(&mut head).map_err(|_| ())?;
        if n < 4 || !(head[..3] == [0x17, 0xee, 0x00] || &head == b"SZDD") {
            return Ok(None);
        }
    }
    let data = lz_read(p).map_err(|_| ())?;
    if data.len() < 0x82 || data[..3] != [0x17, 0xee, 0x00] {
        return Ok(None);
    }
    // computed in 16 bits (0x441c): (byte 0xE << 8) + sign-extended byte 0xF, then widened
    // with sign extension; bytes 0xC and 0xD are not used
    let t = ((data[0xe] as u16) << 8).wrapping_add(data[0xf] as i8 as i16 as u16);
    let kind = t as i16 as i32 as u32;
    let n = (data[0x81] as usize).min(0x81 - 0x1c);
    Ok(Some((kind, data[0x1c..0x1c + n].to_vec())))
}

/// DOS wildcard match (`*`, `?`), case-insensitive; `*.*` matches names without a dot too.
pub fn wildcard(pat: &str, name: &str) -> bool {
    if pat == "*.*" || pat == "*" {
        return true;
    }
    fn m(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => m(&p[1..], n) || (!n.is_empty() && m(p, &n[1..])),
            (Some(b'?'), Some(_)) => m(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => m(&p[1..], &n[1..]),
            _ => false,
        }
    }
    m(pat.as_bytes(), name.as_bytes())
}

/// Resolve `.` and `..` in a drive-absolute DOS path (as getcwd reports the directory after a
/// chdir): `X:\` for the root, else `X:\A\B`. `..` stops at the root.
fn normalize(dos: &str) -> String {
    let (drive, rest) = dos.split_at(2.min(dos.len()));
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split(['\\', '/']) {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    format!("{}\\{}", drive.to_ascii_uppercase(), parts.join("\\"))
}

fn has_drive(s: &str) -> bool {
    s.as_bytes().get(1) == Some(&b':')
}

/// The 0x291a guard of delete and open-for-read: the request's time (2-second DOS
/// resolution) and size must be those of the file, else 0x18 / 0x17.
fn check_same(meta: &std::fs::Metadata, time: u32, size: u32) -> Result<(), u16> {
    if time / 2 != file_time(meta) / 2 {
        return Err(err::DATE_MISMATCH);
    }
    if size as u64 != meta.len() {
        return Err(err::SIZE_MISMATCH);
    }
    Ok(())
}

impl PcFileService {
    pub fn new(drives: Drives, keep: Keep) -> Self {
        let cwd = if cfg!(windows) { "C:\\".to_string() } else { format!("{}:\\", drives.drives().first().copied().unwrap_or('C')) };
        PcFileService { drives, cwd, open: None, last: (0, String::new()), read: HashSet::new(), keep, done: false }
    }

    /// Combine the current directory and a request name as 0x29d2 does: `X:...` as it is
    /// (drive uppercased), `\...` on the current drive, anything else below the directory.
    fn join(&self, name: &str) -> String {
        if has_drive(name) {
            let mut s = name.to_string();
            s[..1].make_ascii_uppercase();
            s
        } else if name.starts_with('\\') {
            format!("{}{name}", &self.cwd[..2.min(self.cwd.len())])
        } else if self.cwd.ends_with('\\') {
            format!("{}{name}", self.cwd)
        } else {
            format!("{}\\{name}", self.cwd)
        }
    }

    fn host(&self, dos: &str) -> Result<PathBuf, u16> {
        self.drives.host(dos).ok_or(err::BAD_DRIVE)
    }

    /// True if `p` (the host path of `dos`) is a link to a directory, or is reached through a
    /// link below its drive's root. GlobalView sees such a link as a folder: deleting or moving
    /// a folder that holds one would empty the directory it points to, which may be anywhere.
    /// Links on the way to the home folder itself (/home -> /var/home) do not count.
    fn through_link(&self, dos: &str, p: &std::path::Path) -> bool {
        let link = |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
        let root = self.drives.host(&format!("{}\\", &dos[..2.min(dos.len())]));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if p.is_dir() && link(p) {
            return true;
        }
        p.ancestors()
            .skip(1)
            .take_while(|a| root.as_deref() != Some(*a))
            .any(|a| link(a) && !home.as_ref().is_some_and(|h| h.starts_with(a)))
    }

    /// A request in words, for the log of deletions.
    fn describe(&self, r: &[u8]) -> Option<String> {
        let cmd = r.first().copied()?;
        let what = match cmd {
            1 => "set folder",
            2 => "enter folder",
            3 => "parent folder",
            4 | 5 => "list",
            6 => "delete",
            7 => "read",
            0xa => "write",
            0xb => "data",
            0xd => "close",
            0xff => "end",
            _ => return None,
        };
        let arg = match cmd {
            1 | 2 | 4 | 5 => format!(" {:?}", str_arg(r)),
            6 | 7 | 0xa => {
                let (_, size, name, long) = entry_arg(r);
                let long = long.map(|l| format!(" ({:?})", request_name(&l))).unwrap_or_default();
                format!(" {:?}{long}, {size} bytes", request_name(&name))
            }
            0xb => format!(" {} bytes", r.len().saturating_sub(5)),
            _ => String::new(),
        };
        Some(format!("{cmd:#x} {what}{arg} in {}", self.cwd))
    }

    /// chdir to a drive-absolute path; `unmapped` is the error for a drive that cannot be
    /// selected.
    fn chdir(&mut self, dos: &str, unmapped: u16, failed: u16, root_flag: bool) -> Result<Vec<Vec<u8>>, u16> {
        if dos.len() < 3 {
            // chdir("") fails
            return Err(err::BAD_PATH);
        }
        let d = normalize(dos);
        let p = self.drives.host(&d).ok_or(unmapped)?;
        if !p.is_dir() {
            return Err(failed);
        }
        self.cwd = d;
        Ok(if root_flag && self.cwd.ends_with('\\') { vec![vec![1]] } else { Vec::new() })
    }

    /// Directory listing of cmds 4 and 5 (long-file-name mode, MyFind/MyNext): the pattern may
    /// carry a path (0x29d2); "." and ".." are listed below a root. Entries: (ANSI name, host
    /// name, metadata).
    fn find(&self, pattern: &str) -> Option<(PathBuf, Vec<(Vec<u8>, String, std::fs::Metadata)>)> {
        let pat = if pattern.is_empty() { "*.*" } else { pattern };
        let full = self.join(pat);
        let cut = full.rfind('\\')?;
        let (dir, pat) = (&full[..cut.max(2)], &full[cut + 1..]);
        let dir = if dir.len() == 2 { format!("{dir}\\") } else { dir.to_string() };
        let at_root = normalize(&dir).ends_with('\\');
        let hdir = self.drives.host(&dir)?;
        let rd = std::fs::read_dir(&hdir).ok()?;
        let mut out = Vec::new();
        if !at_root {
            for d in [".", ".."] {
                if wildcard(pat, d) {
                    if let Ok(m) = std::fs::metadata(hdir.join(d)) {
                        out.push((d.as_bytes().to_vec(), d.to_string(), m));
                    }
                }
            }
        }
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            // long-file-name mode lists hidden files too (MyFind ignores the attribute mask);
            // names Windows could not have, or that code page 1252 cannot spell, are left out
            let ansi = winhelp::to_ansi(&n);
            if bad_name(&n) || winhelp::latin1(&ansi) != n || !wildcard(pat, &n) {
                continue;
            }
            if let Ok(m) = std::fs::metadata(e.path()) {
                out.push((ansi, n, m));
            }
        }
        if matches!(pat, "*.*" | "*") {
            self.keep.listed(&hdir, out.iter().map(|e| e.1.clone()).filter(|n| n != "." && n != "..").collect());
        }
        Some((hdir, out))
    }

    fn handle(&mut self, r: &[u8]) -> Result<Vec<Vec<u8>>, u16> {
        match r.first().copied().unwrap_or(0) {
            1 => {
                // set the absolute directory (0x2c7c)
                let p = str_arg(r);
                let b = p.as_bytes();
                if b.len() < 2 || b[1] != b':' {
                    return Err(err::DRIVE_REQUIRED);
                }
                if !(b[0] as char).is_ascii_alphabetic() {
                    return Err(err::BAD_DRIVE);
                }
                let p = format!("{}{}", (b[0] as char).to_ascii_uppercase(), &p[1..]);
                // long-file-name mode: no {1} at a root for this command (0x2d6c)
                self.chdir(&p, err::BAD_DRIVE, err::BAD_PATH, false)
            }
            2 => {
                // enter a directory (0x2e98)
                let n = str_arg(r);
                if has_drive(&n) {
                    return Err(err::NO_DRIVE_ALLOWED);
                }
                let d = self.join(&n);
                self.chdir(&d, err::DOS_ERROR, err::BAD_PATH, true)
            }
            3 => {
                // parent directory (0x3096)
                if self.cwd.ends_with('\\') {
                    return Err(err::POP_ROOT);
                }
                let d = format!("{}\\..", self.cwd);
                self.chdir(&d, err::DOS_ERROR, err::NO_ACCESS, true)
            }
            4 => {
                // sorted listing with GlobalView-document recognition (0x328e)
                let Some((hdir, mut v)) = self.find(&str_arg(r)) else { return Ok(Vec::new()) };
                // directories first, then by name (0x458a)
                v.sort_by(|a, b| b.2.is_dir().cmp(&a.2.is_dir()).then_with(|| a.0.cmp(&b.0)));
                let mut out = Vec::new();
                let mut unreadable = false;
                for (dos, host, meta) in &v {
                    let mut kind = 0;
                    // names go out in XCCS (0x8d0)
                    let mut name = xccs::from_ansi(dos);
                    if !meta.is_dir() && meta.len() >= 0x82 {
                        match gv_header(&hdir.join(host)) {
                            Ok(Some((k, long))) => {
                                kind = k;
                                name.push(b'?');
                                name.extend_from_slice(&long);
                            }
                            Ok(None) => {}
                            Err(()) => unreadable = true,
                        }
                    }
                    // the name and its length byte must fit (the original overflows a 260-byte field)
                    if name.len() <= 255 {
                        out.push(entry_raw(&name, kind, meta));
                    }
                }
                if unreadable {
                    out.push(error(err::NOT_FOUND));
                }
                Ok(out)
            }
            5 => {
                // unsorted listing, no header check (0x4974)
                let Some((_, v)) = self.find(&str_arg(r)) else { return Ok(Vec::new()) };
                Ok(v.iter().map(|(dos, _, _)| xccs::from_ansi(dos)).zip(v.iter()).filter(|(n, _)| n.len() <= 255).map(|(n, (_, _, m))| entry_raw(&n, 0, m)).collect())
            }
            6 => {
                // delete a file or an empty directory (0x4c2a)
                let (time, size, name, _) = entry_arg(r);
                let name = request_name(&name);
                if wild_name(&name) {
                    return Err(err::NOT_FOUND);
                }
                if has_drive(&name) && !(name.as_bytes()[0] as char).is_ascii_alphabetic() {
                    return Err(err::BAD_DRIVE);
                }
                let dos = self.join(&name);
                let p = self.host(&dos).map_err(|_| err::NOT_FOUND)?;
                let meta = std::fs::metadata(&p).map_err(|_| err::NOT_FOUND)?;
                if self.through_link(&dos, &p) {
                    return Err(err::NO_ACCESS);
                }
                let io = |e: std::io::Error| match e.kind() {
                    std::io::ErrorKind::NotFound => err::NOT_FOUND,
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::DirectoryNotEmpty => err::NO_ACCESS,
                    _ => err::DOS_ERROR,
                };
                if meta.is_dir() {
                    // rmdir: empty directories only
                    std::fs::remove_dir(&p).map_err(io)?;
                    self.keep.removed_dir(&p);
                    return Ok(Vec::new());
                }
                if meta.permissions().readonly() {
                    return Err(err::NO_ACCESS);
                }
                check_same(&meta, time, size)?;
                self.keep.delete(&p, self.read.contains(&p)).map_err(io)?;
                Ok(Vec::new())
            }
            7 => {
                // open for reading (0x50f2: LZOpenFile OF_READ, so SZDD files read expanded)
                if self.open.is_some() {
                    return Err(err::ALREADY_OPEN);
                }
                let (time, size, name, _) = entry_arg(r);
                let name = request_name(&name);
                if wild_name(&name) {
                    return Err(err::NOT_FOUND);
                }
                if has_drive(&name) && !(name.as_bytes()[0] as char).is_ascii_alphabetic() {
                    return Err(err::BAD_DRIVE);
                }
                let p = self.host(&self.join(&name)).map_err(|_| err::NOT_FOUND)?;
                let meta = std::fs::metadata(&p).map_err(|_| err::NOT_FOUND)?;
                if meta.is_dir() {
                    return Err(err::ACCESS_DIR);
                }
                check_same(&meta, time, size)?;
                let data = lz_read(&p).map_err(|_| err::NOT_FOUND)?;
                let base = name.rsplit(['\\', ':']).next().unwrap_or(&name).to_string();
                self.last = (data.len() as u32, base);
                self.open = Some(Open::Read(data));
                self.read.insert(p);
                Ok(Vec::new())
            }
            8 => {
                // read the open file (0x5502): one record {5, dword size, data}; nothing for an
                // empty file
                match self.open.as_ref() {
                    None => Err(err::NO_FILE),
                    Some(Open::Write { .. }) => Err(err::READ_FAILED),
                    Some(Open::Read(data)) if data.is_empty() => Ok(Vec::new()),
                    Some(Open::Read(data)) => {
                        let mut rec = vec![5];
                        rec.extend_from_slice(&(data.len() as u32).to_le_bytes());
                        rec.extend_from_slice(data);
                        Ok(vec![rec])
                    }
                }
            }
            9 => {
                // the open file (0x577e): time and attributes 0, size of the last open
                let (size, name) = &self.last;
                let name = winhelp::to_ansi(name);
                let name = &name[..name.len().min(255)];
                let mut e = vec![4, 0, 0, 0, 0, 0, 0, 0, 0];
                e.extend_from_slice(&size.to_le_bytes());
                e.push(0);
                e.push(name.len() as u8);
                e.extend_from_slice(name);
                Ok(vec![e])
            }
            0xa => {
                // create or replace for writing (0x5980); {2} when a file was replaced
                if self.open.is_some() {
                    return Err(err::ALREADY_OPEN);
                }
                let (time, need, name, long) = entry_arg(r);
                // the names are not converted in this command (0x5a71)
                let name = winhelp::latin1(&name);
                if has_drive(&name) && !(name.as_bytes()[0] as char).is_ascii_alphabetic() {
                    return Err(err::BAD_DRIVE);
                }
                // long-file-name mode: the second name, joined like any name (0x5aae), is the
                // one created
                let name = long.map(|l| winhelp::latin1(&l)).unwrap_or(name);
                if wild_name(&name) || name.rsplit(['\\', ':']).next().is_some_and(bad_name) {
                    return Err(err::CANNOT_CREATE);
                }
                let p = self.host(&self.join(&name))?;
                let existed = match std::fs::metadata(&p) {
                    Ok(m) if m.is_dir() => return Err(err::ACCESS_DIR),
                    Ok(m) if m.permissions().readonly() => return Err(err::NO_ACCESS),
                    Ok(_) => true,
                    Err(_) => false,
                };
                // free space on the current directory's drive must hold the announced size
                // (0x5bec; checked here before an existing file is truncated)
                let free = self.drives.host(&self.cwd).and_then(|d| free_bytes(&d)).unwrap_or(0);
                if free < need {
                    return Err(err::DISK_FULL);
                }
                if existed {
                    self.keep.replace(&p).map_err(|e| if e.kind() == std::io::ErrorKind::StorageFull { err::DISK_FULL } else { err::NO_ACCESS })?;
                }
                let file = File::create(&p).map_err(|_| if existed { err::DOS_ERROR } else { err::CANNOT_CREATE })?;
                self.open = Some(Open::Write { path: p, file, time });
                Ok(if existed { vec![vec![2]] } else { Vec::new() })
            }
            0xb => {
                // write (0x5fe0): data from offset 5, the dword at 1 is not used
                let Some(open) = self.open.as_mut() else { return Err(err::NO_FILE) };
                let Open::Write { file, .. } = open else { return Err(err::WRITE_FAILED) };
                file.write_all(r.get(5..).unwrap_or(&[])).map_err(|_| err::WRITE_FAILED)?;
                Ok(Vec::new())
            }
            0xc => Ok(Vec::new()),
            0xe => {
                // GVWin 2.3 releases the temporary drive letter it assigns for \\ paths.
                // The port resolves host paths directly, so there is no alias to release.
                Ok(Vec::new())
            }
            0x64 => {
                // GVWin 2.3: free bytes on the drive containing the current directory;
                // an inaccessible drive reports zero rather than an error.
                let free = self.drives.host(&self.cwd).and_then(|p| free_bytes(&p)).unwrap_or(0);
                let mut rec = vec![0x64];
                rec.extend_from_slice(&free.to_le_bytes());
                Ok(vec![rec])
            }
            0x65 => {
                // GVWin 2.3: enumerate host drives whose GetDriveType class is selected
                // by the request mask.
                let letters = drive_letters(&self.drives, r.get(1).copied().unwrap_or(0));
                let mut rec = vec![5];
                rec.extend_from_slice(&(letters.len() as u32).to_le_bytes());
                rec.extend(letters.iter().map(|c| *c as u8));
                Ok(vec![rec])
            }
            0xd => match self.open.take() {
                // close (0x61a2): a file written gets the request's modification time
                Some(Open::Write { path, file, time }) => {
                    drop(file);
                    let unix = time as i64 - PILOT_UNIX;
                    if time != 0 && unix >= 0 {
                        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(unix as u64);
                        if let Ok(f) = File::options().write(true).open(&path) {
                            let _ = f.set_modified(t);
                        }
                    }
                    Ok(Vec::new())
                }
                Some(Open::Read(_)) => Ok(Vec::new()),
                None => Err(err::NO_FILE),
            },
            0xff => {
                self.open = None;
                self.done = true;
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }
}

impl StreamService for PcFileService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let cmd = r.first().copied().unwrap_or(0);
        // other commands are ignored without a reply (0x1c8c)
        if !matches!(cmd, 1..=0xe | 0x64..=0x65 | 0xff) {
            return Vec::new();
        }
        if let Some(text) = self.describe(r) {
            self.keep.request(text);
        }
        let mut out = match self.handle(r) {
            Ok(v) => v,
            Err(code) => {
                self.keep.request(format!("  refused: {}", MESSAGES.get(code as usize - 1).copied().unwrap_or("")));
                vec![error(code)]
            }
        };
        out.push(vec![0]);
        out
    }
    fn finished(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(cmd: u8, t: &str) -> Vec<u8> {
        let mut v = vec![cmd];
        v.extend_from_slice(&(t.len() as u16).to_le_bytes());
        v.extend_from_slice(t.as_bytes());
        v
    }
    fn e(cmd: u8, name: &str) -> Vec<u8> {
        let mut v = vec![cmd, 0, 0, 0, 0];
        v.extend_from_slice(&(PILOT_UNIX as u32 + 1_000_000_000).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.push(0x20);
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
        v
    }
    #[test]
    fn wild() {
        assert!(wildcard("*.TXT", "a.txt"));
        assert!(!wildcard("*.TXT", "a.doc"));
        assert!(wildcard("A?C", "abc"));
    }
    fn e_ts(cmd: u8, name: &str, time: u32, size: u32) -> Vec<u8> {
        let mut v = vec![cmd, 0, 0, 0, 0];
        v.extend_from_slice(&time.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.push(0x20);
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
        v
    }
    fn le(r: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(r[o..o + 4].try_into().unwrap())
    }
    #[test]
    fn gvwin23_commands() {
        if cfg!(windows) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gvpcfile23{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), Keep::new(&dir.with_extension("gvwin"), true));
        assert_eq!(svc.receive(&[0xe], None), vec![vec![0]]);
        let space = svc.receive(&[0x64], None);
        assert_eq!(space.len(), 2);
        assert_eq!(space[0][0], 0x64);
        assert_eq!(space[0].len(), 5);
        assert_eq!(space[1], vec![0]);
        assert_eq!(svc.receive(&[0x65, 1], None), vec![[vec![5, 3, 0, 0, 0], b"CDZ".to_vec()].concat(), vec![0]]);
        assert_eq!(svc.receive(&[0x65, 2], None), vec![vec![5, 0, 0, 0, 0], vec![0]]);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn round_trip() {
        if cfg!(windows) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gvpcfile{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), Keep::new(&dir.with_extension("gvwin"), true));
        // long-file-name mode: cmd 1 sends no {1} at a root
        assert_eq!(svc.receive(&s(1, "D:\\"), None), vec![vec![0]]);
        assert_eq!(svc.receive(&s(2, "sub"), None), vec![vec![0]]);
        assert_eq!(svc.cwd, "D:\\sub");
        // create a file: {0} for a new one
        assert_eq!(svc.receive(&e(0xa, "HELLO.TXT"), None), vec![vec![0]]);
        let mut w = vec![0xb];
        w.extend_from_slice(&5u32.to_le_bytes());
        w.extend_from_slice(b"hello");
        assert_eq!(svc.receive(&w, None), vec![vec![0]]);
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        assert_eq!(std::fs::read(dir.join("Sub/HELLO.TXT")).unwrap(), b"hello");
        let time = PILOT_UNIX as u32 + 1_000_000_000;
        // list: "." and ".." below the root, directories first, the file with its time
        let l = svc.receive(&s(4, ""), None);
        let names: Vec<&[u8]> = l.iter().filter(|r| r[0] == 4).map(|r| &r[0xf..]).collect();
        assert_eq!(names, vec![&b"."[..], b"..", b"HELLO.TXT"]);
        assert_eq!(le(&l[2], 5), time);
        assert_eq!(le(&l[2], 9), 5);
        // cmd 5 lists too; no match is just {0}
        assert_eq!(svc.receive(&s(5, "HELLO.*"), None).len(), 2);
        assert_eq!(svc.receive(&s(5, "NONE.*"), None), vec![vec![0]]);
        // read it back (guard: request time and size must be the file's)
        assert_eq!(svc.receive(&e_ts(7, "hello.txt", time, 5), None), vec![vec![0]]);
        let d = svc.receive(&[8], None);
        assert_eq!(&d[0][5..], b"hello");
        let i = svc.receive(&[9], None);
        assert_eq!((le(&i[0], 5), le(&i[0], 9), &i[0][0xf..]), (0, 5, &b"hello.txt"[..]));
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        assert_eq!(svc.receive(&e_ts(7, "hello.txt", time, 4), None)[0], error(0x17));
        // replacing answers {2}
        assert_eq!(svc.receive(&e(0xa, "HELLO.TXT"), None), vec![vec![2], vec![0]]);
        let mut w = vec![0xb, 0, 0, 0, 0];
        w.extend_from_slice(b"hello!");
        svc.receive(&w, None);
        svc.receive(&[0xd], None);
        // SZDD-compressed files read expanded, as through LZOpenFile; the file is untouched
        let mut z = b"SZDD\x88\xf0\x27\x33A_".to_vec();
        z.extend_from_slice(&5u32.to_le_bytes());
        z.push(0xff);
        z.extend_from_slice(b"world");
        std::fs::write(dir.join("Sub/W.TX_"), &z).unwrap();
        let wt = pilot_time(std::fs::metadata(dir.join("Sub/W.TX_")).unwrap().modified().unwrap());
        assert_eq!(svc.receive(&e_ts(7, "W.TX_", wt, z.len() as u32), None), vec![vec![0]]);
        let d = svc.receive(&[8], None);
        assert_eq!(&d[0][1..], [&5u32.to_le_bytes()[..], b"world"].concat());
        assert_eq!(le(&svc.receive(&[9], None)[0], 9), 5);
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        assert_eq!(std::fs::read(dir.join("Sub/W.TX_")).unwrap(), z);
        // a serialized GlobalView file is listed with its type and "DOS?GlobalView" name
        let mut gv = vec![0u8; 0x100];
        gv[..4].copy_from_slice(&[0x17, 0xee, 0x00, 0x01]);
        gv[0xc..0x10].copy_from_slice(&0x1234u32.to_be_bytes());
        gv[0x1c..0x1c + 9].copy_from_slice(b"My Report");
        gv[0x81] = 9;
        std::fs::write(dir.join("Sub/REP.GV"), &gv).unwrap();
        let l = svc.receive(&s(4, "REP.GV"), None);
        assert_eq!((le(&l[0], 1), &l[0][0xf..]), (0x1234, &b"REP.GV?My Report"[..]));
        // delete: only when time and size match
        let ht = pilot_time(std::fs::metadata(dir.join("Sub/HELLO.TXT")).unwrap().modified().unwrap());
        assert_eq!(svc.receive(&e_ts(6, "hello.txt", ht, 5), None)[0], error(0x17));
        assert_eq!(svc.receive(&e_ts(6, "hello.txt", ht ^ 4, 6), None)[0], error(0x18));
        assert!(dir.join("Sub/HELLO.TXT").exists());
        assert_eq!(svc.receive(&e_ts(6, "hello.txt", ht, 6), None), vec![vec![0]]);
        assert!(!dir.join("Sub/HELLO.TXT").exists());
        assert_eq!(svc.receive(&e(6, "hello.txt"), None)[0], error(0x16));
        // names: "\X" is on the current drive's root, ".." stays inside the drive
        assert_eq!(svc.join("\\X"), "D:\\X");
        assert_eq!(svc.join("e:\\Y"), "E:\\Y");
        assert_eq!(svc.receive(&s(2, "..\\..\\.."), None), vec![vec![1], vec![0]]);
        assert_eq!(svc.cwd, "D:\\");
        // parent of the root
        assert_eq!(svc.receive(&[3], None)[0][0], 0xff);
        // an empty directory is removed with rmdir
        assert_eq!(svc.receive(&e(6, "SUB\\..\\EMPTY"), None)[0], error(0x16));
        std::fs::create_dir(dir.join("EMPTY")).unwrap();
        assert_eq!(svc.receive(&e(6, "EMPTY"), None), vec![vec![0]]);
        // names: XCCS out (é -> C2 'e'), XCCS in; hidden files listed; impossible names left out
        std::fs::write(dir.join("caf\u{e9}.txt"), b"x").unwrap();
        std::fs::write(dir.join(".hidden"), b"x").unwrap();
        std::fs::write(dir.join("a\\b"), b"x").unwrap();
        std::fs::write(dir.join("\u{15f}.txt"), b"x").unwrap();
        let l = svc.receive(&s(4, ""), None);
        let names: Vec<&[u8]> = l.iter().filter(|r| r[0] == 4).map(|r| &r[0xf..]).collect();
        assert_eq!(names[0], b"Sub"); // directories first
        assert!(names.contains(&&b"caf\xc2e.txt"[..]) && names.contains(&&b".hidden"[..]));
        assert!(!names.iter().any(|n| n.contains(&b'\\') || n.starts_with(b"\xc5")));
        let ct = pilot_time(std::fs::metadata(dir.join("caf\u{e9}.txt")).unwrap().modified().unwrap());
        let mut req = e_ts(7, "", ct, 1);
        req.truncate(0xe);
        req.push(9);
        req.extend_from_slice(b"caf\xc2e.txt");
        assert_eq!(svc.receive(&req, None), vec![vec![0]]);
        assert_eq!(&svc.receive(&[8], None)[0][5..], b"x");
        svc.receive(&[0xd], None);
        // wildcards in a request fail; cmd 0xa uses the second (long) name, joined to the cwd
        assert_eq!(svc.receive(&e(6, "*.TXT"), None)[0], error(0x16));
        assert_eq!(svc.receive(&e(0xa, "A?.TXT"), None)[0], error(0xe));
        let mut req = e(0xa, "LONGNA~1.TXT");
        req.push(13);
        req.extend_from_slice(b"Long name.txt");
        assert_eq!(svc.receive(&req, None), vec![vec![0]]);
        svc.receive(&[0xd], None);
        assert!(dir.join("Long name.txt").exists() && !dir.join("LONGNA~1.TXT").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(dir.with_extension("gvwin"));
    }

    /// Every file below `dir`: (path, contents).
    fn tree(dir: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                out.extend(tree(&e.path()));
            } else {
                out.insert(e.path(), std::fs::read(e.path()).unwrap());
            }
        }
        out
    }
    /// The entry record of a listing as request `cmd` (what GlobalView sends back).
    fn back(cmd: u8, entry: &[u8]) -> Vec<u8> {
        let mut r = entry.to_vec();
        r[0] = cmd;
        r
    }
    #[test]
    fn nothing_is_lost() {
        if cfg!(windows) {
            return;
        }
        let top = std::env::temp_dir().join(format!("gvpckeep{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let (dir, gv) = (top.join("docs"), top.join("gvwin"));
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        std::fs::create_dir_all(&gv).unwrap();
        for i in 0..200usize {
            let name = ["a.txt", "Long name.pdf", "caf\u{e9}.doc", "x, y (1).c", ".dot", "\u{15f}ey.txt", "NOEXT"][i % 7];
            let d = if i % 5 == 0 { dir.join("Sub") } else { dir.clone() };
            std::fs::write(d.join(format!("{i}{name}")), vec![i as u8; i * 37]).unwrap();
        }
        let before = tree(&dir);
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), Keep::new(&gv, true));
        // open the folders, copy every file out of them, copy new files in: all still there
        let mut listed = Vec::new();
        for d in ["D:\\", "D:\\Sub"] {
            assert_eq!(svc.receive(&s(1, d), None), vec![vec![0]]);
            svc.receive(&s(5, ""), None);
            for r in svc.receive(&s(4, ""), None).iter().filter(|r| r[0] == 4 && r[0xd] & 8 == 0) {
                assert_eq!(svc.receive(&back(7, r), None), vec![vec![0]]);
                svc.receive(&[8], None);
                svc.receive(&[0xd], None);
                listed.push((d, r.clone()));
            }
            assert_eq!(svc.receive(&e(0xa, "NEW.TXT"), None), vec![vec![0]]);
            svc.receive(&[0xb, 0, 0, 0, 0, 1], None);
            svc.receive(&[0xd], None);
        }
        let after = tree(&dir);
        assert!(before.iter().all(|(p, d)| after.get(p) == Some(d)));
        assert_eq!(after.len(), before.len() + 2);
        assert!(tree(&gv).is_empty());
        // delete all that was listed, as a Move does: the folder loses it, DELETED has it
        for (d, r) in &listed {
            svc.receive(&s(1, d), None);
            assert_eq!(svc.receive(&back(6, r), None), vec![vec![0]]);
        }
        let left = tree(&dir);
        let gone: Vec<_> = before.iter().filter(|(p, _)| !left.contains_key(*p)).collect();
        assert_eq!(gone.len(), listed.len());
        // names code page 1252 cannot spell were never listed
        assert!(before.len() > listed.len() && left.keys().any(|p| p.to_string_lossy().contains('\u{15f}')));
        let kept = tree(&gv);
        for (p, data) in &gone {
            assert!(kept.iter().any(|(k, d)| k.file_name() == p.file_name() && d == *data), "{p:?}");
        }
        let log = std::fs::read_to_string(gv.join("DELETED/LOG.TXT")).unwrap();
        assert_eq!(log.matches("deleted after being read").count(), listed.len());
        // a second file of the same name, replaced: the old contents are kept as well
        std::fs::write(dir.join("1Long name.pdf"), b"old").unwrap();
        svc.receive(&s(1, "D:\\"), None);
        assert_eq!(svc.receive(&e(0xa, "1Long name.pdf"), None), vec![vec![2], vec![0]]);
        svc.receive(&[0xd], None);
        assert!(tree(&gv).iter().any(|(k, d)| k.ends_with("1Long name~2.pdf") && d == b"old"));
        // DELETED cannot be written: the delete and the replacement fail, the file stays
        std::fs::write(dir.join("keep.txt"), b"mine").unwrap();
        std::fs::write(top.join("file"), b"").unwrap();
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), Keep::new(&top.join("file"), true));
        svc.receive(&s(1, "D:\\"), None);
        let r = svc.receive(&s(4, "keep.txt"), None).remove(0);
        assert_eq!(svc.receive(&back(6, &r), None)[0][0], 0xff);
        assert_eq!(svc.receive(&e(0xa, "keep.txt"), None)[0], error(err::NO_ACCESS));
        assert_eq!(std::fs::read(dir.join("keep.txt")).unwrap(), b"mine");
        // keep_deleted = false: gone for good, but logged
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), Keep::new(&top.join("off"), false));
        svc.receive(&s(1, "D:\\"), None);
        assert_eq!(svc.receive(&back(6, &r), None), vec![vec![0]]);
        let off = tree(&top.join("off"));
        assert!(!dir.join("keep.txt").exists() && off.len() == 1 && off.keys().all(|p| p.ends_with("LOG.TXT")));
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A folder holding a link to a directory elsewhere, deleted as GlobalView does it (every
    /// file, entering what is listed as a folder): what the link points to stays.
    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_by_deletes() {
        use std::os::unix::fs::symlink;
        let top = std::env::temp_dir().join(format!("gvpclink{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let (real, drive, outside) = (top.join("real"), top.join("drive"), top.join("outside"));
        std::fs::create_dir_all(real.join("Tool")).unwrap();
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        for f in ["a.txt", "b.txt", "deep/c.txt"] {
            std::fs::write(outside.join(f), f).unwrap();
        }
        std::fs::write(real.join("Tool/own.txt"), b"own").unwrap();
        std::fs::write(real.join("target.txt"), b"target").unwrap();
        symlink(&outside, real.join("Tool/lib")).unwrap();
        symlink("../target.txt", real.join("Tool/one.txt")).unwrap();
        // the drive itself may be a link
        symlink(&real, &drive).unwrap();
        let mut svc = PcFileService::new(Drives::new([('D', drive.clone())]), Keep::new(&top, true));
        fn empty(svc: &mut PcFileService, dir: &str) {
            svc.receive(&s(1, dir), None);
            for r in svc.receive(&s(4, ""), None).iter().filter(|r| r[0] == 4 && r[0xf] != b'.') {
                if r[0xd] & 8 != 0 {
                    empty(svc, &format!("{dir}\\{}", String::from_utf8_lossy(&r[0xf..])));
                    svc.receive(&s(1, dir), None);
                }
                svc.receive(&back(6, r), None);
            }
        }
        empty(&mut svc, "D:\\Tool");
        assert_eq!(tree(&outside).len(), 3);
        assert!(std::fs::symlink_metadata(real.join("Tool/lib")).is_ok());
        // ordinary files, and links to files (the link, not its target), are deleted
        assert!(!real.join("Tool/own.txt").exists() && std::fs::symlink_metadata(real.join("Tool/one.txt")).is_err());
        assert_eq!(std::fs::read(real.join("target.txt")).unwrap(), b"target");
        let _ = std::fs::remove_dir_all(&top);
    }
    /// The log tells a deletion GlobalView asked for from a file that went some other way.
    #[test]
    fn log_tells_who_removed_it() {
        if cfg!(windows) {
            return;
        }
        let top = std::env::temp_dir().join(format!("gvpclog{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let dir = top.join("d");
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["asked.txt", "other.txt", "stays.txt"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        let keep = Keep::new(&top, true);
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), keep.clone());
        svc.receive(&s(1, "D:\\"), None);
        let r = svc.receive(&s(4, "asked.txt"), None).remove(0);
        svc.receive(&s(5, ""), None);
        svc.receive(&back(6, &r), None);
        std::fs::remove_file(dir.join("other.txt")).unwrap();
        // another connection lists the folder
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]), keep);
        svc.receive(&s(1, "D:\\"), None);
        svc.receive(&s(4, ""), None);
        svc.receive(&s(4, ""), None);
        let log = std::fs::read_to_string(top.join("DELETED/LOG.TXT")).unwrap();
        let gone: Vec<&str> = log.lines().filter(|l| l.contains("gone, but not by")).collect();
        assert!(gone.len() == 1 && gone[0].ends_with("other.txt"), "{log}");
        assert!(log.contains("deleted: ") && log.contains("0x5 list \"\" in D:\\") && log.contains("0x6 delete \"asked.txt\""), "{log}");
        let _ = std::fs::remove_dir_all(&top);
    }
}
