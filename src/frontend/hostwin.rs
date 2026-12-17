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

/// The cursor Pilot asked the display agent to use, or the maintenance-panel cursor that
/// temporarily replaces it (GVWMAIN's native Windows cursors).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PilotCursor {
    /// 16x16 pixels, MSB = leftmost pixel, with the shape's hot spot (learned by the mouse
    /// agent from Pilot's position compensation). `inverted` is the mono display's
    /// complemented background: the software fallback draws the ink white instead of black.
    Pattern { pattern: [u16; 16], inverted: bool, hot_x: u16, hot_y: u16 },
    /// GVWMAIN WRMP: the 32x32 white cursor bearing the decimal MP code, hot spot at its centre.
    MaintenancePanel(u16),
}

/// The visible part of the workspace needed to translate Mesa screen coordinates into host
/// window coordinates for GVWin 2.3's IME positioning.
#[derive(Clone, Copy, Default)]
pub struct ImeView {
    /// content pixels per Mesa pixel
    pub scale: i32,
    /// scroll position in scaled content pixels
    pub scroll_x: i32,
    pub scroll_y: i32,
    /// visible workspace rectangle in host window client pixels
    pub width: i32,
    pub height: i32,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn unpack_point(v: u32) -> (i32, i32) {
    (v as u16 as i16 as i32, (v >> 16) as u16 as i16 as i32)
}

/// COMPOSITIONFORM exactly as GVWin 2.3's IMECMD.DLL!ImeMoveConvertWin computes it before
/// calling IGNIME32!SetGVWinConvertRegion32. `position`, `area_origin` and `area_end` are
/// packed Mesa POINT longs. `font_width`/`font_ascent` are the window DC's tmAveCharWidth and
/// tmAscent, which IMECREATE caches in its globals. The original private scroll position is
/// represented here by the port's viewport. Returns `(style, [x, y, left, top, right, bottom])`.
#[cfg_attr(not(windows), allow(dead_code))]
fn ime_composition(position: u32, area_origin: u32, area_end: u32, view: ImeView, font_width: i32, font_ascent: i32) -> (u32, [i32; 6]) {
    let scale = view.scale.max(1);
    let (px, py) = unpack_point(position);
    // IMECMD rejects a non-positive caret position and falls back to CFS_DEFAULT.
    if px <= 0 || py <= 0 {
        return (0, [0; 6]);
    }
    let (px, py) = (px * scale - view.scroll_x, py * scale - view.scroll_y);
    let (x, y) = (px + font_width, py - font_ascent + 3);
    // Win16 PtInRect on the client rectangle (left/top are zero), strictly inside right/bottom.
    if x < 0 || x >= view.width || y < 0 || y >= view.height {
        return (0, [0; 6]);
    }

    let (ox, oy) = unpack_point(area_origin);
    let (ex, ey) = unpack_point(area_end);
    let left = (ox * scale - view.scroll_x).max(0);
    let top = (oy * scale - view.scroll_y - font_ascent).max(0);
    let right = (ex * scale - view.scroll_x - 10).min(view.width).max(0);
    let bottom = (ey * scale - view.scroll_y - 10).min(view.height).max(0);

    // IMECMD accepts the rectangle only when the adjusted caret, plus roughly half an
    // average character, fits inside it. Otherwise everything is zeroed and CFS_DEFAULT results.
    if y + font_ascent > bottom || y < top || x < left || x + font_width / 2 > right {
        return (0, [0; 6]);
    }
    (1, [x, y, left, top, right, bottom]) // CFS_RECT
}

/// GVWin 2.3 ESC 0214, IMECMD.DLL!ImeMoveConvertWin -> IGNIME32!SetGVWinConvertRegion32.
/// The original returns success when an input context exists; it ignores ImmSetCompositionWindow's
/// own return value.
#[cfg(windows)]
pub fn ime_move_convert_window(window: u64, position: u32, area_origin: u32, area_extent: u32, view: ImeView) -> bool {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetTextMetricsW, ReleaseDC, TEXTMETRICW};
    use windows_sys::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext, ImmSetCompositionWindow, COMPOSITIONFORM};

    let hwnd = window as windows_sys::Win32::Foundation::HWND;
    if hwnd.is_null() {
        return false;
    }
    let area_end = area_origin.wrapping_add(area_extent);
    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.is_null() {
            return false;
        }
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(hdc, &mut tm);
        ReleaseDC(hwnd, hdc);
        if ok == 0 {
            return false;
        }
        let (style, [x, y, left, top, right, bottom]) = ime_composition(
            position,
            area_origin,
            area_end,
            view,
            tm.tmAveCharWidth,
            tm.tmAscent,
        );
        let himc = ImmGetContext(hwnd);
        if himc.is_null() {
            return false;
        }
        let form = COMPOSITIONFORM {
            dwStyle: style,
            ptCurrentPos: POINT { x, y },
            rcArea: RECT { left, top, right, bottom },
        };
        ImmSetCompositionWindow(himc, &form);
        ImmReleaseContext(hwnd, himc);
    }
    true
}

