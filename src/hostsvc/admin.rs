//! GV Admin (GVWADMIN.EXE, docs/gvadmin-re.md): administration tasks run by the NS Installer.
//! GVWADMIN started BOOTSTR.EXE (the boot stream: NSINSTLR.DAT on stream server 110),
//! INSTALAG.EXE /p=<GVWin directory> (server 0x6f, hostsvc::install) and GVWMAIN /l=stream,
//! and GVEXTRA2.DLL typed the task's installer script into the booted Installer through the
//! TTY agent (TTD.DLL), one character at a time.

use mesa::agents::StreamService;

/// Stream server of the boot stream agent (BOOTSTR.EXE).
pub const BOOT_SERVER: u32 = 110;

/// The administration tasks: GVADMIN.INI section, key, default script (GVWADMIN rewrites
/// these defaults at every start), and what the task does.
pub const TASKS: &[(&str, &str, &str, &str, &str)] = &[
    ("elo-on", "EXTENDED_LANG_EN", "EXTENDENABLE", "elprton.nss", "Extended Language Printing Enhancement: enable (boot switch f)"),
    ("elo-off", "EXTENDED_LANG_DS", "EXTENDDISABLE", "elprtoff.nss", "Extended Language Printing Enhancement: disable"),
    ("delete-workspace", "DelWorkSpace", "WorkSpace", "delallsw.nss", "Error Recovery: delete all GV workspace software and applications"),
    ("delete-basic", "DelBasicApp", "BasicApplication", "delbasic.nss", "Error Recovery: delete GV workspace software and basic applications"),
    ("delete-user", "DelUserDefinedApp", "UserDefined", "delbylst.nss", "Error Recovery: delete user-defined GV applications"),
    ("file-check", "FileCheck", "RunFileCheck", "filechk.nss", "Error Recovery: install and run GV File Check"),
];

/// BOOTSTR.EXE: once Pilot's germ connects to server 110 the whole boot file goes out as one
/// record (raw 2048-byte puts, end of record on the last), then BOOTSTR deletes the stream.
pub struct BootStream {
    file: Option<Vec<u8>>,
    sent: bool,
}

impl BootStream {
    pub fn new(file: Vec<u8>) -> BootStream {
        BootStream { file: Some(file), sent: false }
    }
}

impl StreamService for BootStream {
    fn receive(&mut self, _record: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        Vec::new()
    }
    fn poll(&mut self) -> Vec<Vec<u8>> {
        match self.file.take() {
            Some(f) => {
                self.sent = true;
                vec![f]
            }
            None => Vec::new(),
        }
    }
    fn finished(&self) -> bool {
        self.sent
    }
}

/// How a script run ended (GV2WAIT: 0 done, 2 error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Done,
    Error(String),
}

/// GVEXTRA2's script feeder on the TTY. Script lines (CR, LF or CRLF ends) go to the Installer
/// one character per receive request, the line end as CR (the only character sent with
/// "more" = 0); lines starting with "--" or "COMMENT" are skipped, blank lines are sent, the
/// first line is preceded by a space and Ctrl-C. From the Installer: NUL = line taken, send
/// the next; Ctrl-W = checkpoint (the end of the script when nothing is left); ESC = success;
/// BEL = error; Ctrl-Z = status; other characters are the error text.
pub struct ScriptFeeder {
    lines: Vec<Vec<u8>>,
    next_line: usize,
    /// characters of the line being sent, and the position in it
    current: Vec<u8>,
    pos: usize,
    /// a line is ready for the Installer (the front end then signals TTDMoreDataIsAvailable)
    ready: bool,
    pub outcome: Outcome,
    /// text the Installer sent
    pub text: String,
}

