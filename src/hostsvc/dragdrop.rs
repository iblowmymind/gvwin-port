//! Drag and drop: the native counterpart of DRAGDROP.EXE. It accepts server 0x6b (Pilot's
//! connection) and creates a stream to server 0x68 for each set of host files dropped on the
//! GlobalView window. It never touches files itself.
//!
//! Requests on 0x6b (little-endian dwords {command, length, ...}; under 8 bytes -> {0xa, 0xc, 1}):
//! * 2 hello -> {3, 0x10, 0, 0x10000}
//! * 5 acknowledge -> {0xa, 0xc, 0}
//! * 6 Pilot starts dragging icons out of GlobalView: no reply now. When the mouse button
//!   next changes, the drag ends: over the GlobalView window the click goes to Pilot and the
//!   reply is {0xa, 0xc, 0}; elsewhere (no window that accepts files) GVWin sends Escape to
//!   GlobalView and replies {0xa, 0xc, 4}. (Dropping onto another program, the {7, ...}
//!   exchange and cmd 8, needs a host drop target; this front end has none.)
//! * 8 drop files on the window under the pointer -> {9, 0xc, 1} (no target, see above)
//! * 0xa close -> {0xb, 0xc, 0}, then delete; 0xb delete at once; other -> {0xa, 0xc, 2}
//!
//! Host files dropped on the window (WM_DROPFILES): unless a drop is pending ("Already
//! dragging to GVWin.") or Pilot is dragging ("Already dragging to Windows."), a stream to
//! server 0x68 carries {dword 4, dword length, word x, word y, word count, name NUL ..., NUL}
//! with full DOS paths; Pilot answers on it with the commands above and deletes it.
use super::le32;
use mesa::agents::StreamService;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

pub const SERVER: u32 = 0x6b;
pub const DROP_SERVER: u32 = 0x68;

pub const BUSY_GVWIN: &str = "Already dragging to GVWin.";
pub const BUSY_WINDOWS: &str = "Already dragging to Windows.";

/// State shared between the services and the front end.
#[derive(Default)]
pub struct DragCtl {
    /// Pilot started a drag (cmd 6) that has not ended yet
    pub dragging: bool,
    /// a drop stream to Pilot is open
    pub drop_pending: bool,
    /// replies that end a drag, sent on Pilot's connection
    replies: VecDeque<Vec<u8>>,
    /// drop records waiting for their stream
    pub drops: VecDeque<Vec<u8>>,
}

fn rec(code: u32, len: u32, status: u32, value: Option<u32>) -> Vec<u8> {
    let mut r: Vec<u8> = [code, len, status].iter().flat_map(|v| v.to_le_bytes()).collect();
    if let Some(v) = value {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r
}

impl DragCtl {
    /// The mouse button changed while Pilot drags: `inside` = over the GlobalView window.
    /// Returns true if GlobalView must get an Escape key (drop refused).
    pub fn drag_ended(&mut self, inside: bool) -> bool {
        if !self.dragging {
            return false;
        }
        self.dragging = false;
        self.replies.push_back(rec(0xa, 0xc, if inside { 0 } else { 4 }, None));
        !inside
    }

    /// Host files dropped at workspace point (x, y), as DOS paths. Err(message) if refused.
    pub fn drop_files(&mut self, x: i16, y: i16, names: &[String]) -> Result<(), &'static str> {
        if self.drop_pending {
            return Err(BUSY_GVWIN);
        }
        if self.dragging {
            return Err(BUSY_WINDOWS);
        }
        if names.is_empty() {
            return Ok(());
        }
        let mut body = Vec::new();
        for n in names {
            let a = winhelp::to_ansi(n);
            body.extend_from_slice(&a[..a.len().min(0x7f)]);
            body.push(0);
        }
        body.push(0);
        let len = (0xe + body.len()) as u32;
        let mut r = Vec::new();
        r.extend_from_slice(&4u32.to_le_bytes());
        r.extend_from_slice(&len.to_le_bytes());
        r.extend_from_slice(&x.to_le_bytes());
        r.extend_from_slice(&y.to_le_bytes());
        r.extend_from_slice(&(names.len() as u16).to_le_bytes());
        r.extend_from_slice(&body);
        self.drop_pending = true;
        self.drops.push_back(r);
        Ok(())
    }
}

