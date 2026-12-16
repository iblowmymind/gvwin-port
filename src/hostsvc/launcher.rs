//! Launcher: the native counterpart of LAUNCHER.EXE (server 0xc8), which opens a PC file or
//! program for Pilot (ShellExecute) and reports when the program has ended.
//!
//! Request: one record of at most 0x200 bytes in Mesa (big-endian) order: bytes 0-3 unused,
//! dword 0x2000 at 4, word 1 at 8, word 1 (launch) at 0xa, then four strings - file, parameters,
//! directory, operation - each a big-endian length word followed by the bytes; the NUL that
//! ends a text is the high byte of the next length word - then the show command word.
//! Reply: {word 2, word code} put without end of record and pushed with StrSendNow: 1 when the
//! launched program has ended (checked every second), ShellExecute's error 2..0x20, 0x21 task
//! not found, 0x22 bad string, 0x23 bad header or too long; the stream is then closed.
//!
//! On the host: Windows `cmd /c start`, macOS `open`, elsewhere an executable is run directly
//! and other files go to `xdg-open`.
use super::dospath::Drives;
use mesa::agents::StreamService;
use std::process::{Child, Command};

pub const SERVER: u32 = 0xc8;

pub struct LauncherService {
    drives: Drives,
    child: Option<Child>,
    reply: Option<u16>,
    done: bool,
    last_check: mesa::clock::Instant,
}

impl LauncherService {
    pub fn new(drives: Drives) -> Self {
        LauncherService { drives, child: None, reply: None, done: false, last_check: mesa::clock::Instant::now() }
    }
}

fn be16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(o)?, *b.get(o + 1)?]))
}

/// Parse the launch request (0x672 header, 0x6d6 strings): (file, parameters, directory,
/// operation, show). Header: dword 0x2000 at 4, word 1 at 8 and word 1 at 0xa, else 0x23. A
/// non-empty string must be followed by a NUL (the high byte of the next word), else 0x22.
pub fn parse(r: &[u8]) -> Result<(String, String, String, String, u16), u16> {
    if r.len() > 0x200 || r.len() < 0xc || u32::from_be_bytes([r[4], r[5], r[6], r[7]]) != 0x2000 || be16(r, 8) != Some(1) || be16(r, 0xa) != Some(1) {
        return Err(0x23);
    }
    let mut p = 0xc;
    let mut strs = Vec::new();
    for _ in 0..4 {
        let n = be16(r, p).ok_or(0x23u16)? as usize;
        p += 2;
        if n == 0 {
            strs.push(String::new());
            continue;
        }
        if n + 2 > 0x200 {
            return Err(0x22);
        }
        let s = r.get(p..p + n).ok_or(0x23u16)?;
        if r.get(p + n).copied().unwrap_or(0) != 0 {
            return Err(0x22);
        }
        strs.push(winhelp::latin1(s).trim_end_matches('\0').to_string());
        // no padding: the NUL that ends the text is the high byte of the next length word
        p += n;
    }
    let show = be16(r, p).unwrap_or(5);
    Ok((strs[0].clone(), strs[1].clone(), strs[2].clone(), strs[3].clone(), show))
}

/// Split a parameter string as Windows programs do: on blanks, keeping "quoted" parts whole.
fn split_params(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

impl LauncherService {
    fn launch(&mut self, file: &str, params: &str, dir: &str, op: &str) -> Result<Child, u16> {
        let host_file = self.drives.host(file).ok_or(3u16)?;
        let host_dir = if dir.is_empty() { None } else { self.drives.host(dir) };
        let _ = op; // "open" (or empty) is the only verb GlobalView sends
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "start", "/wait", ""]).arg(&host_file);
            c
        } else if cfg!(target_os = "macos") {
            let mut c = Command::new("open");
            c.arg("-W").arg(&host_file);
            c
        } else {
            let exe = std::fs::metadata(&host_file).map(|m| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    m.is_file() && m.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    m.is_file()
                }
            });
            match exe {
                Ok(true) => Command::new(&host_file),
                Ok(false) => {
                    let mut c = Command::new("xdg-open");
                    c.arg(&host_file);
                    c
                }
                Err(_) => return Err(2),
            }
        };
        if !params.is_empty() {
            cmd.args(split_params(params));
        }
        if let Some(d) = host_dir {
            cmd.current_dir(d);
        }
        cmd.spawn().map_err(|_| 2)
    }
}

impl StreamService for LauncherService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let code = match parse(r) {
            Ok((file, params, dir, op, _show)) => match self.launch(&file, &params, &dir, &op) {
                Ok(c) => {
                    eprintln!("launcher: started {file}");
                    self.child = Some(c);
                    return Vec::new();
                }
                Err(e) => e,
            },
            Err(e) => e,
        };
        self.done = true;
        vec![[0u8, 2, (code >> 8) as u8, code as u8].to_vec()]
    }
    fn poll(&mut self) -> Vec<Vec<u8>> {
        if let Some(code) = self.reply.take() {
            return vec![[0u8, 2, (code >> 8) as u8, code as u8].to_vec()];
        }
        if self.child.is_some() && self.last_check.elapsed().as_millis() >= 1000 {
            self.last_check = mesa::clock::Instant::now();
            if let Some(Ok(Some(_))) = self.child.as_mut().map(|c| c.try_wait()) {
                self.child = None;
                self.done = true;
                return vec![vec![0, 2, 0, 1]];
            }
        }
        Vec::new()
    }
    fn finished(&self) -> bool {
        self.done
    }
    fn end_records(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(t: &str) -> Vec<u8> {
        let mut v = (t.len() as u16).to_be_bytes().to_vec();
        v.extend_from_slice(t.as_bytes());
        v
    }
    #[test]
    fn parse_request() {
        let mut r = vec![0, 0, 0, 0, 0, 0, 0x20, 0, 0, 1, 0, 1];
        for t in [r"C:\WINDOWS\NOTEPAD.EXE", "a.txt", "", "open"] {
            r.extend(s(t));
        }
        r.extend_from_slice(&[0, 5]);
        assert_eq!(parse(&r).unwrap(), (r"C:\WINDOWS\NOTEPAD.EXE".into(), "a.txt".into(), "".into(), "open".into(), 5));
        assert_eq!(parse(&[0; 8]), Err(0x23));
        // word 0xa must be 1
        let mut bad = r.clone();
        bad[0xb] = 2;
        assert_eq!(parse(&bad), Err(0x23));
        // a text must be followed by a NUL
        let mut r2 = vec![0, 0, 0, 0, 0, 0, 0x20, 0, 0, 1, 0, 1];
        r2.extend(s("A.TXT"));
        r2.extend_from_slice(&[1, 0]);
        assert_eq!(parse(&r2), Err(0x22));
        assert_eq!(split_params(r#"a "b c" d"#), vec!["a", "b c", "d"]);
    }
}
