//! Window control: the native counterpart of WNDCTRL.EXE (accepts server 0x6c; opens a
//! stream to server 0x6a for notifications when Pilot has no connection open).
//!
//! Requests from Pilot, little-endian dwords {command, length, argument, argument2}; replies
//! {code, length, status[, value]} (WNDCTRL dispatch at 0x177):
//! * 2 hello -> {3, 0x10, 0, 0x10000}
//! * 5 answer to a close notification: argument 0 = "the logoff option sheet is up" (if the
//!   window is minimized WNDCTRL shows the message box "Restore GVWin Window to view logoff
//!   option sheet.", GMESSAGE 0x1aa / 0x1ab), 4 = terminate (WM_SYSCOMMAND 0xE000 to GVWMAIN,
//!   which asks "This command stops GlobalView ..." and exits) -> {8, 0xc, 0}
//! * 6 set the window: argument2 0 minimize, 1 restore, 2 maximize (WM_SIZE to GVWMAIN) ->
//!   {7, 0xc, 0 or 2}
//! * 7 acknowledge a size notification -> {8, 0xc, 0}
//! * 8 close -> {9, 0xc, 0}, then delete; 9 delete at once
//! * 0xa query -> {0xb, 0x10, 0, 1 if GVWMAIN's state word +4 is 0}
//! * 0xc window state -> {0xd, 0x10, 0, 0 minimized / 1 normal / 3 maximized}
//! * 0xe terminate (as 5/4) -> {0xf, 0xc, 0}
//! * other -> {8, 0xc, 2}; a request shorter than 12 bytes -> {8, 0xc, 1}
//!
//! Notifications to Pilot, each on a new stream to server 0x6a and only while no connection
//! is open (otherwise WNDCTRL drops them): the window's close box -> {4, 0xc, 0} (GlobalView
//! shows its Logoff option sheet); a size change -> {6, 0x10, 0, 3 maximized / 0 minimized /
//! 1 restored}.
use super::le32;
use mesa::agents::StreamService;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

pub const SERVER: u32 = 0x6c;
pub const NOTIFY_SERVER: u32 = 0x6a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WinState {
    #[default]
    Normal,
    Minimized,
    Maximized,
}

/// What Pilot asked the front end to do.
#[derive(Clone, Debug, PartialEq)]
pub enum WinAction {
    SetState(WinState),
    /// stop GlobalView after the user confirms (GMESSAGE 0x19b / 0x19c)
    Terminate,
    /// an OK message box: (text, caption)
    Message(String, String),
}

/// GMESSAGE 0x19b, verbatim.
pub const TERMINATE_TEXT: &str = "This command stops GlobalView. \n\nUnsaved data MAY be lost and background activities will stop. \nYou may want to wait for background activities to finish. \n\nUse Terminate only if Close has no effect. \n\nDo you want to proceed?";
pub const TERMINATE_CAPTION: &str = "GVWin Terminate Warning";

/// State shared between the front end and the service objects.
#[derive(Default)]
pub struct WinCtl {
    pub state: WinState,
    /// notifications waiting for their own stream to server 0x6a (see `notify`)
    pub notes: VecDeque<Vec<u8>>,
    pub actions: Vec<WinAction>,
    /// open service connections
    pub connections: usize,
}

