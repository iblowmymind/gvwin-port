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
//! | 6 | entry record | delete the file (LZOpenFile OF_DELETE) |
//! | 7 | entry record | open the file for reading (LZOpenFile: SZDD-compressed files are read expanded) |
//! | 0xa | entry record | create (replace) the file for writing; time and attributes are applied at close |
//! | 8 | {8} | read the open file: {5, dword size, bytes} as one record |
//! | 9 | {9} | entry record of the open file |
//! | 0xb | {0xb, dword n, bytes} | write to the open file |
//! | 0xc | {0xc} | nothing |
//! | 0xd | {0xd} | close the open file |
//! | 0xff | {0xff} | {0}, then the connection is closed |
//!
//! Entry record: {4, dword 0, dword time, dword size, byte attributes, byte name length, name};
//! attributes 0x01 read-only, 0x08 directory, 0x20 archive. Time is in seconds since 1 Jan 1901
//! (PCFILACC: Microsoft C 7 `mktime`, epoch 31 Dec 1899, plus 0xFE1D7B00 = -366 days).
use super::dospath::Drives;
use mesa::agents::StreamService;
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
    pub const POP_ROOT: u16 = 0x1c;
    pub const NO_DRIVE_ALLOWED: u16 = 0x21;
    pub const DRIVE_REQUIRED: u16 = 0x22;
}

enum Open {
    /// contents as LZRead returns them: SZDD-compressed files expanded (PCFILACC opens files
    /// with LZOpenFile)
    Read(PathBuf, Vec<u8>),
    Write { path: PathBuf, file: File, time: u32, attr: u8 },
}

pub struct PcFileService {
    drives: Drives,
    /// current directory as a DOS path, e.g. `C:\` or `C:\DOCS`
    cwd: String,
    open: Option<Open>,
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

/// Entry-record requests (6, 7, 0xa): (time, size, attr, name).
fn entry_arg(r: &[u8]) -> (u32, u32, u8, String) {
    let le = |o: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| r.get(o + i).copied().unwrap_or(0)));
    let n = r.get(0xe).copied().unwrap_or(0) as usize;
    let name = winhelp::latin1(r.get(0xf..(0xf + n).min(r.len())).unwrap_or(&[]));
    (le(5), le(9), r.get(0xd).copied().unwrap_or(0), name)
}

fn pilot_time(t: std::time::SystemTime) -> u32 {
    let unix = match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    (unix + PILOT_UNIX).clamp(0, u32::MAX as i64) as u32
}

