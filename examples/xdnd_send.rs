//! Test helper: drop files on an X11 window with the XDND protocol, as a desktop file
//! manager would. `cargo run --example xdnd_send -- WINDOW ROOT_X ROOT_Y FILE...`
//! (WINDOW: decimal or 0x-hex X window id, e.g. from `xdotool search --name GlobalView`).
#[cfg(all(unix, not(target_os = "macos")))]
fn main() {
    use std::ffi::CString;
    use std::os::raw::{c_long, c_uchar, c_ulong};
    use std::time::{Duration, Instant};
    use x11_dl::xlib;

    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: xdnd_send WINDOW ROOT_X ROOT_Y FILE...");
        std::process::exit(2);
    }
    let parse = |s: &str| if let Some(h) = s.strip_prefix("0x") { u64::from_str_radix(h, 16).unwrap() } else { s.parse().unwrap() };
    let target = parse(&a[1]) as xlib::Window;
    let (rx, ry): (i64, i64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let mut list = String::new();
    for f in &a[4..] {
        let p = std::fs::canonicalize(f).expect("file");
        list.push_str("file://");
        for b in p.to_string_lossy().bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                list.push(b as char);
            } else {
                list.push_str(&format!("%{:02X}", b));
            }
        }
        list.push_str("\r\n");
    }
    let x = xlib::Xlib::open().expect("libX11");
    unsafe {
        let dpy = (x.XOpenDisplay)(std::ptr::null());
        assert!(!dpy.is_null(), "no display");
        let atom = |n: &str| {
            let c = CString::new(n).unwrap();
            (x.XInternAtom)(dpy, c.as_ptr(), 0)
        };
        let (proxy_a, enter, position, status, drop_a, finished, selection, copy, uri) = (
            atom("XdndProxy"), atom("XdndEnter"), atom("XdndPosition"), atom("XdndStatus"), atom("XdndDrop"),
            atom("XdndFinished"), atom("XdndSelection"), atom("XdndActionCopy"), atom("text/uri-list"),
        );
        let root = (x.XDefaultRootWindow)(dpy);
        let source = (x.XCreateSimpleWindow)(dpy, root, -10, -10, 1, 1, 0, 0, 0);
        (x.XSetSelectionOwner)(dpy, selection, source, xlib::CurrentTime);
        // messages go to the XdndProxy window when the target names one
        let mut to = target;
        let (mut ty, mut fmt, mut n, mut after) = (0, 0, 0, 0);
        let mut data: *mut c_uchar = std::ptr::null_mut();
        (x.XGetWindowProperty)(dpy, target, proxy_a, 0, 1, 0, xlib::XA_WINDOW, &mut ty, &mut fmt, &mut n, &mut after, &mut data);
        if n == 1 && !data.is_null() {
            to = *(data as *const c_ulong);
            (x.XFree)(data as *mut _);
        }
        let send = |kind: xlib::Atom, d: [c_long; 5]| {
            let mut ev: xlib::XEvent = std::mem::zeroed();
            ev.client_message.type_ = xlib::ClientMessage;
            ev.client_message.display = dpy;
            ev.client_message.window = target;
            ev.client_message.message_type = kind;
            ev.client_message.format = 32;
            for (i, v) in d.iter().enumerate() {
                ev.client_message.data.set_long(i, *v);
            }
            (x.XSendEvent)(dpy, to, 0, 0, &mut ev);
            (x.XFlush)(dpy);
        };
        send(enter, [source as c_long, 5 << 24, uri as c_long, 0, 0]);
        send(position, [source as c_long, 0, ((rx << 16) | ry) as c_long, 0, copy as c_long]);
        let start = Instant::now();
        let mut dropped = false;
        while start.elapsed() < Duration::from_secs(10) {
            if (x.XPending)(dpy) == 0 {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let mut ev: xlib::XEvent = std::mem::zeroed();
            (x.XNextEvent)(dpy, &mut ev);
            match ev.get_type() {
                xlib::ClientMessage if ev.client_message.message_type == status && !dropped => {
                    let accept = ev.client_message.data.get_long(1) & 1;
                    println!("status: accept={}", accept);
                    send(drop_a, [source as c_long, 0, 0, 0, 0]);
                    dropped = true;
                }
                xlib::ClientMessage if ev.client_message.message_type == finished => {
                    println!("finished: accepted={}", ev.client_message.data.get_long(1) & 1);
                    return;
                }
                xlib::SelectionRequest => {
                    let r = ev.selection_request;
                    (x.XChangeProperty)(dpy, r.requestor, r.property, uri, 8, xlib::PropModeReplace, list.as_ptr(), list.len() as i32);
                    let mut n: xlib::XEvent = std::mem::zeroed();
                    n.selection.type_ = xlib::SelectionNotify;
                    n.selection.requestor = r.requestor;
                    n.selection.selection = r.selection;
                    n.selection.target = r.target;
                    n.selection.property = r.property;
                    n.selection.time = r.time;
                    (x.XSendEvent)(dpy, r.requestor, 0, 0, &mut n);
                    (x.XFlush)(dpy);
                    println!("sent uri-list ({} bytes)", list.len());
                }
                _ => {}
            }
        }
        eprintln!("timed out");
        std::process::exit(1);
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn main() {
    eprintln!("xdnd_send: X11 only");
}
