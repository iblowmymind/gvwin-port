//! What GVWMAIN did to its main window that the window library does not offer, per host:
//! * warp the pointer when Pilot moves the mouse (mouse agent setPosition / cursor offset ->
//!   SetCursorPos, GVWMAIN 0xa6ee / 0xa76c);
//! * the window states the Workspace menu asks for through WNDCTRL (Workspace in Window, in
//!   Full Screen, Minimize: GVWMAIN 0x14174 MoveWindow / ShowWindow; full screen is the client
//!   area covering the screen with the frame outside it);
//! * the lock-key state, which GVWMAIN reads (GetKeyboardState) when the window is activated;
//! * Windows only: "Help" and "Terminate" in the window's Control menu (GVWMAIN 0x1d6d:
//!   GetSystemMenu, ids 0xe001 / 0xe000) and the Terminate warning when Windows ends the
//!   session (WM_QUERYENDSESSION, 0xe5a7).
use crate::hostsvc::window::WinState;

/// A Control-menu command for the front end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    /// GVWMAIN 0xe534: WinHelp(HelpFile, HELP_INDEX)
    Help,
    /// GVWMAIN 0xe4ca: the Terminate warning, then stop
    Terminate,
    /// the user confirmed the warning when Windows ended the session: stop now
    EndSession,
}