#[cfg(not(windows))]
pub fn ime_move_convert_window(_window: u64, _position: u32, _area_origin: u32, _area_extent: u32, _view: ImeView) -> bool {
    // No host IMM integration exists here; as in GVWMAIN when that integration is inactive,
    // the positioning request is a successful no-op.
    true
}

#[cfg(test)]
mod ime_composition_tests {
    use super::{ime_composition, ImeView};

    fn view() -> ImeView {
        ImeView { scale: 1, scroll_x: 0, scroll_y: 0, width: 640, height: 480 }
    }

    #[test]
    fn gvwin_ime_form_clips_and_offsets_like_imecmd() {
        let position = 100 | 200 << 16;
        let origin = 50 | 150 << 16;
        let end = 300 | 250 << 16;
        assert_eq!(
            ime_composition(position, origin, end, view(), 8, 12),
            (1, [108, 191, 50, 138, 290, 240])
        );
    }

    #[test]
    fn gvwin_ime_form_uses_default_when_cannot_position() {
        assert_eq!(ime_composition(0, 0, 0, view(), 8, 12), (0, [0; 6]));
        let position = 100 | 200 << 16;
        let origin = 50 | 150 << 16;
        let end = 300 | 250 << 16;
        let mut outside = view();
        outside.scroll_x = 500;
        assert_eq!(ime_composition(position, origin, end, outside, 8, 12), (0, [0; 6]));
    }
}

#[cfg(unix)]
struct CursorImage {
    width: u32,
    height: u32,
    hot_x: u32,
    hot_y: u32,
    rgba: Vec<u8>,
}

#[cfg(unix)]
fn cursor_image(cursor: PilotCursor) -> CursorImage {
    match cursor {
        PilotCursor::Pattern { pattern, inverted, hot_x, hot_y } => {
            let ink = if inverted { 255 } else { 0 };
            let mut rgba = Vec::with_capacity(16 * 16 * 4);
            for bits in pattern {
                for col in 0..16 {
                    let on = (bits >> (15 - col)) & 1 != 0;
                    rgba.extend([ink, ink, ink, if on { 255 } else { 0 }]);
                }
            }
            CursorImage { width: 16, height: 16, hot_x: hot_x as u32, hot_y: hot_y as u32, rgba }
        }
        PilotCursor::MaintenancePanel(mp) => {
            // transparent background, the digits centred in the 32x32 square (glyphs are 15 rows)
            let mut rgba = vec![0; 32 * 32 * 4];
            let text = format!("{:04}", mp % 10000);
            for (i, ch) in text.bytes().enumerate() {
                let glyph = &crate::frontend::display::MP_DIGITS[(ch - b'0') as usize];
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..8 {
                        if bits >> (7 - col) & 1 == 0 {
                            continue;
                        }
                        let (x, y) = (i * 8 + col, 8 + row);
                        if x < 32 && y < 32 {
                            let p = (y * 32 + x) * 4;
                            rgba[p..p + 4].copy_from_slice(&[0, 0, 0, 255]);
                        }
                    }
                }
            }
            CursorImage { width: 32, height: 32, hot_x: 16, hot_y: 16, rgba }
        }
    }
}

#[cfg(all(test, unix))]
mod cursor_image_tests {
    use super::*;

