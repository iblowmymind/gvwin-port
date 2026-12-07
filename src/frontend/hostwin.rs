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

/// A host scroll bar's range (window pixels): content length, visible length, position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar {
    pub total: usize,
    pub page: usize,
    pub pos: usize,
}

impl Bar {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    fn max(&self) -> usize {
        self.total.saturating_sub(self.page)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{Bar, Locks, MenuCommand, WinState};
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
        /// The X screen's current refresh rate (XFree86 VidMode-style RandR 1.0 rate).
        pub fn refresh_rate(&self) -> Option<usize> {
            let xrr = x11_dl::xrandr::Xrandr::open().ok()?;
            unsafe {
                let root = (self.x.XDefaultRootWindow)(self.dpy);
                let cfg = (xrr.XRRGetScreenInfo)(self.dpy, root);
                if cfg.is_null() {
                    return None;
                }
                let rate = (xrr.XRRConfigCurrentRate)(cfg);
                (xrr.XRRFreeScreenConfigInfo)(cfg);
                (rate > 0).then_some(rate as usize)
            }
        }
        /// X11 has no scroll bar of its own (toolkits draw theirs): the viewport draws them.
        pub fn bar_room(&self) -> Option<usize> {
            None
        }
        pub fn scroll_requests(&mut self, _h: Option<Bar>, _v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            (None, None)
        }
        pub fn set_scroll_bars(&mut self, _h: Option<Bar>, _v: Option<Bar>) {}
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
    use super::{Bar, Locks, MenuCommand, WinState};
    use crate::hostsvc::window::{TERMINATE_CAPTION, TERMINATE_TEXT};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW, ENUM_CURRENT_SETTINGS, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::Controls::{SetScrollInfo, ShowScrollBar};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const ID_TERMINATE: usize = 0xe000;
    const ID_HELP: usize = 0xe001;
    static OLD_PROC: Mutex<isize> = Mutex::new(0);
    static COMMANDS: Mutex<Vec<MenuCommand>> = Mutex::new(Vec::new());
    /// WM_HSCROLL / WM_VSCROLL: (vertical, request code, thumb position)
    static SCROLLS: Mutex<Vec<(bool, u32, i32)>> = Mutex::new(Vec::new());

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
            // GVWMAIN 0x13bf4: the window's own scroll bars
            WM_HSCROLL | WM_VSCROLL => {
                let vertical = msg == WM_VSCROLL;
                let code = (wp & 0xffff) as u32;
                let mut si: SCROLLINFO = std::mem::zeroed();
                si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                si.fMask = SIF_TRACKPOS;
                GetScrollInfo(hwnd, if vertical { SB_VERT } else { SB_HORZ }, &mut si);
                SCROLLS.lock().unwrap().push((vertical, code, si.nTrackPos));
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
        /// the scroll bars as last shown (horizontal, vertical)
        bars: (Option<Bar>, Option<Bar>),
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
            Some(HostWin { hwnd, normal: None, bars: (None, None) })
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
        /// The current refresh rate of the display the window is on.
        pub fn refresh_rate(&self) -> Option<usize> {
            unsafe {
                let mut device = std::ptr::null();
                let mut info = MONITORINFOEXW::default();
                info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                if !monitor.is_null() && GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut _) != 0 {
                    device = info.szDevice.as_ptr();
                }
                let mut dm: DEVMODEW = std::mem::zeroed();
                dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                (EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut dm) != 0 && dm.dmDisplayFrequency > 0)
                    .then_some(dm.dmDisplayFrequency as usize)
            }
        }
        /// Windows' scroll bars lie outside the client area: they take none of it.
        pub fn bar_room(&self) -> Option<usize> {
            Some(0)
        }
        /// The positions the user asked for with the scroll bars since the last call: arrows a
        /// line (32 pixels), the track a page, the thumb where it is dragged.
        pub fn scroll_requests(&mut self, h: Option<Bar>, v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            let (mut x, mut y) = (None, None);
            for (vertical, code, track) in std::mem::take(&mut *SCROLLS.lock().unwrap()) {
                let (Some(b), slot) = (if vertical { v } else { h }, if vertical { &mut y } else { &mut x }) else { continue };
                let cur = slot.unwrap_or(b.pos) as i64;
                let (line, page, max) = (32i64, b.page.max(1) as i64, b.max() as i64);
                let to = match code as i32 {
                    SB_LINEUP => cur - line,
                    SB_LINEDOWN => cur + line,
                    SB_PAGEUP => cur - page,
                    SB_PAGEDOWN => cur + page,
                    SB_THUMBTRACK | SB_THUMBPOSITION => track as i64,
                    SB_TOP => 0,
                    SB_BOTTOM => max,
                    _ => continue,
                };
                *slot = Some(to.clamp(0, max) as usize);
            }
            (x, y)
        }
        /// Show, update or hide the window's scroll bars (SetScrollInfo / ShowScrollBar).
        pub fn set_scroll_bars(&mut self, h: Option<Bar>, v: Option<Bar>) {
            for (bar, new, old) in [(SB_HORZ, h, &mut self.bars.0), (SB_VERT, v, &mut self.bars.1)] {
                if new == *old {
                    continue;
                }
                *old = new;
                unsafe {
                    match new {
                        Some(b) => {
                            let mut si: SCROLLINFO = std::mem::zeroed();
                            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                            si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
                            si.nMin = 0;
                            si.nMax = b.total.saturating_sub(1) as i32;
                            si.nPage = b.page as u32;
                            si.nPos = b.pos as i32;
                            SetScrollInfo(self.hwnd, bar, &si, 1);
                            ShowScrollBar(self.hwnd, bar, 1);
                        }
                        None => {
                            ShowScrollBar(self.hwnd, bar, 0);
                        }
                    }
                }
            }
        }
    }
}

