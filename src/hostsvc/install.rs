//! Install agent: the native counterpart of INSTALAG.EXE (server 0x6f, several connections),
//! through which GlobalView's installation reads files from a PC directory. Read only: no
//! request writes or deletes anything. One file is open at a time for all connections, as in
//! the original (a single global handle).
//!
//! Requests {byte command, word length, path} (path relative to the default directory unless it
//! starts with a drive), replies (INSTALAG jump table 0x214):
//! | cmd | action | reply |
//! |---|---|---|
//! | 0 | open the file; a missing name is tried in its compressed spelling (`FOO.TX_`, `FOO._`) | {0} |
//! | 1 | information on the open file | {2, dword 0, dword time, dword time, dword size, word 0, byte 0, word n, name} |
//! | 2 | the whole file | {1, dword size, data} |
//! | 3 | the next block of at most 0x200 bytes | {1, dword n, data} (n = 0 at the end) |
//! | 4 | look up a name or pattern | one information record per match, then {0} |
//! | 5 | close the file | {0} |
//! | 6 | close this connection | {0} |
//! | 7 | close the file and stop the agent (here: this connection) | {0} |
//! Errors are one 0x105-byte record {0xff, word id, word length, text}: GMESSAGE ids 0x17d
//! invalid command, 0x17e invalid name, 0x17f not found, 0x180 cannot open, 0x182 already
//! open, 0x183 no file open. Files are read as LZOpenFile reads them (SZDD expanded).
use super::dospath::Drives;
use super::pcfile::{pilot_time, wildcard};
use mesa::agents::StreamService;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub const SERVER: u32 = 0x6f;

const TEXTS: [(u16, &str); 7] = [
    (0x17d, "Invalid Command Received."),
    (0x17e, "Invalid Filename."),
    (0x17f, "File Not Found."),
    (0x180, "Cannot Open File."),
    (0x181, "Cannot Close File."),
    (0x182, "File Already Open."),
    (0x183, "No File Open."),
];

/// The file INSTALAG has open (shared by every connection).
#[derive(Default)]
pub struct OpenFile {
    name: String,
    time: u32,
    data: Vec<u8>,
    pos: usize,
}

pub type Shared = Rc<RefCell<Option<OpenFile>>>;

pub struct InstallService {
    drives: Drives,
    /// default directory (`/p=DIR`), DOS path ending in `\`
    dir: String,
    file: Shared,
    done: bool,
}

fn error(id: u16) -> Vec<u8> {
    let text = TEXTS.iter().find(|(i, _)| *i == id).map(|t| t.1).unwrap_or("");
    let mut r = vec![0u8; 0x105];
    r[0] = 0xff;
    r[1..3].copy_from_slice(&id.to_le_bytes());
    r[3..5].copy_from_slice(&(text.len() as u16).to_le_bytes());
    r[5..5 + text.len()].copy_from_slice(text.as_bytes());
    r
}

/// Information record {2, dword 0, dword time, dword time, dword size, word 0, byte 0, word n,
/// name} (0x4d6).
fn info(name: &str, time: u32, size: u32) -> Vec<u8> {
    let n = winhelp::to_ansi(name);
    let mut r = vec![2, 0, 0, 0, 0];
    r.extend_from_slice(&time.to_le_bytes());
    r.extend_from_slice(&time.to_le_bytes());
    r.extend_from_slice(&size.to_le_bytes());
    r.extend_from_slice(&[0, 0, 0]);
    r.extend_from_slice(&(n.len() as u16).to_le_bytes());
    r.extend_from_slice(&n);
    r
}

/// The compressed spelling of a name: no extension -> `._`, three letters -> last one `_`,
/// shorter -> `_` appended.
fn compressed(name: &str) -> String {
    let base = name.rsplit(['\\', ':']).next().unwrap_or(name);
    match base.rfind('.') {
        None => format!("{name}._"),
        Some(i) if base.len() - i - 1 >= 3 => format!("{}_", &name[..name.len() - 1]),
        Some(_) => format!("{name}_"),
    }
}