/// One DRAGDROP stream: Pilot's connection (server 0x6b) or a drop stream (0x68).
pub struct DragDropService {
    ctl: Rc<RefCell<DragCtl>>,
    /// the drop record this (PC-created) stream carries
    drop: Option<Vec<u8>>,
    is_drop: bool,
    done: bool,
}

impl DragDropService {
    pub fn new(ctl: Rc<RefCell<DragCtl>>) -> Self {
        DragDropService { ctl, drop: None, is_drop: false, done: false }
    }
    /// The next pending drop and the service of its stream (the front end creates it).
    pub fn take_drop(ctl: &Rc<RefCell<DragCtl>>) -> Option<Self> {
        let r = ctl.borrow_mut().drops.pop_front()?;
        Some(DragDropService { ctl: ctl.clone(), drop: Some(r), is_drop: true, done: false })
    }
}

impl StreamService for DragDropService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        if r.len() < 8 {
            return vec![rec(0xa, 0xc, 1, None)];
        }
        match le32(r, 0) {
            2 => vec![rec(3, 0x10, 0, Some(0x10000))],
            5 => vec![rec(0xa, 0xc, 0, None)],
            6 => {
                self.ctl.borrow_mut().dragging = true;
                Vec::new()
            }
            8 => vec![rec(9, 0xc, 1, None)],
            0xa => {
                self.done = true;
                vec![rec(0xb, 0xc, 0, None)]
            }
            0xb => {
                self.done = true;
                Vec::new()
            }
            _ => vec![rec(0xa, 0xc, 2, None)],
        }
    }
    fn poll(&mut self) -> Vec<Vec<u8>> {
        if let Some(d) = self.drop.take() {
            return vec![d];
        }
        if self.is_drop {
            return Vec::new();
        }
        self.ctl.borrow_mut().replies.drain(..).collect()
    }
    fn finished(&self) -> bool {
        self.done
    }
    fn closed(&mut self) {
        self.done = true;
    }
}

impl Drop for DragDropService {
    fn drop(&mut self) {
        if self.is_drop {
            // deleting the drop stream accepts drops again (0x17c)
            self.ctl.borrow_mut().drop_pending = false;
        }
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
        let ctl = Rc::new(RefCell::new(DragCtl::default()));
        let mut s = DragDropService::new(ctl.clone());
        assert_eq!(s.receive(&req(&[2, 0x10]), None), vec![rec(3, 0x10, 0, Some(0x10000))]);
        assert_eq!(s.receive(&[1, 2], None), vec![rec(0xa, 0xc, 1, None)]);
        // Pilot drags out of the window: Escape and status 4
        assert!(s.receive(&req(&[6, 0xc, 0]), None).is_empty());
        assert_eq!(ctl.borrow_mut().drop_files(0, 0, &["C:\\A.TXT".into()]), Err(BUSY_WINDOWS));
        assert!(ctl.borrow_mut().drag_ended(false));
        assert_eq!(s.poll(), vec![rec(0xa, 0xc, 4, None)]);
        // a host drop
        ctl.borrow_mut().drop_files(10, 20, &["C:\\A.TXT".into(), "D:\\B".into()]).unwrap();
        assert_eq!(ctl.borrow_mut().drop_files(0, 0, &["C:\\X".into()]), Err(BUSY_GVWIN));
        let mut d = DragDropService::take_drop(&ctl).unwrap();
        let r = d.poll().remove(0);
        assert_eq!(le32(&r, 0), 4);
        assert_eq!(le32(&r, 4) as usize, r.len());
        assert_eq!(&r[8..14], &[10, 0, 20, 0, 2, 0]);
        assert_eq!(&r[14..], b"C:\\A.TXT\0D:\\B\0\0");
        assert_eq!(d.receive(&req(&[0xa, 0xc, 0]), None), vec![rec(0xb, 0xc, 0, None)]);
        drop(d);
        assert!(!ctl.borrow().drop_pending);
    }
}