/// Lock-key state: Caps Lock, Num Lock, Scroll Lock.
pub type Locks = [bool; 3];

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{Locks, MenuCommand, WinState};
    use std::ffi::CString;
    use std::os::raw::{c_long, c_uint};
    use x11_dl::xlib;

    pub struct HostWin {
        x: xlib::Xlib,
        dpy: *mut xlib::Display,
        window: xlib::Window,
    }

    impl HostWin {
        pub fn new(window: u64) -> Option<HostWin> {
            let x = xlib::Xlib::open().ok()?;
            let dpy = unsafe { (x.XOpenDisplay)(std::ptr::null()) };
            if dpy.is_null() || window == 0 {
                return None;
            }
            Some(HostWin { x, dpy, window })
        }
        /// Move the host pointer to (x, y) in the window's client area.
        pub fn warp(&self, x: i32, y: i32) {
            unsafe {
                (self.x.XWarpPointer)(self.dpy, 0, self.window, 0, 0, 0, 0, x, y);
                (self.x.XFlush)(self.dpy);
            }
        }
        fn atom(&self, n: &str) -> xlib::Atom {
            let c = CString::new(n).unwrap();
            unsafe { (self.x.XInternAtom)(self.dpy, c.as_ptr(), 0) }
        }
        /// _NET_WM_STATE add (1) / remove (0) of the full-screen state (EWMH).
        fn fullscreen(&self, on: bool) {
            unsafe {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                ev.client_message.type_ = xlib::ClientMessage;
                ev.client_message.window = self.window;
                ev.client_message.message_type = self.atom("_NET_WM_STATE");
                ev.client_message.format = 32;
                ev.client_message.data.set_long(0, on as c_long);
                ev.client_message.data.set_long(1, self.atom("_NET_WM_STATE_FULLSCREEN") as c_long);
                ev.client_message.data.set_long(3, 1);
                let root = (self.x.XDefaultRootWindow)(self.dpy);
                (self.x.XSendEvent)(self.dpy, root, 0, xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask, &mut ev);
            }
        }
        pub fn set_state(&self, st: WinState) {
            unsafe {
                match st {
                    WinState::Minimized => {
                        let screen = (self.x.XDefaultScreen)(self.dpy);
                        (self.x.XIconifyWindow)(self.dpy, self.window, screen);
                    }
                    WinState::Maximized => {
                        (self.x.XMapRaised)(self.dpy, self.window);
                        self.fullscreen(true);
                    }
                    WinState::Normal => {
                        (self.x.XMapRaised)(self.dpy, self.window);
                        self.fullscreen(false);
                    }
                }
                (self.x.XFlush)(self.dpy);
            }
        }
        /// XKB indicators: Caps Lock 1, Num Lock 2, Scroll Lock 4 (the core keyboard's usual
        /// indicator order).
        pub fn locks(&self) -> Option<Locks> {
            let mut s: c_uint = 0;
            let ok = unsafe { (self.x.XkbGetIndicatorState)(self.dpy, 0x100, &mut s) } == 0;
            ok.then(|| [s & 1 != 0, s & 2 != 0, s & 4 != 0])
        }
        pub fn menu_command(&mut self) -> Option<MenuCommand> {
            None
        }
    }

    impl Drop for HostWin {
        fn drop(&mut self) {
            unsafe {
                (self.x.XCloseDisplay)(self.dpy);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{Locks, MenuCommand, WinState};
    use crate::hostsvc::window::{TERMINATE_CAPTION, TERMINATE_TEXT};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const ID_TERMINATE: usize = 0xe000;
    const ID_HELP: usize = 0xe001;
    static OLD_PROC: Mutex<isize> = Mutex::new(0);
    static COMMANDS: Mutex<Vec<MenuCommand>> = Mutex::new(Vec::new());

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_SYSCOMMAND if wp == ID_HELP => {
                COMMANDS.lock().unwrap().push(MenuCommand::Help);
                return 0;
            }
            WM_SYSCOMMAND if wp == ID_TERMINATE => {
                COMMANDS.lock().unwrap().push(MenuCommand::Terminate);
                return 0;
            }
            // GVWMAIN 0xe5a7: Windows is ending the session: the Terminate warning first
            WM_QUERYENDSESSION => {
                let (t, c) = (wide(TERMINATE_TEXT), wide(TERMINATE_CAPTION));
                if MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OKCANCEL) == IDOK {
                    COMMANDS.lock().unwrap().push(MenuCommand::EndSession);
                    return 1;
                }
                return 0;
            }
            _ => {}
        }
        let old = *OLD_PROC.lock().unwrap();
        let old: WNDPROC = std::mem::transmute(old);
        CallWindowProcW(old, hwnd, msg, wp, lp)
    }

    pub struct HostWin {
        hwnd: HWND,
        /// the window rectangle before Full Screen
        normal: Option<RECT>,
    }

    impl HostWin {
        pub fn new(window: u64) -> Option<HostWin> {
            let hwnd = window as HWND;
            if hwnd.is_null() {
                return None;
            }
            unsafe {
                let old = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc as *const () as isize);
                if old != 0 {
                    *OLD_PROC.lock().unwrap() = old;
                    // GVWMAIN 0x1d6d: Help (and a separator) before Close; Terminate where
                    // Windows 3.1 had Switch To
                    let menu = GetSystemMenu(hwnd, 0);
                    if !menu.is_null() {
                        let help = wide("Help");
                        let term = wide("Terminate");
                        InsertMenuW(menu, SC_CLOSE, MF_BYCOMMAND | MF_STRING, ID_HELP, help.as_ptr());
                        InsertMenuW(menu, SC_CLOSE, MF_BYCOMMAND | MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(menu, MF_STRING, ID_TERMINATE, term.as_ptr());
                    }
                }
            }
            Some(HostWin { hwnd, normal: None })
        }
        pub fn warp(&self, x: i32, y: i32) {
            let mut p = POINT { x, y };
            unsafe {
                ClientToScreen(self.hwnd, &mut p);
                SetCursorPos(p.x, p.y);
            }
        }
        pub fn set_state(&mut self, st: WinState) {
            unsafe {
                match st {
                    WinState::Minimized => {
                        ShowWindow(self.hwnd, SW_MINIMIZE);
                    }
                    WinState::Maximized => {
                        // the client area covers the screen, the frame and caption outside it
                        let mut r: RECT = std::mem::zeroed();
                        let mut c: RECT = std::mem::zeroed();
                        GetWindowRect(self.hwnd, &mut r);
                        GetClientRect(self.hwnd, &mut c);
                        if self.normal.is_none() {
                            self.normal = Some(r);
                        }
                        let mut org = POINT { x: 0, y: 0 };
                        ClientToScreen(self.hwnd, &mut org);
                        let (left, top) = (org.x - r.left, org.y - r.top);
                        let (right, bottom) = (r.right - r.left - left - c.right, r.bottom - r.top - top - c.bottom);
                        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                        ShowWindow(self.hwnd, SW_RESTORE);
                        MoveWindow(self.hwnd, -left, -top, sw + left + right, sh + top + bottom, 1);
                    }
                    WinState::Normal => {
                        ShowWindow(self.hwnd, SW_RESTORE);
                        if let Some(r) = self.normal.take() {
                            MoveWindow(self.hwnd, r.left, r.top, r.right - r.left, r.bottom - r.top, 1);
                        }
                    }
                }
            }
        }
        pub fn locks(&self) -> Option<Locks> {
            unsafe { Some([GetKeyState(0x14) & 1 != 0, GetKeyState(0x90) & 1 != 0, GetKeyState(0x91) & 1 != 0]) }
        }
        pub fn menu_command(&mut self) -> Option<MenuCommand> {
            let mut c = COMMANDS.lock().unwrap();
            if c.is_empty() { None } else { Some(c.remove(0)) }
        }
    }
}