    #[test]
    fn pilot_cursor_is_transparent_except_ink() {
        let mut pattern = [0; 16];
        pattern[0] = 0x8001;
        let image = cursor_image(PilotCursor::Pattern { pattern, inverted: false, hot_x: 0, hot_y: 0 });
        assert_eq!((image.width, image.height, image.hot_x, image.hot_y), (16, 16, 0, 0));
        assert_eq!(&image.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&image.rgba[4..8], &[0, 0, 0, 0]);
        assert_eq!(&image.rgba[15 * 4..16 * 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn mp_cursor_is_transparent_with_black_digits_centred() {
        let image = cursor_image(PilotCursor::MaintenancePanel(8000));
        assert_eq!((image.width, image.height, image.hot_x, image.hot_y), (32, 32, 16, 16));
        // transparent background: the corners are fully transparent
        assert_eq!(&image.rgba[0..4], &[0, 0, 0, 0]);
        // digits are opaque black, vertically centred: nothing in the first rows
        assert!(image.rgba[..8 * 32 * 4].chunks_exact(4).all(|p| p[3] == 0));
        assert!(image.rgba.chunks_exact(4).any(|p| p == [0, 0, 0, 255]));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{cursor_image, Bar, Locks, MenuCommand, PilotCursor, WinState};
    use std::ffi::CString;
    use std::os::raw::{c_long, c_uint};
    use x11_dl::{xcursor, xlib};

    pub struct HostWin {
        x: xlib::Xlib,
        xcursor: Option<xcursor::Xcursor>,
        dpy: *mut xlib::Display,
        window: xlib::Window,
        pilot_cursor: Option<(PilotCursor, xlib::Cursor)>,
    }

    impl HostWin {
        pub fn new(window: u64) -> Option<HostWin> {
            let x = xlib::Xlib::open().ok()?;
            let dpy = unsafe { (x.XOpenDisplay)(std::ptr::null()) };
            if dpy.is_null() || window == 0 {
                return None;
            }
            let xcursor = xcursor::Xcursor::open().ok();
            Some(HostWin { x, xcursor, dpy, window, pilot_cursor: None })
        }

        fn make_cursor(&self, key: PilotCursor) -> Option<xlib::Cursor> {
            let xcursor = self.xcursor.as_ref()?;
            let image = cursor_image(key);
            unsafe {
                let xi = (xcursor.XcursorImageCreate)(image.width as i32, image.height as i32);
                if xi.is_null() {
                    return None;
                }
                (*xi).xhot = image.hot_x;
                (*xi).yhot = image.hot_y;
                let pixels: Vec<u32> = image
                    .rgba
                    .chunks_exact(4)
                    .map(|p| ((p[3] as u32) << 24) | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
                    .collect();
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), (*xi).pixels, pixels.len());
                let cursor = (xcursor.XcursorImageLoadCursor)(self.dpy, xi);
                (xcursor.XcursorImageDestroy)(xi);
                (cursor != 0).then_some(cursor)
            }
        }

        /// Use a native X cursor for Pilot's cursor. MiniFB does not expose custom cursors,
        /// so unsupported failure leaves the software-drawn fallback in place.
        pub fn set_pilot_cursor(&mut self, key: PilotCursor) -> bool {
            if self.xcursor.is_none() {
                return false;
            }
            let cursor = match self.pilot_cursor {
                Some((k, cursor)) if k == key => Some(cursor),
                _ => match self.make_cursor(key) {
                    Some(cursor) => Some(cursor),
                    None => {
                        self.clear_pilot_cursor();
                        return false;
                    }
                },
            };
            let Some(cursor) = cursor else { return false };
            unsafe {
                (self.x.XDefineCursor)(self.dpy, self.window, cursor);
                (self.x.XFlush)(self.dpy);
            }
            if let Some((_, old)) = self.pilot_cursor.replace((key, cursor)) {
                if old != cursor {
                    unsafe {
                        (self.x.XFreeCursor)(self.dpy, old);
                    }
                }
            }
            true
        }

        pub fn clear_pilot_cursor(&mut self) {
            let Some((_, cursor)) = self.pilot_cursor.take() else { return };
            unsafe {
                if let Some(xcursor) = self.xcursor.as_ref() {
                    let name = CString::new("arrow").unwrap();
                    let arrow = (xcursor.XcursorLibraryLoadCursor)(self.dpy, name.as_ptr());
                    if arrow != 0 {
                        (self.x.XDefineCursor)(self.dpy, self.window, arrow);
                        (self.x.XFreeCursor)(self.dpy, arrow);
                    }
                }
                (self.x.XFreeCursor)(self.dpy, cursor);
                (self.x.XFlush)(self.dpy);
            }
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
    use super::{Bar, Locks, MenuCommand, PilotCursor, WinState};
    use crate::hostsvc::window::{TERMINATE_CAPTION, TERMINATE_TEXT};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::Controls::{SetScrollInfo, ShowScrollBar};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const ID_TERMINATE: usize = 0xe000;
    const ID_HELP: usize = 0xe001;
    static OLD_PROC: Mutex<isize> = Mutex::new(0);
    static COMMANDS: Mutex<Vec<MenuCommand>> = Mutex::new(Vec::new());
    /// WM_HSCROLL / WM_VSCROLL: (vertical, request code, thumb position)
    static SCROLLS: Mutex<Vec<(bool, u32, i32)>> = Mutex::new(Vec::new());
    /// Active native Pilot cursor as an HCURSOR cast to usize (raw pointers are not Send).
    static PILOT_CURSOR: Mutex<(usize, bool)> = Mutex::new((0, false));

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
            WM_SETCURSOR if (lp as u32 & 0xffff) == HTCLIENT as u32 => {
                let (cursor, active) = *PILOT_CURSOR.lock().unwrap();
                if active && cursor != 0 {
                    SetCursor(cursor as HCURSOR);
                    return 1;
                }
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
        pilot_cursor: Option<(PilotCursor, HCURSOR)>,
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
            Some(HostWin { hwnd, normal: None, bars: (None, None), pilot_cursor: None })
        }

        fn mask_word(out: &mut Vec<u8>, bits: u16) {
            out.push((bits >> 8) as u8);
            out.push(bits as u8);
        }

        /// GVWMAIN's own mechanism: monochrome AND/XOR cursor masks, top-down. A set Pilot
        /// bit is opaque black; with a complemented background it is opaque white instead.
        fn make_cursor(&self, key: PilotCursor) -> Option<HCURSOR> {
            let (width, height, hot_x, hot_y, and, xor) = match key {
                PilotCursor::Pattern { pattern, inverted, hot_x, hot_y } => {
                    let (mut and, mut xor) = (Vec::new(), Vec::new());
                    for bits in pattern {
                        Self::mask_word(&mut and, !bits);
                        Self::mask_word(&mut xor, if inverted { bits } else { 0 });
                    }
                    (16, 16, hot_x as i32, hot_y as i32, and, xor)
                }
                PilotCursor::MaintenancePanel(mp) => {
                    // transparent background (AND 1) with black digits (AND 0, XOR 0),
                    // centred vertically in the 32x32 square (glyphs are 15 rows)
                    let (mut and, mut xor) = (Vec::new(), Vec::new());
                    let text = format!("{:04}", mp % 10000);
                    for y in 0..32 {
                        let (mut a0, mut a1) = (0xffffu16, 0xffffu16);
                        if (8..23).contains(&y) {
                            for (i, ch) in text.bytes().enumerate() {
                                let glyph = crate::frontend::display::MP_DIGITS[(ch - b'0') as usize][y - 8];
                                for col in 0..8 {
                                    if glyph >> (7 - col) & 1 == 0 {
                                        continue;
                                    }
                                    let x = i * 8 + col;
                                    if x < 16 {
                                        a0 &= !(1 << (15 - x));
                                    } else {
                                        a1 &= !(1 << (31 - x));
                                    }
                                }
                            }
                        }
                        Self::mask_word(&mut and, a0);
                        Self::mask_word(&mut and, a1);
                        Self::mask_word(&mut xor, 0);
                        Self::mask_word(&mut xor, 0);
                    }
                    (32, 32, 16, 16, and, xor)
                }
            };
            unsafe {
                let instance = GetWindowLongPtrW(self.hwnd, GWLP_HINSTANCE) as HINSTANCE;
                let cursor = CreateCursor(instance, hot_x, hot_y, width, height, and.as_ptr() as *const std::ffi::c_void, xor.as_ptr() as *const std::ffi::c_void);
                (!cursor.is_null()).then_some(cursor)
            }
        }

        /// Use a native Windows cursor for Pilot's cursor, as GVWMAIN did.
        pub fn set_pilot_cursor(&mut self, key: PilotCursor) -> bool {
            if self.pilot_cursor.is_none_or(|(k, _)| k != key) {
                let Some(cursor) = self.make_cursor(key) else {
                    self.clear_pilot_cursor();
                    return false;
                };
                let old = self.pilot_cursor.replace((key, cursor)).map(|(_, old)| old);
                *PILOT_CURSOR.lock().unwrap() = (cursor as usize, true);
                unsafe {
                    SetCursor(cursor);
                    if let Some(old) = old {
                        DestroyCursor(old);
                    }
                }
            } else {
                let Some((_, cursor)) = self.pilot_cursor else { return false };
                *PILOT_CURSOR.lock().unwrap() = (cursor as usize, true);
                unsafe {
                    SetCursor(cursor);
                }
            }
            true
        }

        pub fn clear_pilot_cursor(&mut self) {
            *PILOT_CURSOR.lock().unwrap() = (0, false);
            if let Some((_, cursor)) = self.pilot_cursor.take() {
                unsafe {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
                    DestroyCursor(cursor);
                }
            }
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
    use super::{cursor_image, Bar, Locks, MenuCommand, PilotCursor, WinState};
    use objc2::ffi::class_addMethod;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObject, Sel};
    use objc2::{class, define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSBitmapImageRep, NSCursor, NSDeviceRGBColorSpace, NSEvent, NSImage};
    use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize};
    use std::cell::Cell;
    use std::sync::Mutex;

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

    /// NSScroller actions since the last poll: (vertical, hit part, value).
    static SCROLLS: Mutex<Vec<(bool, usize, f64)>> = Mutex::new(Vec::new());

    extern "C-unwind" fn scroller_action(_this: &AnyObject, _cmd: Sel, sender: &AnyObject) {
        unsafe {
            let frame: NSRect = msg_send![sender, frame];
            let part: usize = msg_send![sender, hitPart];
            let value: f64 = msg_send![sender, doubleValue];
            SCROLLS.lock().unwrap().push((frame.size.height > frame.size.width, part, value));
        }
    }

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
        scroller_frames: [Option<NSRect>; 2],
        pilot_cursor: Option<(PilotCursor, Retained<NSCursor>)>,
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
                let cls: *const AnyClass = msg_send![win, class];
                let types = std::ffi::CString::new("v@:@").unwrap();
                class_addMethod(
                    cls as *mut _,
                    sel!(gvwinScroller:),
                    std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject), Imp>(scroller_action),
                    types.as_ptr(),
                );
                let _: () = msg_send![win, setDelegate: &*close_delegate];
            }
            Some(HostWin {
                win,
                close_delegate,
                scrollers: [std::ptr::null_mut(); 2],
                bars: [None; 2],
                values: [0.0; 2],
                scroller_frames: [None; 2],
                pilot_cursor: None,
            })
        }

        fn make_cursor(key: PilotCursor) -> Option<Retained<NSCursor>> {
            let image = cursor_image(key);
            let bitmap = unsafe {
                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(),
                    std::ptr::null_mut(),
                    image.width as isize,
                    image.height as isize,
                    8,
                    4,
                    true,
                    false,
                    NSDeviceRGBColorSpace,
                    image.width as isize * 4,
                    32,
                )?
            };
            unsafe {
                let data = std::slice::from_raw_parts_mut(bitmap.bitmapData(), image.rgba.len());
                data.copy_from_slice(&image.rgba);
                let nsimage = NSImage::initWithSize(NSImage::alloc(), NSSize::new(image.width as f64, image.height as f64));
                nsimage.addRepresentation(&bitmap);
                Some(NSCursor::initWithImage_hotSpot(
                    NSCursor::alloc(),
                    &nsimage,
                    NSPoint::new(image.hot_x as f64, image.hot_y as f64),
                ))
            }
        }