fn rec(code: u32, len: u32, status: u32, value: Option<u32>) -> Vec<u8> {
    let mut r: Vec<u8> = [code, len, status].iter().flat_map(|v| v.to_le_bytes()).collect();
    if let Some(v) = value {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r
}

impl WinCtl {
    /// WNDCTRL's message hook (0x254) tells Pilot only while no connection is open: it then
    /// creates a stream to server 0x6a for the notification. With a connection open the
    /// message is dropped.
    fn notify(&mut self, r: Vec<u8>) {
        // StrCreate at once marks a connection open, so a second message before Pilot
        // answers is dropped too
        if self.connections == 0 && self.notes.is_empty() {
            self.notes.push_back(r);
        }
    }
    /// The user closed the window: ask GlobalView (its Logoff option sheet), WM_CLOSE -> 0x3ea.
    pub fn close_request(&mut self) {
        self.notify(rec(4, 0xc, 0, None));
    }
    /// The window was minimized, restored or maximized (WM_SIZE -> 0x464).
    pub fn size_changed(&mut self, s: WinState) {
        if s != self.state {
            self.state = s;
            let v = match s {
                WinState::Maximized => 3,
                WinState::Minimized => 0,
                WinState::Normal => 1,
            };
            self.notify(rec(6, 0x10, 0, Some(v)));
        }
    }
    /// The next notification and the service of its 0x6a stream (the front end creates it).
    pub fn take_notification(ctl: &Rc<RefCell<WinCtl>>) -> Option<WindowService> {
        let note = ctl.borrow_mut().notes.pop_front()?;
        let mut s = WindowService::new(ctl.clone());
        s.note = Some(note);
        Some(s)
    }
}

pub struct WindowService {
    ctl: Rc<RefCell<WinCtl>>,
    /// the notification this (PC-created, server 0x6a) stream carries
    note: Option<Vec<u8>>,
    done: bool,
}

impl WindowService {
    pub fn new(ctl: Rc<RefCell<WinCtl>>) -> Self {
        ctl.borrow_mut().connections += 1;
        WindowService { ctl, note: None, done: false }
    }
}

impl Drop for WindowService {
    fn drop(&mut self) {
        let mut c = self.ctl.borrow_mut();
        c.connections = c.connections.saturating_sub(1);
    }
}

impl StreamService for WindowService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        if r.len() < 0xc {
            return vec![rec(8, 0xc, 1, None)];
        }
        let (cmd, arg, arg2) = (le32(r, 0), le32(r, 8), le32(r, 12));
        let mut c = self.ctl.borrow_mut();
        let out = match cmd {
            2 => rec(3, 0x10, 0, Some(0x10000)),
            5 => {
                match arg {
                    0 if c.state == WinState::Minimized => c.actions.push(WinAction::Message(
                        "Restore GVWin Window to view logoff option sheet.".into(),
                        "GVWin Close Option ".into(), // GMESSAGE 0x1ab
                    )),
                    4 => c.actions.push(WinAction::Terminate),
                    _ => {}
                }
                rec(8, 0xc, 0, None)
            }
            6 => {
                let s = match arg2 {
                    0 => Some(WinState::Minimized),
                    1 => Some(WinState::Normal),
                    2 => Some(WinState::Maximized),
                    _ => None,
                };
                match s {
                    Some(s) => {
                        c.actions.push(WinAction::SetState(s));
                        rec(7, 0xc, 0, None)
                    }
                    None => rec(7, 0xc, 2, None),
                }
            }
            7 => rec(8, 0xc, 0, None),
            8 => {
                self.done = true;
                rec(9, 0xc, 0, None)
            }
            9 => {
                self.done = true;
                return Vec::new();
            }
            0xa => rec(0xb, 0x10, 0, Some(1)),
            0xc => {
                let v = match c.state {
                    WinState::Minimized => 0,
                    WinState::Normal => 1,
                    WinState::Maximized => 3,
                };
                rec(0xd, 0x10, 0, Some(v))
            }
            0xe => {
                c.actions.push(WinAction::Terminate);
                rec(0xf, 0xc, 0, None)
            }
            _ => rec(8, 0xc, 2, None),
        };
        vec![out]
    }
    fn poll(&mut self) -> Vec<Vec<u8>> {
        self.note.take().into_iter().collect()
    }
    fn finished(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    #[test]
    fn protocol() {
        let ctl = Rc::new(RefCell::new(WinCtl::default()));
        let mut s = WindowService::new(ctl.clone());
        assert_eq!(ctl.borrow().connections, 1);
        assert_eq!(s.receive(&req(&[2, 0x10, 0, 0]), None), vec![rec(3, 0x10, 0, Some(0x10000))]);
        assert_eq!(s.receive(&req(&[0xc, 0x10, 0, 0]), None), vec![rec(0xd, 0x10, 0, Some(1))]);
        assert_eq!(s.receive(&req(&[6, 0x10, 0, 0]), None), vec![rec(7, 0xc, 0, None)]);
        assert_eq!(ctl.borrow().actions, vec![WinAction::SetState(WinState::Minimized)]);
        // while a connection is open, notifications are dropped
        ctl.borrow_mut().close_request();
        assert!(s.poll().is_empty() && ctl.borrow().notes.is_empty());
        drop(s);
        assert_eq!(ctl.borrow().connections, 0);
        // without one, each goes out on a new 0x6a stream
        ctl.borrow_mut().close_request();
        let mut n = WinCtl::take_notification(&ctl).unwrap();
        assert_eq!(n.poll(), vec![rec(4, 0xc, 0, None)]);
        assert!(n.poll().is_empty());
        assert_eq!(n.receive(&req(&[5, 0xc, 0, 0]), None), vec![rec(8, 0xc, 0, None)]);
        assert!(WinCtl::take_notification(&ctl).is_none());
    }
}