impl InstallService {
    pub fn new(drives: Drives, dir: &str, file: Shared) -> Self {
        let mut dir = dir.trim().to_string();
        if !dir.ends_with('\\') {
            dir.push('\\');
        }
        InstallService { drives, dir, file, done: false }
    }

    /// A request path as INSTALAG resolves it: `X:...` absolute, else below the default
    /// directory; longer than 0x80 or a bad drive -> 0x17e.
    fn path(&self, p: &str) -> Result<String, u16> {
        if p.len() > 0x80 {
            return Err(0x17e);
        }
        if p.as_bytes().get(1) == Some(&b':') {
            if !(p.as_bytes()[0] as char).is_ascii_alphabetic() {
                return Err(0x17e);
            }
            Ok(p.to_string())
        } else {
            Ok(format!("{}{}", self.dir, p.trim_start_matches('\\')))
        }
    }

    fn host(&self, dos: &str) -> Option<PathBuf> {
        self.drives.host(dos).filter(|p| p.is_file())
    }

    fn open(&mut self, req: &str) -> Result<Vec<Vec<u8>>, u16> {
        if self.file.borrow().is_some() {
            return Err(0x182);
        }
        let dos = self.path(req)?;
        let (host, restore) = match self.host(&dos) {
            Some(h) => (h, false),
            None => (self.host(&compressed(&dos)).ok_or(0x17fu16)?, true),
        };
        let raw = std::fs::read(&host).map_err(|_| 0x180u16)?;
        let found = host.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        // the remembered name: relative requests use the name found, absolute ones the path;
        // a compressed spelling gets its original last letter back
        let mut name = if req.as_bytes().get(1) == Some(&b':') { dos.clone() } else { found };
        if restore {
            name = crate::szdd::expanded_name(&name, &raw);
            if name.ends_with("._") {
                name.truncate(name.len() - 2);
            }
        }
        let time = std::fs::metadata(&host).and_then(|m| m.modified()).map(pilot_time).unwrap_or(0);
        let data = crate::szdd::expand(&raw).unwrap_or(raw);
        *self.file.borrow_mut() = Some(OpenFile { name, time, data, pos: 0 });
        Ok(Vec::new())
    }

    fn lookup(&self, req: &str) -> Result<Vec<Vec<u8>>, u16> {
        let pat = if req.is_empty() { "*.*".to_string() } else { req.to_string() };
        let dos = self.path(&pat)?;
        let cut = dos.rfind('\\').map(|i| i + 1).unwrap_or(0);
        let (dir, pat) = dos.split_at(cut);
        let Some(hdir) = self.drives.host(dir) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        let mut entry = |name: &str, p: &std::path::Path| {
            if let Ok(m) = std::fs::metadata(p) {
                if m.is_file() {
                    out.push(info(name, m.modified().map(pilot_time).unwrap_or(0), m.len().min(u32::MAX as u64) as u32));
                }
            }
        };
        if pat.contains(['*', '?']) {
            let mut names: Vec<String> = std::fs::read_dir(&hdir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| !n.starts_with('.')).collect();
            names.sort();
            for n in names.iter().filter(|n| wildcard(pat, n)) {
                entry(n, &hdir.join(n));
            }
            // then the compressed spellings, reported under their original names
            let cpat = compressed(pat);
            for n in names.iter().filter(|n| wildcard(&cpat, n) && !wildcard(pat, n)) {
                let p = hdir.join(n);
                let head = std::fs::read(&p).map(|d| d[..d.len().min(16)].to_vec()).unwrap_or_default();
                entry(&crate::szdd::expanded_name(n, &head), &p);
            }
        } else if let Some(h) = self.host(&dos) {
            entry(pat, &h);
        }
        Ok(out)
    }

