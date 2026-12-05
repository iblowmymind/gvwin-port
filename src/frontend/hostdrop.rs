//! Files dropped on the GlobalView window from the host desktop (what WM_DROPFILES gave
//! GVWin's DRAGDROP). The window library has no drop support, so on X11 this speaks the XDND
//! protocol itself: the window advertises XdndAware with an XdndProxy that this module's own
//! X connection owns, receives the drag messages there, fetches the `text/uri-list` and
//! answers XdndFinished. Elsewhere `poll` returns nothing (yet).
use std::path::PathBuf;

/// A drop: the point in window pixels and the files.
pub type Dropped = (i32, i32, Vec<PathBuf>);

/// Decode a `text/uri-list` into local paths (`file://` URIs, %XX escapes).
pub fn parse_uri_list(s: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in s.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("file://") else { continue };
        // file://host/path: skip the host part
        let path = match rest.find('/') {
            Some(i) => &rest[i..],
            None => continue,
        };
        let b = path.as_bytes();
        let mut bytes = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(v) = u8::from_str_radix(&path[i + 1..i + 3], 16) {
                    bytes.push(v);
                    i += 3;
                    continue;
                }
            }
            bytes.push(b[i]);
            i += 1;
        }
        out.push(PathBuf::from(String::from_utf8_lossy(&bytes).to_string()));
    }
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{parse_uri_list, Dropped};
    use std::ffi::CString;
    use std::os::raw::{c_int, c_long, c_uchar, c_ulong};
    use x11_dl::xlib;

    pub struct HostDrop {
        x: xlib::Xlib,
        dpy: *mut xlib::Display,
        window: xlib::Window,
        proxy: xlib::Window,
        source: xlib::Window,
        pos: (i32, i32),
        atoms: Atoms,
    }

    struct Atoms {
        aware: xlib::Atom,
        proxy: xlib::Atom,
        enter: xlib::Atom,
        position: xlib::Atom,
        status: xlib::Atom,
        leave: xlib::Atom,
        drop: xlib::Atom,
        finished: xlib::Atom,
        selection: xlib::Atom,
        copy: xlib::Atom,
        uri_list: xlib::Atom,
        target: xlib::Atom,
    }

    impl HostDrop {
        /// `window`: the X11 window id of the GlobalView window.
        pub fn new(window: u64) -> Option<HostDrop> {
            let x = xlib::Xlib::open().ok()?;
            unsafe {
                let dpy = (x.XOpenDisplay)(std::ptr::null());
                if dpy.is_null() {
                    return None;
                }
                let atom = |n: &str| {
                    let c = CString::new(n).unwrap();
                    (x.XInternAtom)(dpy, c.as_ptr(), 0)
                };
                let atoms = Atoms {
                    aware: atom("XdndAware"),
                    proxy: atom("XdndProxy"),
                    enter: atom("XdndEnter"),
                    position: atom("XdndPosition"),
                    status: atom("XdndStatus"),
                    leave: atom("XdndLeave"),
                    drop: atom("XdndDrop"),
                    finished: atom("XdndFinished"),
                    selection: atom("XdndSelection"),
                    copy: atom("XdndActionCopy"),
                    uri_list: atom("text/uri-list"),
                    target: atom("GVWIN_DROP"),
                };
                let root = (x.XDefaultRootWindow)(dpy);
                let proxy = (x.XCreateSimpleWindow)(dpy, root, -10, -10, 1, 1, 0, 0, 0);
                let version: c_ulong = 5;
                for w in [window, proxy] {
                    (x.XChangeProperty)(dpy, w, atoms.aware, xlib::XA_ATOM, 32, xlib::PropModeReplace, &version as *const c_ulong as *const c_uchar, 1);
                    (x.XChangeProperty)(dpy, w, atoms.proxy, xlib::XA_WINDOW, 32, xlib::PropModeReplace, &proxy as *const c_ulong as *const c_uchar, 1);
                }
                (x.XFlush)(dpy);
                Some(HostDrop { x, dpy, window, proxy, source: 0, pos: (0, 0), atoms })
            }
        }

        fn send(&self, to: xlib::Window, kind: xlib::Atom, data: [c_long; 5]) {
            unsafe {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                ev.client_message.type_ = xlib::ClientMessage;
                ev.client_message.display = self.dpy;
                ev.client_message.window = to;
                ev.client_message.message_type = kind;
                ev.client_message.format = 32;
                for (i, v) in data.iter().enumerate() {
                    ev.client_message.data.set_long(i, *v);
                }
                (self.x.XSendEvent)(self.dpy, to, 0, 0, &mut ev);
                (self.x.XFlush)(self.dpy);
            }
        }

        /// Handle pending drag messages; a completed drop is returned.
        pub fn poll(&mut self) -> Option<Dropped> {
            let a = &self.atoms;
            let mut result = None;
            unsafe {
                while (self.x.XPending)(self.dpy) > 0 {
                    let mut ev: xlib::XEvent = std::mem::zeroed();
                    (self.x.XNextEvent)(self.dpy, &mut ev);
                    match ev.get_type() {
                        xlib::ClientMessage => {
                            let cm = ev.client_message;
                            let l = |i: usize| cm.data.get_long(i);
                            if cm.message_type == a.enter {
                                self.source = l(0) as xlib::Window;
                            } else if cm.message_type == a.position {
                                self.source = l(0) as xlib::Window;
                                let (rx, ry) = ((l(2) >> 16) as c_int, (l(2) & 0xffff) as c_int);
                                let (mut wx, mut wy, mut child) = (0, 0, 0);
                                let root = (self.x.XDefaultRootWindow)(self.dpy);
                                (self.x.XTranslateCoordinates)(self.dpy, root, self.window, rx, ry, &mut wx, &mut wy, &mut child);
                                self.pos = (wx, wy);
                                self.send(self.source, a.status, [self.window as c_long, 1, 0, 0, a.copy as c_long]);
                            } else if cm.message_type == a.leave {
                                self.source = 0;
                            } else if cm.message_type == a.drop {
                                self.source = l(0) as xlib::Window;
                                (self.x.XConvertSelection)(self.dpy, a.selection, a.uri_list, a.target, self.proxy, l(2) as xlib::Time);
                                (self.x.XFlush)(self.dpy);
                            }
                        }
                        xlib::SelectionNotify => {
                            let sn = ev.selection;
                            let mut files = Vec::new();
                            if sn.property != 0 {
                                let (mut ty, mut fmt, mut n, mut after) = (0, 0, 0, 0);
                                let mut data: *mut c_uchar = std::ptr::null_mut();
                                (self.x.XGetWindowProperty)(self.dpy, self.proxy, sn.property, 0, 1 << 20, 1, 0, &mut ty, &mut fmt, &mut n, &mut after, &mut data);
                                if !data.is_null() {
                                    let bytes = std::slice::from_raw_parts(data, n as usize);
                                    files = parse_uri_list(&String::from_utf8_lossy(bytes));
                                    (self.x.XFree)(data as *mut _);
                                }
                            }
                            self.send(self.source, a.finished, [self.window as c_long, !files.is_empty() as c_long, a.copy as c_long, 0, 0]);
                            self.source = 0;
                            if !files.is_empty() {
                                result = Some((self.pos.0, self.pos.1, files));
                            }
                        }
                        _ => {}
                    }
                }
            }
            result
        }
    }

    impl Drop for HostDrop {
        fn drop(&mut self) {
            unsafe {
                (self.x.XDestroyWindow)(self.dpy, self.proxy);
                (self.x.XCloseDisplay)(self.dpy);
            }
        }
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
mod imp {
    use super::Dropped;
    pub struct HostDrop;
    impl HostDrop {
        pub fn new(_window: u64) -> Option<HostDrop> {
            None
        }
        pub fn poll(&mut self) -> Option<Dropped> {
            None
        }
    }
}

pub use imp::HostDrop;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uris() {
        let l = parse_uri_list("file:///home/me/My%20File.txt\r\n# comment\r\nfile://host/tmp/a\r\nhttp://x/y\r\n");
        assert_eq!(l, vec![PathBuf::from("/home/me/My File.txt"), PathBuf::from("/tmp/a")]);
    }
}