fn entry(name: &str, meta: &std::fs::Metadata) -> Vec<u8> {
    let mut attr = 0x20u8;
    if meta.is_dir() {
        attr = 0x08;
    }
    if meta.permissions().readonly() {
        attr |= 0x01;
    }
    let time = meta.modified().map(pilot_time).unwrap_or(0);
    let size = if meta.is_dir() { 0 } else { meta.len().min(u32::MAX as u64) as u32 };
    let name = winhelp::to_ansi(name);
    let name = &name[..name.len().min(255)];
    let mut r = vec![4];
    r.extend_from_slice(&0u32.to_le_bytes());
    r.extend_from_slice(&time.to_le_bytes());
    r.extend_from_slice(&size.to_le_bytes());
    r.push(attr);
    r.push(name.len() as u8);
    r.extend_from_slice(name);
    r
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

impl PcFileService {
    pub fn new(drives: Drives) -> Self {
        let cwd = if cfg!(windows) { "C:\\".to_string() } else { format!("{}:\\", drives.drives().first().copied().unwrap_or('C')) };
        PcFileService { drives, cwd, open: None, done: false }
    }

    fn join(&self, name: &str) -> String {
        if self.cwd.ends_with('\\') {
            format!("{}{name}", self.cwd)
        } else {
            format!("{}\\{name}", self.cwd)
        }
    }

    fn host(&self, dos: &str) -> Result<PathBuf, u16> {
        self.drives.host(dos).ok_or(err::BAD_DRIVE)
    }

    fn set_dir(&mut self, dos: String) -> Result<Vec<Vec<u8>>, u16> {
        let p = self.host(&dos)?;
        if !p.is_dir() {
            return Err(err::BAD_PATH);
        }
        let mut d = dos.replace('/', "\\");
        if d.len() == 2 {
            d.push('\\');
        }
        if d.len() > 3 && d.ends_with('\\') {
            d.pop();
        }
        self.cwd = d;
        Ok(if self.cwd.ends_with('\\') { vec![vec![1]] } else { Vec::new() })
    }

    fn handle(&mut self, r: &[u8]) -> Result<Vec<Vec<u8>>, u16> {
        match r.first().copied().unwrap_or(0) {
            1 => {
                let p = str_arg(r);
                let b = p.as_bytes();
                if b.len() < 2 || b[1] != b':' {
                    return Err(err::DRIVE_REQUIRED);
                }
                if !(b[0] as char).is_ascii_alphabetic() {
                    return Err(err::BAD_DRIVE);
                }
                let p = format!("{}{}", (b[0] as char).to_ascii_uppercase(), &p[1..]);
                self.set_dir(p)
            }
            2 => {
                let n = str_arg(r);
                if n.as_bytes().get(1) == Some(&b':') {
                    return Err(err::NO_DRIVE_ALLOWED);
                }
                let d = self.join(n.trim_matches('\\'));
                self.set_dir(d)
            }
            3 => {
                if self.cwd.ends_with('\\') {
                    return Err(err::POP_ROOT);
                }
                let cut = self.cwd.rfind('\\').unwrap_or(2);
                let d = self.cwd[..cut.max(2)].to_string();
                self.set_dir(d)
            }
            4 => {
                let mut pat = str_arg(r);
                if pat.is_empty() {
                    pat = "*.*".into();
                }
                let dir = self.host(&self.cwd)?;
                let mut names: Vec<(String, std::fs::Metadata)> = std::fs::read_dir(&dir)
                    .map_err(|_| err::BAD_PATH)?
                    .flatten()
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        let meta = std::fs::metadata(e.path()).ok()?;
                        // hidden files are not listed (attribute mask 0x31)
                        (!n.starts_with('.') && wildcard(&pat, &n)).then_some((n, meta))
                    })
                    .collect();
                names.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
                Ok(names.iter().map(|(n, m)| entry(n, m)).collect())
            }
            5 => {
                let n = str_arg(r);
                let p = self.host(&self.join(&n))?;
                let meta = std::fs::metadata(&p).map_err(|_| err::NOT_FOUND)?;
                let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or(n);
                Ok(vec![entry(&name, &meta)])
            }
            6 => {
                // delete the file (0x4c2a: LZOpenFile with OF_DELETE)
                let (_, _, _, name) = entry_arg(r);
                let p = self.host(&self.join(&name))?;
                let meta = std::fs::metadata(&p).map_err(|_| err::NOT_FOUND)?;
                if meta.is_dir() {
                    return Err(err::NOT_FOUND);
                }
                if meta.permissions().readonly() {
                    return Err(err::NO_ACCESS);
                }
                std::fs::remove_file(&p).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { err::NOT_FOUND } else { err::NO_ACCESS })?;
                Ok(Vec::new())
            }
            7 => {
                // open for reading (0x50f2: LZOpenFile OF_READ, so SZDD files read expanded)
                if self.open.is_some() {
                    return Err(err::ALREADY_OPEN);
                }
                let (_, _, _, name) = entry_arg(r);
                let p = self.host(&self.join(&name))?;
                if p.is_dir() {
                    return Err(0x1d);
                }
                let raw = std::fs::read(&p).map_err(|_| err::NOT_FOUND)?;
                let data = crate::szdd::expand(&raw).unwrap_or(raw);
                self.open = Some(Open::Read(p, data));
                Ok(Vec::new())
            }
            0xa => {
                // create (replace) for writing (0x5980: OpenFile OF_CREATE | OF_WRITE)
                if self.open.is_some() {
                    return Err(err::ALREADY_OPEN);
                }
                let (time, _, attr, name) = entry_arg(r);
                let p = self.host(&self.join(&name))?;
                if p.is_dir() {
                    return Err(0x1d);
                }
                let f = File::create(&p).map_err(|_| err::CANNOT_CREATE)?;
                self.open = Some(Open::Write { path: p, file: f, time, attr });
                Ok(Vec::new())
            }
            8 => {
                let Some(Open::Read(_, data)) = self.open.as_ref() else { return Err(err::NO_FILE) };
                let mut rec = vec![5];
                rec.extend_from_slice(&(data.len() as u32).to_le_bytes());
                rec.extend_from_slice(data);
                Ok(vec![rec])
            }
            9 => {
                let (p, size) = match &self.open {
                    Some(Open::Read(p, d)) => (p.clone(), Some(d.len() as u32)),
                    Some(Open::Write { path: p, .. }) => (p.clone(), None),
                    None => return Err(err::NO_FILE),
                };
                let meta = std::fs::metadata(&p).map_err(|_| err::NOT_FOUND)?;
                let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let mut e = entry(&name, &meta);
                if let Some(n) = size {
                    // LZSeek(h, 0, 2): the expanded size
                    e[9..13].copy_from_slice(&n.to_le_bytes());
                }
                Ok(vec![e])
            }
            0xb => {
                let Some(Open::Write { file, .. }) = self.open.as_mut() else { return Err(err::NO_FILE) };
                let data = r.get(5..).unwrap_or(&[]);
                file.write_all(data).map_err(|e| if e.raw_os_error() == Some(28) { err::DISK_FULL } else { err::WRITE_FAILED })?;
                Ok(Vec::new())
            }
            0xc => Ok(Vec::new()),
            0xd => match self.open.take() {
                Some(Open::Write { path, file, time, attr }) => {
                    drop(file);
                    if time != 0 {
                        let unix = time as i64 - PILOT_UNIX;
                        if unix >= 0 {
                            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(unix as u64);
                            if let Ok(f) = File::options().write(true).open(&path) {
                                let _ = f.set_modified(t);
                            }
                        }
                    }
                    if attr & 1 != 0 {
                        if let Ok(m) = std::fs::metadata(&path) {
                            let mut p = m.permissions();
                            p.set_readonly(true);
                            let _ = std::fs::set_permissions(&path, p);
                        }
                    }
                    Ok(Vec::new())
                }
                Some(Open::Read(..)) => Ok(Vec::new()),
                None => Err(err::NO_FILE),
            },
            0xff => {
                self.done = true;
                Ok(Vec::new())
            }
            // unknown commands are ignored without a reply (0x1c8c)
            _ => Ok(vec![]),
        }
    }
}