    fn handle(&mut self, r: &[u8]) -> Result<Vec<Vec<u8>>, u16> {
        let n = u16::from_le_bytes([r.get(1).copied().unwrap_or(0), r.get(2).copied().unwrap_or(0)]) as usize;
        let arg = winhelp::latin1(r.get(3..(3 + n).min(r.len())).unwrap_or(&[])).trim_end_matches('\0').to_string();
        let ok = || Ok(vec![vec![0]]);
        match r.first().copied().unwrap_or(0xff) {
            0 => self.open(&arg).map(|mut v| {
                v.push(vec![0]);
                v
            }),
            1 => {
                let f = self.file.borrow();
                let f = f.as_ref().ok_or(0x183u16)?;
                Ok(vec![info(&f.name, f.time, f.data.len() as u32)])
            }
            2 => {
                let mut f = self.file.borrow_mut();
                let f = f.as_mut().ok_or(0x183u16)?;
                let mut rec = vec![1];
                rec.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
                rec.extend_from_slice(&f.data);
                f.pos = f.data.len();
                Ok(vec![rec])
            }
            3 => {
                let mut f = self.file.borrow_mut();
                let f = f.as_mut().ok_or(0x183u16)?;
                let end = (f.pos + 0x200).min(f.data.len());
                let mut rec = vec![1];
                rec.extend_from_slice(&((end - f.pos) as u32).to_le_bytes());
                rec.extend_from_slice(&f.data[f.pos..end]);
                f.pos = end;
                Ok(vec![rec])
            }
            4 => self.lookup(&arg).map(|mut v| {
                v.push(vec![0]);
                v
            }),
            5 => {
                self.file.borrow_mut().take().ok_or(0x183u16)?;
                ok()
            }
            6 => {
                self.done = true;
                ok()
            }
            7 => {
                // INSTALAG closes its file and quits; only this connection ends here
                self.file.borrow_mut().take();
                self.done = true;
                ok()
            }
            _ => Err(0x17d),
        }
    }
}

impl StreamService for InstallService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        match self.handle(r) {
            Ok(v) => v,
            Err(id) => vec![error(id)],
        }
    }
    fn finished(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(cmd: u8, s: &str) -> Vec<u8> {
        let mut v = vec![cmd];
        v.extend_from_slice(&(s.len() as u16).to_le_bytes());
        v.extend_from_slice(s.as_bytes());
        v
    }
    #[test]
    fn protocol() {
        if cfg!(windows) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gvinstall{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut z = b"SZDD\x88\xf0\x27\x33AT".to_vec();
        z.extend_from_slice(&5u32.to_le_bytes());
        z.push(0xff);
        z.extend_from_slice(b"hello");
        std::fs::write(dir.join("READ.TX_"), &z).unwrap();
        let shared: Shared = Default::default();
        let mut s = InstallService::new(Drives::new([('A', dir.clone())]), "A:\\", shared.clone());
        assert_eq!(s.receive(&req(1, ""), None), vec![error(0x183)]);
        assert_eq!(s.receive(&req(0, "NONE.TXT"), None), vec![error(0x17f)]);
        // the compressed spelling is found and read expanded, under its original name
        assert_eq!(s.receive(&req(0, "READ.TXT"), None), vec![vec![0]]);
        let i = s.receive(&req(1, ""), None);
        assert_eq!(&i[0][0x16..], b"READ.TXT");
        assert_eq!(u32::from_le_bytes(i[0][0xd..0x11].try_into().unwrap()), 5);
        // the open file is shared: another connection sees it
        let mut s2 = InstallService::new(Drives::new([('A', dir.clone())]), "A:\\", shared.clone());
        assert_eq!(s2.receive(&req(0, "READ.TXT"), None), vec![error(0x182)]);
        assert_eq!(s.receive(&req(3, ""), None), vec![[&[1u8, 5, 0, 0, 0][..], b"hello"].concat()]);
        assert_eq!(s.receive(&req(3, ""), None), vec![vec![1, 0, 0, 0, 0]]);
        assert_eq!(s.receive(&req(2, ""), None), vec![[&[1u8, 5, 0, 0, 0][..], b"hello"].concat()]);
        assert_eq!(s.receive(&req(5, ""), None), vec![vec![0]]);
        let l = s.receive(&req(4, "*.TXT"), None);
        assert_eq!((l.len(), &l[0][0x16..]), (2, &b"READ.TXT"[..]));
        assert_eq!(s.receive(&req(9, ""), None), vec![error(0x17d)]);
        assert_eq!(error(0x17d).len(), 0x105);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
