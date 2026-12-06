//! On-line help service: the native counterpart of GVWHELP.EXE (stream server 0x69).
//!
//! GVWHELP reads one request record of up to 64 bytes and answers with one 12-byte record,
//! both little-endian dwords {command, length, argument} (docs/hostsvc-re.md):
//! * 2: hello, answered with 3 and argument 0x100 (protocol version);
//! * 4: show help, argument = topic: 0 index of HelpFile, 1/3/5 contexts 0xc002 / 0xc014 /
//!   0xc004 of HelpFile, 4 index of HelpSystemMessageFile, 2 unsupported (status 1), else
//!   status 2; answered with 5 and the status (0 ok, 1 WinHelp failed, 2 no help file);
//! * 6: run the tutorial ([Tutorial] TutorialCmdLine), answered with 7 (status 3 when not
//!   configured, 1 when it could not be started);
//! * 8: About box (dialog "GuamAboutBox"), answered with 9;
//! * 0xa: goodbye, answered with 0xb, then GVWHELP deletes the stream;
//! * anything else: answered with 1, status 1.
use super::le32;
use mesa::agents::StreamService;
use std::path::PathBuf;

/// What the host is asked to do (WinHelp's commands as GVWHELP issues them).
#[derive(Clone, Debug, PartialEq)]
pub enum HelpRequest {
    /// WinHelp HELP_INDEX (3).
    Index(PathBuf),
    /// WinHelp HELP_CONTEXT (1) with a context number.
    Context(PathBuf, u32),
    /// WinExec of the tutorial command line.
    Tutorial(String),
    /// The about box.
    About(PathBuf),
}

/// Topic table at GVWHELP ds:0x1a, indexed by the argument of command 4.
const CONTEXTS: [(u32, u32); 3] = [(1, 0xc002), (3, 0xc014), (5, 0xc004)];

pub struct HelpService {
    pub help_file: PathBuf,
    pub sysmsg_file: PathBuf,
    pub tutorial: String,
    /// Performs a request; false when it failed (WinHelp / WinExec failure).
    pub run: Box<dyn FnMut(HelpRequest) -> bool>,
    done: bool,
}

fn reply(code: u32, status: u32) -> Vec<u8> {
    let mut r = Vec::with_capacity(12);
    r.extend_from_slice(&code.to_le_bytes());
    r.extend_from_slice(&12u32.to_le_bytes());
    r.extend_from_slice(&status.to_le_bytes());
    r
}

impl HelpService {
    pub fn new(
        help_file: PathBuf,
        sysmsg_file: PathBuf,
        tutorial: String,
        run: Box<dyn FnMut(HelpRequest) -> bool>,
    ) -> Self {
        HelpService { help_file, sysmsg_file, tutorial, run, done: false }
    }

    fn show(&mut self, topic: u32) -> u32 {
        if self.help_file.as_os_str().is_empty() {
            return 2;
        }
        let req = match topic {
            0 => HelpRequest::Index(self.help_file.clone()),
            4 => HelpRequest::Index(self.sysmsg_file.clone()),
            2 => return 1,
            t => match CONTEXTS.iter().find(|(k, _)| *k == t) {
                Some(&(_, ctx)) => HelpRequest::Context(self.help_file.clone(), ctx),
                None => return 2,
            },
        };
        if (self.run)(req) { 0 } else { 1 }
    }
}

impl StreamService for HelpService {
    fn receive(&mut self, record: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let cmd = le32(record, 0);
        let arg = le32(record, 8);
        let r = match cmd {
            2 => reply(3, 0x100),
            4 => {
                let s = self.show(arg);
                reply(5, s)
            }
            6 => {
                let s = if self.tutorial.is_empty() {
                    3
                } else if (self.run)(HelpRequest::Tutorial(self.tutorial.clone())) {
                    0
                } else {
                    1
                };
                reply(7, s)
            }
            8 => {
                let s = if (self.run)(HelpRequest::About(self.help_file.clone())) { 0 } else { 1 };
                reply(9, s)
            }
            0xa => {
                self.done = true;
                reply(0xb, 0)
            }
            _ => reply(1, 1),
        };
        vec![r]
    }
    fn finished(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn req(cmd: u32, arg: u32) -> Vec<u8> {
        [cmd, 12, arg].iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn protocol() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let l2 = log.clone();
        let mut s = HelpService::new(
            "gvwin.hlp".into(),
            "gvsysmsg.hlp".into(),
            String::new(),
            Box::new(move |r| {
                l2.borrow_mut().push(r);
                true
            }),
        );
        assert_eq!(s.receive(&req(2, 0), None), vec![reply(3, 0x100)]);
        assert_eq!(s.receive(&req(4, 3), None), vec![reply(5, 0)]);
        assert_eq!(log.borrow()[0], HelpRequest::Context("gvwin.hlp".into(), 0xc014));
        assert_eq!(s.receive(&req(4, 2), None), vec![reply(5, 1)]);
        assert_eq!(s.receive(&req(6, 0), None), vec![reply(7, 3)]);
        assert_eq!(s.receive(&req(8, 0), None), vec![reply(9, 0)]);
        assert_eq!(log.borrow()[1], HelpRequest::About("gvwin.hlp".into()));
        assert!(!s.finished());
        assert_eq!(s.receive(&req(0xa, 0), None), vec![reply(0xb, 0)]);
        assert!(s.finished());
    }
}