        /// Use a native NSCursor for Pilot's cursor, leaving software drawing as the fallback
        /// if cursor construction fails. The cursor is re-applied on every call: macOS resets
        /// the current cursor on mouse moves and MiniFB installs its own when the visibility
        /// changes, so caching "applied" randomly reverts to the host arrow until the shape
        /// happens to change.
        pub fn set_pilot_cursor(&mut self, key: PilotCursor) -> bool {
            if self.pilot_cursor.as_ref().is_none_or(|(k, _)| *k != key) {
                let Some(cursor) = Self::make_cursor(key) else {
                    self.clear_pilot_cursor();
                    return false;
                };
                self.pilot_cursor = Some((key, cursor));
            }
            let Some((_, cursor)) = &self.pilot_cursor else { return false };
            cursor.set();
            true
        }

        pub fn clear_pilot_cursor(&mut self) {
            if self.pilot_cursor.take().is_some() {
                NSCursor::arrowCursor().set();
            }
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
        /// Currently pressed mouse buttons as AppKit bit indices (0 left, 1 right, 2 middle).
        pub fn pressed_mouse_buttons(&self) -> usize {
            NSEvent::pressedMouseButtons() as usize
        }
        /// An always-visible (legacy style) NSScroller's width.
        pub fn bar_room(&self) -> Option<usize> {
            let w: f64 = unsafe { msg_send![class!(NSScroller), scrollerWidthForControlSize: 0usize, scrollerStyle: 0isize] };
            Some(w.round().max(1.0) as usize)
        }
        /// The positions the user asked for with the scrollers: arrows a line (32 pixels),
        /// the track a page, the knob where it is dragged.
        pub fn scroll_requests(&mut self, h: Option<Bar>, v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            let mut out = [None, None];
            let mut acted = [false, false];
            for (vertical, part, value) in std::mem::take(&mut *SCROLLS.lock().unwrap()) {
                let (Some(b), slot) = (if vertical { v } else { h }, if vertical { &mut out[1] } else { &mut out[0] }) else { continue };
                let cur = slot.unwrap_or(b.pos) as i64;
                let (line, page, max) = (32i64, b.page.max(1) as i64, b.max() as i64);
                let to = match part {
                    1 => cur - page,  // NSScrollerDecrementPage
                    2 | 6 => (value.clamp(0.0, 1.0) * max as f64).round() as i64, // knob/slot
                    3 => cur + page,  // NSScrollerIncrementPage
                    4 => cur - line,  // NSScrollerDecrementLine
                    5 => cur + line,  // NSScrollerIncrementLine
                    _ => continue,
                };
                *slot = Some(to.clamp(0, max) as usize);
                acted[vertical as usize] = true;
            }
            for (i, b) in [h, v].into_iter().enumerate() {
                let s = self.scrollers[i];
                let (Some(b), false) = (b, s.is_null()) else { continue };
                let value: f64 = unsafe { msg_send![s, doubleValue] };
                if !acted[i] && (value - self.values[i]).abs() > 1e-9 {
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
                        let _: () = msg_send![s, setContinuous: Bool::YES];
                        let _: () = msg_send![s, setTarget: self.win];
                        let _: () = msg_send![s, setAction: sel!(gvwinScroller:)];
                        let _: () = msg_send![view, addSubview: s];
                        self.scrollers[i] = s;
                        self.scroller_frames[i] = Some(rect);
                    }
                    let s = self.scrollers[i];
                    if self.scroller_frames[i] != Some(rect) {
                        let _: () = msg_send![s, setFrame: rect];
                        self.scroller_frames[i] = Some(rect);
                    }
                    let was = self.bars[i];
                    match b {
                        Some(b) => {
                            let value = if b.max() == 0 { 0.0 } else { b.pos as f64 / b.max() as f64 };
                            if was != Some(b) {
                                let _: () = msg_send![s, setKnobProportion: (b.page as f64 / b.total.max(1) as f64).min(1.0)];
                                let _: () = msg_send![s, setDoubleValue: value];
                                self.values[i] = value;
                            }
                            if was.is_none() {
                                let _: () = msg_send![s, setEnabled: Bool::YES];
                                let _: () = msg_send![s, setHidden: Bool::NO];
                            }
                        }
                        None => {
                            if was.is_some() {
                                let _: () = msg_send![s, setHidden: Bool::YES];
                            }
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
        pub fn bar_room(&self) -> Option<usize> {
            None
        }
        pub fn scroll_requests(&mut self, _h: Option<Bar>, _v: Option<Bar>) -> (Option<usize>, Option<usize>) {
            (None, None)
        }
        pub fn set_scroll_bars(&mut self, _h: Option<Bar>, _v: Option<Bar>) {}
        pub fn set_pilot_cursor(&mut self, _cursor: super::PilotCursor) -> bool {
            false
        }
        pub fn clear_pilot_cursor(&mut self) {}
    }
}

pub use imp::HostWin;
#[cfg(target_os = "macos")]
pub(crate) use imp::window_to_client;