impl StreamService for PcFileService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let cmd = r.first().copied().unwrap_or(0);
        if !matches!(cmd, 1..=0xd | 0xff) {
            return Vec::new();
        }
        let mut out = match self.handle(r) {
            Ok(v) => v,
            Err(code) => vec![error(code)],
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
    #[test]
    fn round_trip() {
        if cfg!(windows) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gvpcfile{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        let mut svc = PcFileService::new(Drives::new([('D', dir.clone())]));
        assert_eq!(svc.receive(&s(1, "D:\\"), None), vec![vec![1], vec![0]]);
        assert_eq!(svc.receive(&s(2, "sub"), None), vec![vec![0]]);
        assert_eq!(svc.cwd, "D:\\sub");
        // write a file
        assert_eq!(svc.receive(&e(0xa, "HELLO.TXT"), None), vec![vec![0]]);
        let mut w = vec![0xb];
        w.extend_from_slice(&5u32.to_le_bytes());
        w.extend_from_slice(b"hello");
        assert_eq!(svc.receive(&w, None), vec![vec![0]]);
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        assert_eq!(std::fs::read(dir.join("Sub/HELLO.TXT")).unwrap(), b"hello");
        // list and read it back
        let l = svc.receive(&s(4, ""), None);
        assert_eq!(l.len(), 2);
        assert_eq!(&l[0][0xf..], b"HELLO.TXT");
        assert_eq!(u32::from_le_bytes(l[0][5..9].try_into().unwrap()), PILOT_UNIX as u32 + 1_000_000_000);
        assert_eq!(svc.receive(&e(7, "hello.txt"), None), vec![vec![0]]);
        let d = svc.receive(&[8], None);
        assert_eq!(&d[0][5..], b"hello");
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        // SZDD-compressed files read expanded, as through LZOpenFile
        let mut z = b"SZDD\x88\xf0\x27\x33A_".to_vec();
        z.extend_from_slice(&5u32.to_le_bytes());
        z.push(0xff);
        z.extend_from_slice(b"world");
        std::fs::write(dir.join("Sub/W.TX_"), &z).unwrap();
        assert_eq!(svc.receive(&e(7, "W.TX_"), None), vec![vec![0]]);
        let d = svc.receive(&[8], None);
        assert_eq!(&d[0][1..], [&5u32.to_le_bytes()[..], b"world"].concat());
        assert_eq!(u32::from_le_bytes(svc.receive(&[9], None)[0][9..13].try_into().unwrap()), 5);
        assert_eq!(svc.receive(&[0xd], None), vec![vec![0]]);
        assert_eq!(std::fs::read(dir.join("Sub/W.TX_")).unwrap(), z);
        // delete
        assert_eq!(svc.receive(&e(6, "hello.txt"), None), vec![vec![0]]);
        assert!(!dir.join("Sub/HELLO.TXT").exists());
        assert_eq!(svc.receive(&e(6, "hello.txt"), None)[0][0], 0xff);
        assert_eq!(svc.receive(&[3], None), vec![vec![1], vec![0]]);
        assert_eq!(svc.receive(&[3], None)[0][0], 0xff);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