impl ScriptFeeder {
    pub fn new(script: &[u8]) -> ScriptFeeder {
        let mut lines = Vec::new();
        let mut cur = Vec::new();
        let mut i = 0;
        while i < script.len() {
            let c = script[i];
            if c == b'\r' || c == b'\n' {
                lines.push(std::mem::take(&mut cur));
                if c == b'\r' && script.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            } else if c != 0x1a {
                cur.push(c);
            }
            i += 1;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        let lines: Vec<Vec<u8>> = lines
            .into_iter()
            .filter(|l| {
                let u = String::from_utf8_lossy(l).to_ascii_uppercase();
                !(u.starts_with("--") || u.starts_with("COMMENT"))
            })
            .collect();
        let mut f = ScriptFeeder { lines, next_line: 0, current: Vec::new(), pos: 0, ready: false, outcome: Outcome::Running, text: String::new() };
        if !f.lines.is_empty() {
            let mut first = vec![b' ', 0x03];
            first.extend_from_slice(&f.lines[0]);
            f.lines[0] = first;
        }
        f.load_next();
        f
    }

    fn load_next(&mut self) {
        if self.next_line < self.lines.len() {
            self.current = self.lines[self.next_line].clone();
            self.current.push(b'\r');
            self.next_line += 1;
            self.pos = 0;
            self.ready = true;
        } else {
            self.current.clear();
            self.pos = 0;
            self.ready = false;
        }
    }

    /// True once: the front end should tell the TTY agent that input is available.
    pub fn take_ready(&mut self) -> bool {
        std::mem::take(&mut self.ready)
    }

    /// The Installer asks for a character: (character, more follow).
    pub fn receive(&mut self) -> (u8, bool) {
        match self.current.get(self.pos) {
            Some(&c) => {
                self.pos += 1;
                (c, self.pos < self.current.len())
            }
            None => (0, false),
        }
    }

    /// A character from the Installer.
    pub fn transmit(&mut self, c: u8) {
        match c {
            0 => {
                if self.pos < self.current.len() {
                    self.outcome = Outcome::Error(format!("line {} not taken completely", self.next_line));
                } else {
                    self.load_next();
                }
            }
            0x17 => {
                if self.next_line >= self.lines.len() && self.pos >= self.current.len() {
                    self.outcome = Outcome::Done;
                } else {
                    self.ready = true;
                }
            }
            0x1b => self.outcome = Outcome::Done,
            0x07 => {
                let t = format!("Error on line: {}\n{}", self.next_line, self.text.trim());
                self.outcome = Outcome::Error(t);
            }
            0x1a => {}
            c => self.text.push(c as char),
        }
    }

    pub fn running(&self) -> bool {
        self.outcome == Outcome::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_line(f: &mut ScriptFeeder) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let (c, more) = f.receive();
            out.push(c);
            if !more {
                break;
            }
        }
        out
    }

    #[test]
    fn script_lines() {
        let s = b"-- File: ELPrtOn.nss\r\n-- comment\r\nONLINE RD0\r\nADD User f Y\r\n\r\nQUIT Y\r\n";
        let mut f = ScriptFeeder::new(s);
        assert!(f.take_ready());
        assert_eq!(feed_line(&mut f), b" \x03ONLINE RD0\r");
        f.transmit(0);
        assert!(f.take_ready());
        assert_eq!(feed_line(&mut f), b"ADD User f Y\r");
        f.transmit(0);
        assert_eq!(feed_line(&mut f), b"\r");
        f.transmit(0);
        assert_eq!(feed_line(&mut f), b"QUIT Y\r");
        f.transmit(0);
        assert!(!f.take_ready());
        f.transmit(0x17);
        assert_eq!(f.outcome, Outcome::Done);
    }

    #[test]
    fn error_text() {
        let mut f = ScriptFeeder::new(b"ONLINE RD0\n");
        feed_line(&mut f);
        for c in b"No such volume" {
            f.transmit(*c);
        }
        f.transmit(7);
        assert_eq!(f.outcome, Outcome::Error("Error on line: 1\nNo such volume".into()));
    }

    #[test]
    fn boot_stream_sends_once() {
        let mut b = BootStream::new(vec![1, 2, 3]);
        assert!(!b.finished());
        assert_eq!(b.poll(), vec![vec![1, 2, 3]]);
        assert!(b.finished());
        assert!(b.poll().is_empty());
    }
}