/// macOS: the window library's handle is its NSWindow.
#[cfg(target_os = "macos")]
mod imp {
    use super::{Locks, MenuCommand, WinState};
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSPoint, NSRect};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
        fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
        fn CGEventSourceFlagsState(state: i32) -> u64;
        fn CGMainDisplayID() -> u32;
        fn CGDisplayPixelsHigh(display: u32) -> usize;
    }

    pub struct HostWin {
        win: *mut AnyObject,
    }

    impl HostWin {
        pub fn new(window: u64) -> Option<HostWin> {
            let win = window as *mut AnyObject;
            (!win.is_null()).then_some(HostWin { win })
        }
        /// Client point -> screen (Cocoa: bottom-left origin) -> CoreGraphics global
        /// coordinates (top-left of the main display).
        pub fn warp(&self, x: i32, y: i32) {
            unsafe {
                let view: *mut AnyObject = msg_send![self.win, contentView];
                if view.is_null() {
                    return;
                }
                let frame: NSRect = msg_send![view, frame];
                let local = NSRect::new(NSPoint::new(x as f64, frame.size.height - y as f64), Default::default());
                let screen: NSRect = msg_send![self.win, convertRectToScreen: local];
                let h = CGDisplayPixelsHigh(CGMainDisplayID()) as f64;
                CGWarpMouseCursorPosition(CGPoint { x: screen.origin.x, y: h - screen.origin.y });
                CGAssociateMouseAndMouseCursorPosition(1);
            }
        }
        pub fn set_state(&mut self, st: WinState) {
            unsafe {
                let mask: usize = msg_send![self.win, styleMask];
                let full = mask & (1 << 14) != 0; // NSWindowStyleMaskFullScreen
                let nil: *mut AnyObject = std::ptr::null_mut();
                match st {
                    WinState::Minimized => {
                        let _: () = msg_send![self.win, miniaturize: nil];
                    }
                    WinState::Maximized => {
                        let _: () = msg_send![self.win, deminiaturize: nil];
                        if !full {
                            let _: () = msg_send![self.win, toggleFullScreen: nil];
                        }
                    }
                    WinState::Normal => {
                        let _: () = msg_send![self.win, deminiaturize: nil];
                        if full {
                            let _: () = msg_send![self.win, toggleFullScreen: nil];
                        }
                    }
                }
            }
        }
        /// Caps Lock only (Macs have no Num Lock or Scroll Lock state).
        pub fn locks(&self) -> Option<Locks> {
            // kCGEventSourceStateCombinedSessionState 0, kCGEventFlagMaskAlphaShift 0x10000
            let f = unsafe { CGEventSourceFlagsState(0) };
            Some([f & 0x10000 != 0, false, false])
        }
        pub fn menu_command(&mut self) -> Option<MenuCommand> {
            None
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::{Locks, MenuCommand, WinState};
    pub struct HostWin;
    impl HostWin {
        pub fn new(_window: u64) -> Option<HostWin> {
            None
        }
        pub fn warp(&self, _x: i32, _y: i32) {}
        pub fn set_state(&mut self, _st: WinState) {}
        pub fn locks(&self) -> Option<Locks> {
            None
        }
        pub fn menu_command(&mut self) -> Option<MenuCommand> {
            None
        }
    }
}

pub use imp::HostWin;