/// macOS: the window library's handle is its NSWindow.
#[cfg(target_os = "macos")]
mod imp {
    use super::{Bar, Locks, MenuCommand, WinState};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject};
    use objc2::{class, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize};
    use std::cell::Cell;

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = Cell<bool>]
        struct CloseDelegate;

        impl CloseDelegate {
            #[unsafe(method(windowShouldClose:))]
            fn window_should_close(&self, _window: &AnyObject) -> Bool {
                self.ivars().set(true);
                Bool::NO
            }
        }
    );

    fn client_point(point: NSPoint, bounds: NSRect, flipped: bool) -> NSPoint {
        NSPoint::new(
            point.x - bounds.origin.x,
            if flipped { point.y - bounds.origin.y } else { bounds.origin.y + bounds.size.height - point.y },
        )
    }

    unsafe fn client_bounds(win: &AnyObject, view: *mut AnyObject) -> NSRect {
        let layout: NSRect = msg_send![win, contentLayoutRect];
        let nil: *mut AnyObject = std::ptr::null_mut();
        msg_send![view, convertRect: layout, fromView: nil]
    }

    pub(crate) unsafe fn window_to_client(win: &AnyObject, point: NSPoint) -> Option<NSPoint> {
        let view: *mut AnyObject = msg_send![win, contentView];
        if view.is_null() {
            return None;
        }
        let nil: *mut AnyObject = std::ptr::null_mut();
        let point: NSPoint = msg_send![view, convertPoint: point, fromView: nil];
        let bounds = client_bounds(win, view);
        let flipped: Bool = msg_send![view, isFlipped];
        Some(client_point(point, bounds, flipped.as_bool()))
    }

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
        fn CGDisplayBounds(display: u32) -> NSRect;
    }

    pub struct HostWin {
        win: *mut AnyObject,
        close_delegate: Retained<CloseDelegate>,
        /// NSScrollers on the content view (horizontal, vertical), created when first needed
        scrollers: [*mut AnyObject; 2],
        /// the bars as last shown and the scroller values set for them
        bars: [Option<Bar>; 2],
        values: [f64; 2],
    }

    impl HostWin {
        pub fn new(window: u64) -> Option<HostWin> {
            let win = window as *mut AnyObject;
            if win.is_null() {
                return None;
            }
            let delegate = CloseDelegate::alloc(MainThreadMarker::new()?).set_ivars(Cell::new(false));
            let close_delegate: Retained<CloseDelegate> = unsafe { msg_send![super(delegate), init] };
            unsafe {
                let _: () = msg_send![win, setDelegate: &*close_delegate];
            }
            Some(HostWin { win, close_delegate, scrollers: [std::ptr::null_mut(); 2], bars: [None; 2], values: [0.0; 2] })
        }
        pub fn take_close_request(&self) -> bool {
            self.close_delegate.ivars().replace(false)
        }
        /// MiniFB caches its size on live-resize end, which fullscreen transitions do not report.
        pub fn client_size(&self) -> Option<(usize, usize)> {
            unsafe {
                let view: *mut AnyObject = msg_send![self.win, contentView];
                if view.is_null() {
                    return None;
                }
                let bounds = client_bounds(&*self.win, view);
                let (w, h) = (bounds.size.width as usize, bounds.size.height as usize);
                // MiniFB's Metal view autoresizes with a wrapper that includes the title bar.
                let subviews: *const NSArray<AnyObject> = msg_send![view, subviews];
                if let Some(subviews) = subviews.as_ref() {
                    for child in subviews {
                        let is_renderer: Bool = msg_send![&*child, isKindOfClass: class!(MTKView)];
                        if is_renderer.as_bool() {
                            let frame: NSRect = msg_send![&*child, frame];
                            if frame != bounds {
                                let _: () = msg_send![&*child, setFrame: bounds];
                            }
                            break;
                        }
                    }
                }
                (w > 0 && h > 0).then_some((w, h))
            }
        }
        pub fn client_mouse_pos(&self) -> Option<(f32, f32)> {
            unsafe {
                let point: NSPoint = msg_send![self.win, mouseLocationOutsideOfEventStream];
                window_to_client(&*self.win, point).map(|p| (p.x as f32, p.y as f32))
            }
        }
        /// An always-visible (legacy style) NSScroller's width.
        pub fn bar_room(&self) -> Option<usize> {
            let w: f64 = unsafe { msg_send![class!(NSScroller), scrollerWidthForControlSize: 0usize, scrollerStyle: 0isize] };
            Some(w.round().max(1.0) as usize)
        }
        /// The positions the user dragged the scrollers' knobs to.
        pub fn scroll_requests(&mut self, h: Option<Bar>, v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            let mut out = [None, None];
            for (i, b) in [h, v].into_iter().enumerate() {
                let s = self.scrollers[i];
                let (Some(b), false) = (b, s.is_null()) else { continue };
                let value: f64 = unsafe { msg_send![s, doubleValue] };
                if (value - self.values[i]).abs() > 1e-9 {
                    self.values[i] = value;
                    out[i] = Some((value.clamp(0.0, 1.0) * b.max() as f64).round() as usize);
                }
            }
            (out[0], out[1])
        }
        /// Place, update or hide the scrollers along the content view's right and bottom edges.
        pub fn set_scroll_bars(&mut self, h: Option<Bar>, v: Option<Bar>) {
            let Some(room) = self.bar_room() else { return };
            let room = room as f64;
            unsafe {
                let view: *mut AnyObject = msg_send![self.win, contentView];
                if view.is_null() {
                    return;
                }
                let bounds = client_bounds(&*self.win, view);
                let flipped: Bool = msg_send![view, isFlipped];
                let (w, hgt) = (bounds.size.width, bounds.size.height);
                for (i, b) in [h, v].into_iter().enumerate() {
                    let vertical = i == 1;
                    let rect = if vertical {
                        let below = if h.is_some() { room } else { 0.0 };
                        let y = if flipped.as_bool() { 0.0 } else { below };
                        NSRect::new(NSPoint::new(w - room, y), NSSize::new(room, (hgt - below).max(1.0)))
                    } else {
                        let right = if v.is_some() { room } else { 0.0 };
                        let y = if flipped.as_bool() { hgt - room } else { 0.0 };
                        NSRect::new(NSPoint::new(0.0, y), NSSize::new((w - right).max(1.0), room))
                    };
                    let rect = NSRect::new(NSPoint::new(rect.origin.x + bounds.origin.x, rect.origin.y + bounds.origin.y), rect.size);
                    if self.scrollers[i].is_null() {
                        if b.is_none() {
                            continue;
                        }
                        let s: *mut AnyObject = msg_send![class!(NSScroller), alloc];
                        let s: *mut AnyObject = msg_send![s, initWithFrame: rect];
                        let _: () = msg_send![s, setScrollerStyle: 0isize];
                        let _: () = msg_send![view, addSubview: s];
                        self.scrollers[i] = s;
                    }
                    let s = self.scrollers[i];
                    let _: () = msg_send![s, setFrame: rect];
                    match b {
                        Some(b) => {
                            let value = if b.max() == 0 { 0.0 } else { b.pos as f64 / b.max() as f64 };
                            if self.bars[i] != Some(b) {
                                let _: () = msg_send![s, setKnobProportion: (b.page as f64 / b.total.max(1) as f64).min(1.0)];
                                let _: () = msg_send![s, setDoubleValue: value];
                                self.values[i] = value;
                            }
                            let _: () = msg_send![s, setEnabled: Bool::YES];
                            let _: () = msg_send![s, setHidden: Bool::NO];
                        }
                        None => {
                            let _: () = msg_send![s, setHidden: Bool::YES];
                        }
                    }
                    self.bars[i] = b;
                }
            }
        }
        /// Client point -> screen (Cocoa: bottom-left origin) -> CoreGraphics global
        /// coordinates (top-left of the main display).
        pub fn warp(&self, x: i32, y: i32) {
            unsafe {
                let view: *mut AnyObject = msg_send![self.win, contentView];
                if view.is_null() {
                    return;
                }
                let bounds = client_bounds(&*self.win, view);
                let flipped: Bool = msg_send![view, isFlipped];
                let y = if flipped.as_bool() { y as f64 } else { bounds.size.height - y as f64 };
                let local = NSRect::new(NSPoint::new(bounds.origin.x + x as f64, bounds.origin.y + y), Default::default());
                let nil: *mut AnyObject = std::ptr::null_mut();
                let window: NSRect = msg_send![view, convertRect: local, toView: nil];
                let screen: NSRect = msg_send![self.win, convertRectToScreen: window];
                let h = CGDisplayBounds(CGMainDisplayID()).size.height;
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
        /// The refresh rate of the screen the window is on (NSScreen maximumFramesPerSecond).
        pub fn refresh_rate(&self) -> Option<usize> {
            unsafe {
                let screen: *mut AnyObject = msg_send![self.win, screen];
                if screen.is_null() {
                    return None;
                }
                let selector = sel!(maximumFramesPerSecond);
                let supported: Bool = msg_send![screen, respondsToSelector: selector];
                if !supported.as_bool() {
                    return None;
                }
                let rate: isize = msg_send![screen, maximumFramesPerSecond];
                (rate > 0).then_some(rate as usize)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn window_mouse_uses_current_content_bounds() {
            let bounds = |h| NSRect::new(NSPoint::new(10.0, 20.0), NSSize::new(400.0, h));
            let p = NSPoint::new(110.0, 320.0);
            assert_eq!(client_point(p, bounds(400.0), false), NSPoint::new(100.0, 100.0));
            assert_eq!(client_point(p, bounds(600.0), false), NSPoint::new(100.0, 300.0));
            assert_eq!(client_point(p, bounds(400.0), false), NSPoint::new(100.0, 100.0));
            assert_eq!(client_point(p, bounds(400.0), true), NSPoint::new(100.0, 300.0));
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::{Bar, Locks, MenuCommand, WinState};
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
        pub fn refresh_rate(&self) -> Option<usize> {
            None
        }
        pub fn bar_room(&self) -> Option<usize> {
            None
        }
        pub fn scroll_requests(&mut self, _h: Option<Bar>, _v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            (None, None)
        }
        pub fn set_scroll_bars(&mut self, _h: Option<Bar>, _v: Option<Bar>) {}
    }
}

pub use imp::HostWin;
#[cfg(target_os = "macos")]
pub(crate) use imp::window_to_client;
