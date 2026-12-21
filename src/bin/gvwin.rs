//! GlobalView for Windows: the emulator front end (window, input, display, printing).
//!
//! The window plays the role of GVWMAIN.EXE's main window: the workspace bitmap is shown at
//! its native size (any size, not limited to 1280x1024), the mouse and keyboard feed the Guam
//! keyboard/mouse agents through KEYBD.DAT, and the Pilot cursor is drawn at the host pointer.
// a GUI program on Windows (no console window of its own); attach_console() gives a command
// line that started it the output
#![cfg_attr(windows, windows_subsystem = "windows")]
use gvwin::frontend::config::Config;
use gvwin::frontend::display::{self, DisplayKind};
use gvwin::frontend::hostprint::{self, PrintMode};
use gvwin::frontend::keyboard::{pc_key, KeyTable, PcKey};
use gvwin::frontend::png;
use gvwin::helpview::{font_dirs, viewer::{Panel, Viewer}, Canvas, FontSet, Style};
use gvwin::hostsvc::{self, help::{HelpRequest, HelpService}, window::{self, WinAction, WinCtl, WindowService}};
use mesa::agents::{idx, io_region_pages, AgentConfig, DisplayAgent, GuamAgents, Host, StreamService};
use mesa::boot::BootDevice;
use mesa::mem::Memory;
use mesa::{snapshot, Ex, Machine, StopReason};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    mp: u16,
    printer: Vec<u8>,
    /// completed print jobs (PCL), handed to the host printing path by the main loop
    jobs: Vec<Vec<u8>>,
    /// window control service state (WNDCTRL)
    win: Rc<RefCell<WinCtl>>,
    /// drag-and-drop service state (DRAGDROP)
    drag: Rc<RefCell<hostsvc::dragdrop::DragCtl>>,
    /// GV Admin: the boot file BOOTSTR serves (NSINSTLR.DAT) and the script fed to the TTY
    boot_file: Option<Vec<u8>>,
    admin: Option<hostsvc::admin::ScriptFeeder>,
    /// Pilot moved the mouse: warp the host pointer there (GVWMAIN SetCursorPos)
    warp: Option<(i16, i16)>,
    /// the beep agent's latest frequency (0 = silence)
    beep: Option<u16>,
    /// host window handle once the interactive front end has created it (0 headless/unknown)
    window_handle: u64,
    /// latest visible workspace rectangle/scroll position for IME positioning
    ime_view: gvwin::frontend::hostwin::ImeView,
    help: Option<Viewer>,
    /// the About box GlobalView asked for (Help menu > About GV Win)
    about: Option<gvwin::helpview::about::About>,
}

/// GV Admin task: boot the NS Installer from the boot stream and feed it the task's script
/// (GVADMIN.INI defaults; a GVADMIN.INI in the GVWin directory may name other scripts).
fn admin_setup(cfg: &Config, shared: &Rc<RefCell<Shared>>, task: &str) -> Result<&'static str, String> {
    let Some(&(_, section, key, default, what)) = hostsvc::admin::TASKS.iter().find(|t| t.0.eq_ignore_ascii_case(task)) else {
        let names: Vec<&str> = hostsvc::admin::TASKS.iter().map(|t| t.0).collect();
        return Err(format!("unknown admin task {task} (one of: {})", names.join(", ")));
    };
    let ini = gvwin::frontend::ini::Ini::load(&cfg.gvwin_dir.join("GVADMIN.INI")).unwrap_or_default();
    let script_name = ini.get(section, key).unwrap_or(default).to_string();
    let path = find_file(&cfg.gvwin_dir, &script_name).ok_or_else(|| format!("{script_name}: not found in {}", cfg.gvwin_dir.display()))?;
    let script = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let boot = find_file(&cfg.gvwin_dir, "NSINSTLR.DAT").ok_or("NSINSTLR.DAT (the NS Installer boot file) not found")?;
    let mut sh = shared.borrow_mut();
    sh.boot_file = Some(std::fs::read(&boot).map_err(|e| format!("{}: {e}", boot.display()))?);
    sh.admin = Some(hostsvc::admin::ScriptFeeder::new(&script));
    eprintln!("GV Admin: {what} ({script_name})");
    Ok(what)
}

/// The end of a GV Admin task run without a window: report and stop.
fn admin_report(shared: &Rc<RefCell<Shared>>, outcome: hostsvc::admin::Outcome) -> Result<(), String> {
    let text = shared.borrow().admin.as_ref().map(|f| f.text.clone()).unwrap_or_default();
    shared.borrow_mut().admin = None;
    match outcome {
        hostsvc::admin::Outcome::Done => {
            if !text.trim().is_empty() {
                eprintln!("{}", text.trim());
            }
            eprintln!("Task Complete.  You may now reboot GlobalView.");
            Ok(())
        }
        hostsvc::admin::Outcome::Error(e) => Err(format!("GV Admin: {e}")),
        hostsvc::admin::Outcome::Running => Ok(()),
    }
}

/// A file in `dir`, any letter case.
fn find_file(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(name)).unwrap_or(false)
    })
}

/// GV Admin: tell the TTY agent when the script has a line ready (TTDMoreDataIsAvailable);
/// the outcome once the Installer has finished.
fn admin_tick(m: &mut Machine, shared: &Rc<RefCell<Shared>>) -> Option<hostsvc::admin::Outcome> {
    let (ready, outcome) = {
        let mut sh = shared.borrow_mut();
        let f = sh.admin.as_mut()?;
        (f.take_ready(), f.outcome.clone())
    };
    if ready {
        let mut tty = std::mem::take(&mut agents(m).tty);
        tty.input_ready(m);
        agents(m).tty = tty;
    }
    if outcome != hostsvc::admin::Outcome::Running {
        return Some(outcome);
    }
    None
}

/// Host files dropped on the window (WM_DROPFILES): GlobalView gets them on a stream to server
/// 0x68 (DRAGDROP), as DOS paths of the mapped drives.
fn drop_files(m: &mut Machine, shared: &Rc<RefCell<Shared>>, drives: &hostsvc::dospath::Drives, x: i16, y: i16, files: &[std::path::PathBuf]) {
    let names: Vec<String> = files.iter().filter_map(|f| drives.dos(f)).collect();
    let ctl = shared.borrow().drag.clone();
    let r = ctl.borrow_mut().drop_files(x, y, &names);
    if let Err(e) = r {
        eprintln!("drop: {e}");
    }
    while let Some(s) = hostsvc::dragdrop::DragDropService::take_drop(&ctl) {
        agents(m).stream.create(hostsvc::dragdrop::DROP_SERVER, Box::new(s));
    }
}

/// A mouse button changed: a drag GlobalView started (DRAGDROP cmd 6) ends here. Outside the
/// window GlobalView puts the icons into the drop directory (DRAGDROP's DefaultPath); with
/// none, it gets Escape (WM_KEYDOWN/UP VK_ESCAPE).
fn end_drag(m: &mut Machine, keys: &KeyTable, shared: &Rc<RefCell<Shared>>, inside: bool) {
    let ctl = shared.borrow().drag.clone();
    let escape = ctl.borrow_mut().drag_ended(inside);
    if escape {
        let esc = PcKey { vk: 0x1b, scan: 1, extended: false };
        push_key(m, keys, esc, true);
        push_key(m, keys, esc, false);
    }
}

/// The user closed the window: GlobalView decides (Logoff option sheet), like GVWin's
/// WNDCTRL; without a connection to Pilot a notification stream to server 0x6a is opened.
fn request_close(m: &mut Machine, shared: &Rc<RefCell<Shared>>) {
    let ctl = shared.borrow().win.clone();
    ctl.borrow_mut().close_request();
    open_notifications(m, shared);
}

/// Window notifications go to Pilot on streams the PC side creates (server 0x6a).
fn open_notifications(m: &mut Machine, shared: &Rc<RefCell<Shared>>) {
    let ctl = shared.borrow().win.clone();
    while let Some(s) = WinCtl::take_notification(&ctl) {
        agents(m).stream.create(window::NOTIFY_SERVER, Box::new(s));
    }
}

struct FrontHost(Rc<RefCell<Shared>>, HelpConfig, hostsvc::dospath::Drives, InstallConfig, hostsvc::keep::Keep);

/// The install agent's default directory (INSTALAG `/p=`; GVWin's Add Package path) and the
/// one file it has open for all connections.
struct InstallConfig {
    dir: String,
    file: hostsvc::install::Shared,
}

#[derive(Clone)]
struct HelpConfig {
    help_file: std::path::PathBuf,
    sysmsg_file: std::path::PathBuf,
    tutorial: String,
    headless: bool,
    /// the GVWin directory (the document filters are there)
    gvwin_dir: std::path::PathBuf,
    /// what the About box shows
    about: gvwin::helpview::about::AboutInfo,
}

fn run_help(shared: &RefCell<Shared>, req: HelpRequest, cfg: &HelpConfig) -> bool {
    eprintln!("help: {req:?}");
    let headless = cfg.headless;
    let (path, context) = match req {
        HelpRequest::Index(path) => (path, None),
        HelpRequest::Context(path, ctx) => (path, Some(ctx)),
        // GVWHELP's "GuamAboutBox" dialog: this port's About box
        HelpRequest::About(_) => {
            if headless {
                return false;
            }
            return match gvwin::helpview::about::About::open(&cfg.about, &cfg.gvwin_dir) {
                Ok(a) => {
                    shared.borrow_mut().about = Some(a);
                    true
                }
                Err(e) => {
                    eprintln!("gvwin about: {e}");
                    false
                }
            };
        }
        HelpRequest::Tutorial(line) => {
            let mut parts = line.split_whitespace();
            let Some(prog) = parts.next() else { return false };
            return std::process::Command::new(prog).args(parts).spawn().is_ok();
        }
    };
    if headless {
        return false;
    }
    match Viewer::open(&path, context) {
        Ok(viewer) => {
            shared.borrow_mut().help = Some(viewer);
            true
        }
        Err(e) => {
            eprintln!("gvwin help: {e}");
            false
        }
    }
}

fn help_service(shared: Rc<RefCell<Shared>>, cfg: &HelpConfig) -> HelpService {
    let c = cfg.clone();
    HelpService::new(
        cfg.help_file.clone(),
        cfg.sysmsg_file.clone(),
        cfg.tutorial.clone(),
        Box::new(move |req| run_help(&shared, req, &c)),
    )
}

#[cfg(test)]
#[test]
fn missing_help_file_does_not_open_a_pane() {
    let shared = Rc::new(RefCell::new(Shared::default()));
    let mut service = help_service(shared.clone(), &HelpConfig {
        help_file: "nonexistent-test-file.hlp".into(),
        sysmsg_file: Default::default(),
        tutorial: String::new(),
        headless: false,
        gvwin_dir: Default::default(),
        about: Default::default(),
    });
    let request: Vec<u8> = [4u32, 12, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    let response: Vec<u8> = [5u32, 12, 1].into_iter().flat_map(u32::to_le_bytes).collect();
    assert_eq!(service.receive(&request, None), vec![response]);
    assert!(shared.borrow().help.is_none());
}

impl Host for FrontHost {
    fn stream_service(&mut self, server: u32) -> Option<Box<dyn StreamService>> {
        match server {
            hostsvc::server::CUTPASTE => Some(Box::new(hostsvc::cutpaste::CutPasteService::new(Box::new(hostsvc::cutpaste::HostClipboard)))),
            hostsvc::server::PCFILE => Some(Box::new(hostsvc::pcfile::PcFileService::new(self.2.clone(), self.4.clone()))),
            hostsvc::server::LAUNCHER => Some(Box::new(hostsvc::launcher::LauncherService::new(self.2.clone()))),
            hostsvc::server::WINDOW => Some(Box::new(WindowService::new(self.0.borrow().win.clone()))),
            hostsvc::dragdrop::SERVER => Some(Box::new(hostsvc::dragdrop::DragDropService::new(self.0.borrow().drag.clone()))),
            hostsvc::server::INSTALL => Some(Box::new(hostsvc::install::InstallService::new(self.2.clone(), &self.3.dir, self.3.file.clone()))),
            hostsvc::admin::BOOT_SERVER => self.0.borrow_mut().boot_file.take().map(|f| Box::new(hostsvc::admin::BootStream::new(f)) as Box<dyn StreamService>),
            hostsvc::dba::SERVER => Some(Box::new(hostsvc::dba::Dba::default())),
            hostsvc::mslink::SERVER => Some(Box::new(hostsvc::mslink::MsLink::new(self.1.gvwin_dir.clone()))),
            hostsvc::server::HELP => Some(Box::new(help_service(self.0.clone(), &self.1))),
            _ => None,
        }
    }
    fn ime_move_convert_window(&mut self, position: u32, area_origin: u32, area_extent: u32) -> bool {
        let (window, view) = {
            let sh = self.0.borrow();
            (sh.window_handle, sh.ime_view)
        };
        gvwin::frontend::hostwin::ime_move_convert_window(window, position, area_origin, area_extent, view)
    }
    fn maintenance_panel(&mut self, code: u16) {
        self.0.borrow_mut().mp = code;
    }
    fn warp_mouse(&mut self, x: i16, y: i16) {
        self.0.borrow_mut().warp = Some((x, y));
    }
    fn beep(&mut self, freq: u16) {
        self.0.borrow_mut().beep = Some(freq);
    }
    fn tty_transmit(&mut self, byte: u8) {
        if let Some(f) = self.0.borrow_mut().admin.as_mut() {
            f.transmit(byte);
        }
    }
    fn tty_receive(&mut self) -> (u8, bool) {
        match self.0.borrow_mut().admin.as_mut() {
            Some(f) => f.receive(),
            None => (0, false),
        }
    }
    fn print_open(&mut self) -> bool {
        self.0.borrow_mut().printer.clear();
        true
    }
    fn print_data(&mut self, data: &[u8]) -> bool {
        self.0.borrow_mut().printer.extend_from_slice(data);
        true
    }
    fn print_close(&mut self) -> bool {
        let mut sh = self.0.borrow_mut();
        let job = std::mem::take(&mut sh.printer);
        sh.jobs.push(job);
        true
    }
}

/// A message box drawn over the workspace (GVWMAIN used Windows message boxes).
struct Dialog {
    caption: String,
    text: String,
    buttons: Vec<&'static str>,
    terminate: bool,
}

impl Dialog {
    fn from_action(a: &WinAction) -> Option<Dialog> {
        match a {
            WinAction::Terminate => Some(Dialog {
                caption: window::TERMINATE_CAPTION.into(),
                text: window::TERMINATE_TEXT.into(),
                buttons: vec!["OK", "Cancel"],
                terminate: true,
            }),
            WinAction::Message(t, c) => Some(Dialog { caption: c.clone(), text: t.clone(), buttons: vec!["OK"], terminate: false }),
            WinAction::SetState(_) => None,
        }
    }
    /// Box and button rectangles for a frame of width x height.
    fn layout(&self, w: i32, h: i32) -> ((i32, i32, i32, i32), Vec<(i32, i32, i32, i32)>) {
        let lines = self.text.lines().count() as i32;
        let (bw, bh) = (520.min(w.saturating_sub(20).max(1)), (90 + 18 * lines).min(h));
        let (bx, by) = ((w - bw) / 2, (h - bh) / 2);
        let n = self.buttons.len() as i32;
        let step = (bw / n).min(100);
        let button_width = (step - 20).max(1);
        let btns = (0..n)
            .map(|i| ((w - n * step) / 2 + i * step + (step - button_width) / 2, (by + bh - 36).max(0), button_width, 26))
            .collect();
        ((bx, by, bw, bh), btns)
    }
    fn draw(&self, fonts: &mut Option<FontSet>, c: &mut Canvas, w: usize, h: usize) {
        let ((bx, by, bw, bh), btns) = self.layout(w as i32, h as i32);
        c.fill(bx + 4, by + 4, bw, bh, 0x404040);
        c.fill(bx, by, bw, bh, 0xffffff);
        c.frame(bx, by, bw, bh, 0);
        c.fill(bx, by, bw, 24, 0x000080);
        for &(x, y, ww, hh) in &btns {
            c.fill(x, y, ww, hh, 0xe0e0e0);
            c.frame(x, y, ww, hh, 0);
        }
        if let Some(f) = fonts.as_mut() {
            let st = Style { bold: true, color: 0xffffff, ..Style::default() };
            f.draw(c, &st, (bx + 8) as f32, (by + 17) as f32, &self.caption);
            let st = Style::default();
            for (i, l) in self.text.lines().enumerate() {
                let y = by + 48 + 18 * i as i32;
                if y + 4 >= by + bh - 36 {
                    break;
                }
                f.draw(c, &st, (bx + 14) as f32, y as f32, l);
            }
            for (i, &(x, y, _, _)) in btns.iter().enumerate() {
                f.draw(c, &Style { bold: true, ..Style::default() }, (x + 22) as f32, (y + 18) as f32, self.buttons[i]);
            }
        }
    }
    fn choice(&self, w: usize, h: usize, click: Option<(f32, f32)>, enter: bool, escape: bool) -> Option<usize> {
        if escape {
            return Some(self.buttons.len() - 1);
        }
        if enter {
            return Some(0);
        }
        let (x, y) = click?;
        let (x, y) = (x as i32, y as i32);
        let (_, btns) = self.layout(w as i32, h as i32);
        btns.iter().position(|&(bx, by, bw, bh)| x >= bx && x < bx + bw && y >= by && y < by + bh)
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;

    #[test]
    fn dialog_buttons_remain_reachable_in_a_smaller_viewport() {
        let d = Dialog::from_action(&WinAction::Terminate).unwrap();
        let (w, h) = (180, 160);
        assert_eq!(d.choice(w, h, Some((w as f32 / 4.0, (h - 20) as f32)), false, false), Some(0));
        assert_eq!(d.choice(w, h, Some((w as f32 * 3.0 / 4.0, (h - 20) as f32)), false, false), Some(1));
        assert_eq!(d.choice(w, h, None, true, false), Some(0));
        assert_eq!(d.choice(w, h, None, false, true), Some(1));
        assert_eq!(d.choice(w, h, Some((0.0, 0.0)), false, false), None);
    }
}

/// Names of diskette image files (.img, .ima, .vfd, .flp).
fn is_floppy_name(p: &std::path::Path) -> bool {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    ["img", "ima", "vfd", "flp"].contains(&ext.as_str())
}

/// The floppy agent with the machine it writes its DCB into.
fn with_floppy(m: &mut Machine, f: impl FnOnce(&mut mesa::agents::FloppyAgent, &mut Machine)) {
    let mut fl = std::mem::take(&mut agents(m).floppy);
    f(&mut fl, m);
    agents(m).floppy = fl;
}

/// The host's scroll bars follow the view, and the view follows what the user did with them.
fn native_bars(host: Option<&mut gvwin::frontend::hostwin::HostWin>, view: &mut gvwin::frontend::viewport::Viewport, ww: usize, wh: usize, cw: usize, ch: usize) {
    use gvwin::frontend::hostwin::Bar;
    let Some(h) = host else { return };
    if h.bar_room().is_none() {
        return;
    }
    let bars = |view: &mut gvwin::frontend::viewport::Viewport| {
        let (vw, vh, hb, vb) = view.bars(ww, wh, cw, ch);
        (hb.then_some(Bar { total: cw, page: vw, pos: view.sx }), vb.then_some(Bar { total: ch, page: vh, pos: view.sy }))
    };
    let (hb, vb) = bars(view);
    let (x, y) = h.scroll_requests(hb, vb);
    view.scroll_to(x, y, ww, wh, cw, ch);
    let (hb, vb) = bars(view);
    h.set_scroll_bars(hb, vb);
}

/// Show or hide the host cursor when that changes; true when the visibility was changed.
fn show_host_cursor(win: &mut minifb::Window, state: &mut Option<bool>, show: bool) -> bool {
    if *state == Some(show) {
        return false;
    }
    win.set_cursor_visibility(show);
    *state = Some(show);
    true
}

fn agents(m: &mut Machine) -> &mut GuamAgents {
    m.agents
        .as_mut()
        .unwrap()
        .as_any()
        .downcast_mut::<GuamAgents>()
        .unwrap()
}

struct Screen {
    kind: DisplayKind,
    width: usize,
    height: usize,
    words: Vec<u16>,
    pixels: Vec<u32>,
    /// draw Pilot's cursor (not while the host pointer is outside the workspace)
    show_cursor: bool,
}

impl Screen {
    fn render(&mut self, m: &mut Machine) {
        m.mem.display_words(&mut self.words);
        let a = agents(m);
        let stride = a.display.words_per_line();
        let (lut, invert, cursor, mp_cursor) = (a.display.clt, a.display.complemented, a.display.cursor, a.display.mp_cursor);
        let (cx, cy) = (
            a.mouse.host_x as i32 - a.mouse.hot_x as i32,
            a.mouse.host_y as i32 - a.mouse.hot_y as i32,
        );
        display::convert(
            self.kind,
            self.width,
            self.height,
            stride,
            &self.words,
            &lut,
            invert,
            &mut self.pixels,
        );
        if !self.show_cursor {
            return;
        }
        if let Some(mp) = mp_cursor {
            display::draw_mp_cursor(&mut self.pixels, self.width, self.height, mp, cx + a.mouse.hot_x as i32, cy + a.mouse.hot_y as i32);
            return;
        }
        let ink = if invert { 0xFFFFFF } else { 0x000000 };
        display::draw_cursor(
            &mut self.pixels,
            self.width,
            self.height,
            &cursor,
            cx,
            cy,
            ink,
        );
    }
}

/// Windows: print to the console of the command line that started gvwin, if any.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
#[cfg(not(windows))]
fn attach_console() {}

/// A packaged gvwin cannot start: say why where a user sees it (a message box on Windows,
/// gvwin.log in the data directory) as well as on stderr.
fn startup_failed(msg: &str, log_dir: Option<&std::path::Path>) -> ! {
    eprintln!("gvwin: {msg}");
    if let Some(d) = log_dir {
        let _ = std::fs::create_dir_all(d);
        let _ = std::fs::write(d.join("gvwin.log"), format!("{msg}\n"));
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let text: Vec<u16> = msg.encode_utf16().chain([0]).collect();
        let title: Vec<u16> = "GlobalView".encode_utf16().chain([0]).collect();
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
    std::process::exit(1);
}

/// Lock `gvwin.lock` in the GVWin directory for as long as this process runs. If another
/// gvwin holds it, bring that one's window forward (Windows) and exit, as GVWMAIN did.
fn single_instance(cfg: &Config) -> Option<std::fs::File> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(cfg.gvwin_dir.join("gvwin.lock")).ok()?;
    match f.try_lock() {
        Ok(()) => Some(f),
        Err(std::fs::TryLockError::WouldBlock) => {
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
                let title: Vec<u16> = "GlobalView".encode_utf16().chain([0]).collect();
                let w = FindWindowW(std::ptr::null(), title.as_ptr());
                if !w.is_null() {
                    if IsIconic(w) != 0 {
                        ShowWindow(w, SW_RESTORE);
                    }
                    SetForegroundWindow(w);
                }
            }
            eprintln!("gvwin: GlobalView is already running in {}", cfg.gvwin_dir.display());
            std::process::exit(0);
        }
        Err(_) => None,
    }
}

fn main() {
    attach_console();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // packaged: run from the per-user data directory, unpacking the installation on first run
    let data_dir = match gvwin::frontend::userdata::prepare(&args) {
        Some(Ok(d)) => {
            args.splice(0..0, ["--dir".to_string(), d.to_string_lossy().into_owned()]);
            Some(d)
        }
        Some(Err(e)) => startup_failed(&e, gvwin::frontend::userdata::data_dir().as_deref()),
        None => None,
    };
    let cfg = match Config::from_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    // one GlobalView per GVWin directory (GVWMAIN 0xdbc: FindWindow, then restore or activate
    // the running one and exit)
    let _instance = single_instance(&cfg);
    // gvwin --admin without a task: GV Admin's menu first (GVWADMIN ran instead of GlobalView)
    if cfg.admin == Some(None) && !cfg.headless {
        loop {
            match gvwin::frontend::adminui::menu(&cfg.gvwin_dir) {
                Ok(gvwin::frontend::adminui::Choice::Task(t)) => {
                    let mut c = cfg.clone();
                    c.admin = Some(Some(t.to_string()));
                    if let Err(e) = run(c) {
                        eprintln!("gvwin: {e}");
                    }
                }
                Ok(gvwin::frontend::adminui::Choice::Start(sw)) => {
                    let mut c = cfg.clone();
                    c.admin = None;
                    c.boot_switches.push_str(&sw);
                    if let Err(e) = run(c) {
                        eprintln!("gvwin: {e}");
                        std::process::exit(1);
                    }
                    return;
                }
                Ok(gvwin::frontend::adminui::Choice::Installer) => {
                    let mut c = cfg.clone();
                    c.admin = None;
                    c.boot_from = "stream".into();
                    c.boot_switches.push('u');
                    if let Err(e) = run(c) {
                        eprintln!("gvwin: {e}");
                    }
                }
                Ok(gvwin::frontend::adminui::Choice::Quit) => return,
                Err(e) => {
                    eprintln!("gvwin: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
    if cfg.admin == Some(None) {
        eprintln!("gvwin: --admin needs a task without a window (elo-on, elo-off, delete-workspace, delete-basic, delete-user, file-check)");
        std::process::exit(2);
    }
    if let Err(e) = run(cfg) {
        if data_dir.is_some() {
            startup_failed(&e, data_dir.as_deref());
        }
        eprintln!("gvwin: {e}");
        std::process::exit(1);
    }
}

fn run(cfg: Config) -> Result<(), String> {
    let germ =
        std::fs::read(&cfg.germ_path).map_err(|e| format!("{}: {e}", cfg.germ_path.display()))?;
    for w in &cfg.warnings {
        eprintln!("gvwin: {w}");
    }
    if cfg.settings_missing {
        if let Err(e) = gvwin::frontend::config::write_default_if_missing(&cfg.gvwin_dir, &cfg.settings) {
            eprintln!("{}: {e}", cfg.settings_path.display());
        }
    }
    // GVWin's [Display] Mode 1 (four bit planes) is shown in byte colour, a superset (the planar
    // COLORBLT is not implemented)
    let display_type: u16 = if cfg.color { 2 } else { 0 };
    let (w, h) = (cfg.width as u16, cfg.height as u16);
    let dpages = DisplayAgent::pages_for(display_type, w, h);
    let mut m = Machine::new(Memory::new(
        cfg.real_pages,
        cfg.virtual_pages,
        dpages,
        io_region_pages(),
    ));
    let shared = Rc::new(RefCell::new(Shared::default()));
    let admin_task = match &cfg.admin {
        Some(Some(t)) => Some(admin_setup(&cfg, &shared, t)?),
        _ => None,
    };
    let acfg = AgentConfig {
        disk_path: cfg.disk_path.clone(),
        processor_id: cfg.processor_id,
        display_type,
        width: w,
        height: h,
        gmt_offset_secs: 0,
    };
    let ga = GuamAgents::new(&mut m, &acfg, Box::new(FrontHost(shared.clone(), HelpConfig {
        help_file: cfg.help_file.clone(),
        sysmsg_file: cfg.help_sysmsg_file.clone(),
        tutorial: gvwin::frontend::settings::nonempty(&cfg.settings.help.tutorial).unwrap_or_default().to_string(),
        headless: cfg.headless,
        gvwin_dir: cfg.gvwin_dir.clone(),
        about: gvwin::helpview::about::AboutInfo::from_config(&cfg, &gvwin::helpview::about::host_platform()),
    }, drives(&cfg), InstallConfig {
        // GVWADMIN / the installer path start INSTALAG with /p=<GVWin directory>
        dir: if admin_task.is_some() || cfg.boot_from == "stream" {
            drives(&cfg).dos(&cfg.gvwin_dir).unwrap_or_else(|| "C:\\".into())
        } else {
            cfg.settings.files.package_dir.clone()
        },
        file: Default::default(),
    }, hostsvc::keep::Keep::new(&cfg.gvwin_dir, cfg.settings.files.keep_deleted))))
        .map_err(|e| format!("{}: {e}", cfg.disk_path.display()))?;
    // the Ethernet agent's network (GVWMAIN: EVD.386 over NDIS / ODI)
    let mut ga = ga;
    match gvwin::frontend::net::open(&cfg.settings.network) {
        Ok(dev) => ga.network.device = dev,
        Err(e) => eprintln!("gvwin: network: {e}; running without a network"),
    }
    // where icons dragged out of GlobalView go: [DragDrop] DefaultPath (DRAGDROP.EXE), else the
    // host's Desktop folder
    {
        let dd = gvwin::frontend::settings::nonempty(&cfg.settings.files.drop_dir).map(str::to_string);
        let path = dd.or_else(|| {
            let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
            let desk = std::path::PathBuf::from(home).join("Desktop");
            if !desk.is_dir() {
                let _ = std::fs::create_dir_all(&desk);
            }
            drives(&cfg).dos(&desk)
        });
        shared.borrow().drag.borrow_mut().default_path = path.unwrap_or_default();
    }
    m.agents = Some(Box::new(ga));
    m.display_type = display_type;
    if !resume(&cfg, &mut m) {
        m.load_germ(&germ)?;
        let dev = match cfg.boot_from.as_str() {
            _ if admin_task.is_some() => BootDevice::Stream,
            "stream" => BootDevice::Stream,
            "net" => BootDevice::Ethernet,
            "floppy" => return Err("booting from a floppy (/l=floppy) is not supported".into()),
            _ => BootDevice::Disk,
        };
        if dev == BootDevice::Stream && shared.borrow().boot_file.is_none() {
            // BOOTSTR.EXE: /f=<file>, else NSInstlr.dat in the GVWin directory
            let f = cfg.gvwin_dir.join("NSINSTLR.DAT");
            shared.borrow_mut().boot_file = Some(std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?);
        }
        m.set_boot_request(dev, &cfg.boot_switches);
        m.start().map_err(|e| format!("start: {e:?}"))?;
    }
    // the diskette in drive A: (GVWMAIN used the PC's drive through the BIOS)
    if let Some(p) = &cfg.floppy_image {
        match mesa::agents::FloppyImage::open(p) {
            Ok(img) => with_floppy(&mut m, |fl, m| fl.load(m, img)),
            Err(e) => eprintln!("gvwin: floppy: {e}"),
        }
    }

    let keys = std::fs::read_to_string(cfg.gvwin_dir.join("KEYBD.DAT"))
        .map(|t| KeyTable::parse(&t))
        .unwrap_or_else(|_| KeyTable::builtin());
    let mut screen = Screen {
        kind: DisplayKind::from_type(display_type),
        width: cfg.width,
        height: cfg.height,
        words: Vec::new(),
        pixels: vec![0; cfg.width * cfg.height],
        show_cursor: true,
    };

    let result = if cfg.headless {
        run_headless(&cfg, &mut m, &mut screen, &keys, &shared)
    } else {
        run_window(&cfg, &mut m, &mut screen, &keys, &shared)
    };
    if let Some(path) = &cfg.screenshot {
        screen.render(&mut m);
        std::fs::write(
            path,
            png::encode(&screen.pixels, screen.width, screen.height),
        )
        .map_err(|e| e.to_string())?;
    }
    flush_print_jobs(&cfg, &shared);
    result
}

/// Hand completed LaserJet jobs to the host: PCL -> PDF -> spool directory -> print service.
fn flush_print_jobs(cfg: &Config, shared: &Rc<RefCell<Shared>>) {
    let jobs = std::mem::take(&mut shared.borrow_mut().jobs);
    for job in jobs {
        if std::env::var_os("GVWIN_KEEP_PCL").is_some() {
            let _ = std::fs::create_dir_all(&cfg.spool_dir);
            let _ = std::fs::write(cfg.spool_dir.join("last-job.pcl"), &job);
        }
        let pdf = pcl2pdf::convert_on(&job, cfg.paper);
        match hostprint::spool(&pdf, &cfg.spool_dir) {
            Ok(path) => {
                eprintln!(
                    "print job: {} bytes of PCL -> {}",
                    job.len(),
                    path.display()
                );
                static JOBS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = JOBS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if let Err(e) = hostprint::deliver(&path, &PrintMode::from_settings(&cfg.settings.print), &hostprint::job_title(n)) {
                    eprintln!("print: {e}");
                }
            }
            Err(e) => eprintln!("print: {e}"),
        }
    }
}

/// config.toml `[drives]`: drive letter = host directory (PC services' DOS paths).
fn drives(cfg: &Config) -> hostsvc::dospath::Drives {
    let v = cfg.settings.drives.mapped().into_iter().map(|(c, p)| (c, std::path::PathBuf::from(p))).collect::<Vec<_>>();
    hostsvc::dospath::Drives::new(v)
}

/// `name` in the GVWin directory, matching an existing file regardless of case (DOS names).
fn dir_file(cfg: &Config, name: &str) -> std::path::PathBuf {
    if let Ok(rd) = std::fs::read_dir(&cfg.gvwin_dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return e.path();
            }
        }
    }
    cfg.gvwin_dir.join(name)
}

/// The quick-restart snapshot: `OutLoad` in the GVWin directory (GVWMAIN 0x8f8 / 0x10).
fn outload_path(cfg: &Config) -> std::path::PathBuf {
    dir_file(cfg, "OUTLOAD")
}

fn fingerprint(cfg: &Config, m: &Machine) -> snapshot::Fingerprint {
    let meta = std::fs::metadata(&cfg.disk_path).ok();
    snapshot::Fingerprint {
        real_pages: m.mem.real_pages,
        virtual_pages: m.mem.virtual_pages,
        display_pages: m.mem.display_pages,
        io_pages: m.mem.io_pages,
        display_type: m.display_type,
        width: cfg.width as u16,
        height: cfg.height as u16,
        disk_len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
        disk_mtime: meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
    }
}

/// SUSPEND ("Exit with Quick Restart"): write OUTLOAD and stop, like GVWMAIN 0x18a98 / 0x7bc.
/// Returns false (and Pilot gets 1) if the snapshot could not be written.
fn suspend(cfg: &Config, m: &mut Machine) -> bool {
    agents(m).disk.flush();
    let fp = fingerprint(cfg, m);
    let a = agents(m);
    let st = snapshot::AgentState { clt: a.display.clt.to_vec(), complemented: a.display.complemented, cursor: a.display.cursor };
    // GVWMAIN removes a stale OutLoad.Sav before writing OutLoad
    let _ = std::fs::remove_file(dir_file(cfg, "OUTLOAD.SAV"));
    let path = outload_path(cfg);
    let res = std::fs::File::create(&path).and_then(|f| {
        let mut w = std::io::BufWriter::new(f);
        snapshot::save(m, &fp, &st, &mut w)?;
        use std::io::Write;
        w.flush()
    });
    match res {
        Ok(()) => {
            eprintln!("quick restart: machine saved to {}", path.display());
            true
        }
        Err(e) => {
            eprintln!("quick restart: {}: {e}", path.display());
            let _ = std::fs::remove_file(&path);
            false
        }
    }
}

/// Resume from OUTLOAD if it was made with this configuration and disk; the file is deleted
/// either way (GVWMAIN 0x18c).
fn resume(cfg: &Config, m: &mut Machine) -> bool {
    let path = outload_path(cfg);
    let Ok(f) = std::fs::File::open(&path) else { return false };
    let mut r = std::io::BufReader::new(f);
    let ok = match snapshot::peek_fingerprint(&mut r) {
        Ok(fp) if fp == fingerprint(cfg, m) => {
            let f = std::fs::File::open(&path).map_err(|e| e.to_string());
            match f.and_then(|f| snapshot::restore(m, &mut std::io::BufReader::new(f)).map_err(|e| e.to_string())) {
                Ok(st) => {
                    let a = agents(m);
                    for (i, c) in st.clt.iter().enumerate().take(256) {
                        a.display.clt[i] = *c;
                    }
                    a.display.complemented = st.complemented;
                    a.display.cursor = st.cursor;
                    eprintln!("quick restart: resumed from {}", path.display());
                    true
                }
                Err(e) => {
                    eprintln!("quick restart: {}: {e}; booting", path.display());
                    false
                }
            }
        }
        Ok(_) => {
            eprintln!("quick restart: {} does not match the configuration or the disk; booting", path.display());
            false
        }
        Err(e) => {
            eprintln!("quick restart: {}: {e}; booting", path.display());
            false
        }
    };
    let _ = std::fs::remove_file(&path);
    ok
}

/// Runs the machine for about `slice`; Ok(false) when GlobalView ended the session (stop
/// emulator, or a quick-restart snapshot was written); Err on an emulator failure.
fn run_slice(cfg: &Config, m: &mut Machine, slice: Duration) -> Result<bool, String> {
    let t = Instant::now();
    while t.elapsed() < slice {
        match m.run(200_000) {
            None => {}
            Some(Ex::Stop(StopReason::StopEmulator { .. })) => return Ok(false),
            Some(Ex::Stop(StopReason::Suspend)) => {
                if suspend(cfg, m) {
                    return Ok(false);
                }
                // could not save: SUSPEND returns 1 and Pilot continues
                if m.sp < m.stack.len() {
                    m.stack[m.sp] = 1;
                    m.sp += 1;
                }
            }
            Some(e) => return Err(format!("emulator stopped: {e:?} (MP {})", m.mp)),
        }
    }
    Ok(true)
}

fn push_key(m: &mut Machine, keys: &KeyTable, k: PcKey, down: bool) {
    if let Some((key, _)) = keys.lookup(k) {
        agents(m).keyboard.push(key, down);
    }
}

fn run_headless(cfg: &Config, m: &mut Machine, screen: &mut Screen, keys: &KeyTable, shared: &Rc<RefCell<Shared>>) -> Result<(), String> {
    use gvwin::frontend::script::{self, Cmd};
    let start = Instant::now();
    let end = start + Duration::from_secs(cfg.max_seconds.unwrap_or(60));
    let cmds = match &cfg.script {
        Some(p) => script::parse(&std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?)?,
        None => Vec::new(),
    };
    let scripted = !cmds.is_empty();
    let mut pc = 0usize;
    let mut until = Instant::now();
    let mut test_keys: Vec<u8> = std::env::var("GVWIN_TEST_KEYS")
        .ok()
        .map(|s| s.split(',').filter_map(|k| k.parse().ok()).collect())
        .unwrap_or_default();
    let mut stopped = false;
    let mut last_writes = (0u64, Instant::now());
    let mut dde_pending: Vec<(String, Rc<RefCell<hostsvc::dde::Outcome>>)> = Vec::new();
    let mut region: Option<Vec<u32>> = None;
    let mut last_check = Instant::now();
    // GVWIN_LIVE_SHOT=FILE.png: refresh a screenshot every 15 s (watching unattended runs)
    let live_shot = std::env::var_os("GVWIN_LIVE_SHOT").map(std::path::PathBuf::from);
    let mut last_live = Instant::now();
    while Instant::now() < end {
        dde_pending.retain(|(what, res)| {
            let r = res.borrow();
            if r.done {
                eprintln!("dde: {what}: status {} data {:?}", r.status, String::from_utf8_lossy(&r.data));
            }
            !r.done
        });
        let acts: Vec<WinAction> = std::mem::take(&mut shared.borrow().win.borrow_mut().actions);
        let mut terminate = false;
        for a in acts {
            eprintln!("window control: {a:?}");
            terminate |= a == WinAction::Terminate;
        }
        if terminate {
            stopped = true;
            break;
        }
        if let Some(p) = &live_shot {
            if last_live.elapsed() > Duration::from_secs(15) {
                last_live = Instant::now();
                screen.render(m);
                let _ = std::fs::write(p, png::encode(&screen.pixels, screen.width, screen.height));
            }
        }
        let w = agents(m).disk.writes;
        if w != last_writes.0 {
            last_writes = (w, Instant::now());
        }
        if !test_keys.is_empty() && start.elapsed() > Duration::from_secs(20) {
            for k in test_keys.drain(..) {
                agents(m).keyboard.push(k, true);
                agents(m).keyboard.push(k, false);
            }
        }
        // script: run commands until one has to wait
        while scripted && pc < cmds.len() && Instant::now() >= until && agents(m).keyboard.pending() == 0 {
            match &cmds[pc] {
                Cmd::WaitMp(c) => {
                    if m.mp != *c {
                        break;
                    }
                }
                Cmd::Sleep(s) => until = Instant::now() + Duration::from_secs_f64(*s),
                Cmd::Move(x, y) => agents(m).mouse.pointer(*x, *y),
                Cmd::Button(b, down) => {
                    end_drag(m, keys, shared, true);
                    push_key(m, keys, PcKey { vk: [0, 1, 2, 0, 4][*b as usize], scan: 0, extended: false }, *down)
                }
                Cmd::Drop(x, y, files) => drop_files(m, shared, &drives(cfg), *x, *y, files),
                Cmd::Dde(kind, topic, item, data) => {
                    use hostsvc::dde::{Kind, Transaction};
                    let k = [Kind::Request, Kind::Execute, Kind::Poke][(*kind).min(2) as usize];
                    match Transaction::new(k, topic, item, data.as_bytes()) {
                        Some((t, res)) => {
                            agents(m).stream.create(hostsvc::dde::SERVER, Box::new(t));
                            dde_pending.push((format!("{k:?} {topic} {item}"), res));
                        }
                        None => eprintln!("dde: request too large"),
                    }
                }
                Cmd::Type(t) => {
                    for c in t.chars() {
                        if let Some((k, shift)) = script::char_key(c) {
                            let sh = script::named_key("shift").unwrap();
                            if shift {
                                push_key(m, keys, sh, true);
                            }
                            push_key(m, keys, k, true);
                            push_key(m, keys, k, false);
                            if shift {
                                push_key(m, keys, sh, false);
                            }
                        }
                    }
                }
                Cmd::Key(k, down) => push_key(m, keys, *k, *down),
                Cmd::Shot(f) => {
                    screen.render(m);
                    std::fs::write(f, png::encode(&screen.pixels, screen.width, screen.height)).map_err(|e| e.to_string())?;
                }
                Cmd::WaitExit => break,
                Cmd::Close => request_close(m, shared),
                Cmd::WaitChange(x, y, w, h) => {
                    if last_check.elapsed() < Duration::from_secs(2) && region.is_some() {
                        break;
                    }
                    last_check = Instant::now();
                    screen.render(m);
                    let mut cur = Vec::new();
                    for yy in *y..(*y + *h) {
                        for xx in *x..(*x + *w) {
                            cur.push(screen.pixels.get(yy as usize * screen.width + xx as usize).copied().unwrap_or(0));
                        }
                    }
                    match &region {
                        None => {
                            region = Some(cur);
                            break;
                        }
                        Some(r) if *r == cur => break,
                        _ => region = None,
                    }
                }
                Cmd::WaitQuiet(s) => {
                    if last_writes.1.elapsed() < Duration::from_secs_f64(*s) {
                        break;
                    }
                }
            }
            eprintln!("script: {:?}", cmds[pc]);
            pc += 1;
        }
        if scripted && pc >= cmds.len() {
            break;
        }
        if !run_slice(cfg, m, Duration::from_millis(if scripted { 20 } else { 100 }))? {
            stopped = true;
            break;
        }
        flush_print_jobs(cfg, shared);
        if let Some(outcome) = admin_tick(m, shared) {
            return admin_report(shared, outcome);
        }
    }
    eprintln!("MP {}", m.mp);
    // GV Admin: the Installer's QUIT stops the processor right after its ESC
    if let Some(outcome) = admin_tick(m, shared) {
        return admin_report(shared, outcome);
    }
    if shared.borrow().admin.is_some() {
        return Err("GV Admin: the Installer stopped before the script was done".into());
    }
    if scripted && pc < cmds.len() && !(stopped && cmds[pc] == Cmd::WaitExit) {
        return Err(format!("script stopped at step {} ({:?}) after {:?}", pc, cmds[pc], start.elapsed()));
    }
    Ok(())
}

fn client_size(win: &minifb::Window, _host: Option<&gvwin::frontend::hostwin::HostWin>) -> (usize, usize) {
    #[cfg(target_os = "macos")]
    if let Some(size) = _host.and_then(|h| h.client_size()) {
        return size;
    }
    win.get_size()
}

fn update_ime_view(shared: &Rc<RefCell<Shared>>, view: &gvwin::frontend::viewport::Viewport, width: usize, height: usize, scale: usize) {
    shared.borrow_mut().ime_view = gvwin::frontend::hostwin::ImeView {
        scale: scale as i32,
        scroll_x: view.sx as i32,
        scroll_y: view.sy as i32,
        width: width as i32,
        height: height as i32,
    };
}

fn client_mouse_pos(win: &minifb::Window, _host: Option<&gvwin::frontend::hostwin::HostWin>, mode: minifb::MouseMode) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    if let Some((x, y)) = _host.and_then(|h| h.client_mouse_pos()) {
        let (w, h) = client_size(win, _host);
        let (w, h) = (w as f32, h as f32);
        return match mode {
            minifb::MouseMode::Pass => Some((x, y)),
            minifb::MouseMode::Clamp => Some((x.clamp(0.0, (w - 1.0).max(0.0)), y.clamp(0.0, (h - 1.0).max(0.0)))),
            minifb::MouseMode::Discard => (x >= 0.0 && y >= 0.0 && x < w && y < h).then_some((x, y)),
        };
    }
    win.get_mouse_pos(mode)
}

/// MiniFB's macOS backend does not report otherMouseDown/Up, so middle button state comes
/// from AppKit there. The press must start inside the window; once held, leaving the window
/// still reports the drag and release.
fn mouse_button_down(
    win: &minifb::Window,
    host: Option<&gvwin::frontend::hostwin::HostWin>,
    button: minifb::MouseButton,
    inside: bool,
    was_down: bool,
) -> bool {
    #[cfg(target_os = "macos")]
    {
        if button == minifb::MouseButton::Middle {
            if let Some(mask) = host.map(|h| h.pressed_mouse_buttons()) {
                return (inside || was_down) && (mask & (1 << 2)) != 0;
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (host, inside, was_down);
    win.get_mouse_down(button)
}

fn run_window(
    cfg: &Config,
    m: &mut Machine,
    screen: &mut Screen,
    keys: &KeyTable,
    shared: &Rc<RefCell<Shared>>,
) -> Result<(), String> {
    use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
    let scale = cfg.scale.max(1);
    let opts = WindowOptions {
        // the window may be smaller than the workspace: it then scrolls (GVWMAIN 0x13bf4)
        resize: true,
        // The frame already covers the client area; don't apply MiniFB's cached Metal offsets.
        #[cfg(target_os = "macos")]
        scale_mode: minifb::ScaleMode::Stretch,
        #[cfg(not(target_os = "macos"))]
        scale_mode: minifb::ScaleMode::UpperLeft,
        ..WindowOptions::default()
    };
    // the workspace's size; where it goes and how it is resized is the host's business
    let mut win = Window::new("GlobalView", cfg.width * scale, cfg.height * scale, opts).map_err(|e| e.to_string())?;
    shared.borrow_mut().window_handle = win.get_window_handle() as u64;
    // files dropped from the host desktop (DRAGDROP's WM_DROPFILES)
    let mut host_drop = gvwin::frontend::hostdrop::HostDrop::new(win.get_window_handle() as u64);
    let drop_drives = drives(cfg);
    // pointer warps, window states, lock keys, the Control menu (GVWMAIN's own window code)
    let mut host_win = gvwin::frontend::hostwin::HostWin::new(win.get_window_handle() as u64);
    // [window] fullscreen: the host's own full screen mode (macOS: a full screen space)
    if cfg.fullscreen {
        if let Some(h) = host_win.as_mut() {
            h.set_state(window::WinState::Maximized);
            shared.borrow().win.borrow_mut().state = window::WinState::Maximized;
        }
    }
    let mut beeper = gvwin::frontend::beep::Beeper::default();
    // other Windows programs' DDE transactions (GVDDE's "CUSPDDE" service)
    let mut host_dde = gvwin::frontend::hostdde::HostDde::new();
    let mut dde_running: Option<Rc<RefCell<hostsvc::dde::Outcome>>> = None;
    let mut machine_stopped = false;
    let mut scaled = Vec::new();
    // the host's own scroll bars where it has them (Windows, macOS), else drawn ones
    let mut view = match host_win.as_ref().and_then(|h| h.bar_room()) {
        Some(room) => gvwin::frontend::viewport::Viewport::native(room),
        None => gvwin::frontend::viewport::Viewport::default(),
    };
    {
        let (ww, wh) = client_size(&win, host_win.as_ref());
        let (vw, vh, ..) = view.bars(ww, wh, cfg.width * scale, cfg.height * scale);
        update_ime_view(shared, &view, vw, vh, scale);
    }
    // whether MiniFB's own cursor is visible; a native Pilot cursor replaces it in the client
    let mut host_cursor: Option<bool> = None;
    let mut frame_buf: Vec<u32> = Vec::new();
    let mut toggled = std::collections::HashSet::new();
    let mut buttons = [false; 3];
    let mut last_mp = u16::MAX;
    let debug = std::env::var_os("GVWIN_DEBUG_INPUT").is_some();
    let mut frame = 0u64;
    let mut was_active = false;
    let mut fonts: Option<FontSet> = None;
    let mut fonts_tried = false;
    let mut dialog: Option<Dialog> = None;
    let mut close_sent: Option<Instant> = None;
    let mut dlg_down = false;
    let mut help: Option<Panel> = None;
    let mut about_box: Option<gvwin::helpview::about::About> = None;
    let mut help_down = false;
    let mut ignore_help_buttons = [false; 3];
    loop {
        if !win.is_open() && close_sent.is_none() {
            // the close box: GlobalView puts up its Logoff option sheet (WNDCTRL)
            request_close(m, shared);
            close_sent = Some(Instant::now());
        }
        if let Some(t) = close_sent {
            // nothing in Pilot took the request (no connection): stop like Terminate
            let c = shared.borrow().win.borrow().connections;
            if c == 0 && t.elapsed() > Duration::from_secs(10) {
                break;
            }
        }
        if !machine_stopped && !run_slice(cfg, m, Duration::from_millis(15))? {
            // the Installer's QUIT stops the processor right after its answer: show GV
            // Admin's result before closing
            machine_stopped = true;
            if shared.borrow().admin.is_none() {
                break;
            }
        }
        if machine_stopped && dialog.is_none() && shared.borrow().admin.is_none() {
            break;
        }
        flush_print_jobs(cfg, shared);
        let outcome = admin_tick(m, shared).or_else(|| {
            (machine_stopped && shared.borrow().admin.is_some())
                .then(|| hostsvc::admin::Outcome::Error("The Installer stopped before the script was done.".into()))
        });
        if let Some(outcome) = outcome {
            let text = match &outcome {
                hostsvc::admin::Outcome::Done => "Task Complete.  You may now reboot GlobalView.".to_string(),
                hostsvc::admin::Outcome::Error(e) => e.clone(),
                hostsvc::admin::Outcome::Running => String::new(),
            };
            shared.borrow_mut().admin = None;
            dialog = Some(Dialog { caption: "GV Administration".into(), text, buttons: vec!["OK"], terminate: true });
            if !fonts_tried {
                fonts_tried = true;
                fonts = FontSet::load(&font_dirs(&cfg.gvwin_dir)).ok();
            }
        }
        if let Some(dde) = host_dde.as_mut() {
            if let Some(res) = &dde_running {
                let r = res.borrow().clone();
                if r.done {
                    dde.answer(r.status, r.data);
                    dde_running = None;
                }
            } else if let Some((kind, topic, item, data)) = dde.take_request() {
                match hostsvc::dde::Transaction::new(kind, &topic, &item, &data) {
                    Some((t, res)) => {
                        agents(m).stream.create(hostsvc::dde::SERVER, Box::new(t));
                        dde_running = Some(res);
                    }
                    None => dde.answer(1, Vec::new()),
                }
            }
        }
        if dialog.is_none() {
            #[cfg(target_os = "macos")]
            if host_win.as_ref().is_some_and(|h| h.take_close_request()) {
                dialog = Dialog::from_action(&WinAction::Terminate);
                dlg_down = win.get_mouse_down(MouseButton::Left);
            }
            let acts: Vec<WinAction> = std::mem::take(&mut shared.borrow().win.borrow_mut().actions);
            for a in acts {
                if let WinAction::SetState(st) = a {
                    shared.borrow().win.borrow_mut().size_changed(st);
                    if let Some(h) = host_win.as_mut() {
                        h.set_state(st);
                    }
                } else if dialog.is_none() {
                    dialog = Dialog::from_action(&a);
                }
            }
            open_notifications(m, shared);
            if dialog.is_some() && !fonts_tried {
                fonts_tried = true;
                fonts = FontSet::load(&font_dirs(&cfg.gvwin_dir)).ok();
            }
        }
        match host_win.as_mut().and_then(|h| h.menu_command()) {
            Some(gvwin::frontend::hostwin::MenuCommand::Help) if dialog.is_none() => {
                run_help(shared, HelpRequest::Index(cfg.help_file.clone()), &HelpConfig {
                    help_file: cfg.help_file.clone(),
                    sysmsg_file: cfg.help_sysmsg_file.clone(),
                    tutorial: String::new(),
                    headless: false,
                    gvwin_dir: cfg.gvwin_dir.clone(),
                    about: Default::default(),
                });
            }
            Some(gvwin::frontend::hostwin::MenuCommand::Terminate) if dialog.is_none() => {
                dialog = Dialog::from_action(&WinAction::Terminate);
                if !fonts_tried {
                    fonts_tried = true;
                    fonts = FontSet::load(&font_dirs(&cfg.gvwin_dir)).ok();
                }
            }
            Some(gvwin::frontend::hostwin::MenuCommand::EndSession) => break,
            _ => {}
        }
        if let Some(d) = &dialog {
            // modal: the workspace keeps running but gets no input
            if let Some(host) = host_win.as_mut() {
                host.clear_pilot_cursor();
            }
            screen.render(m);
            display::upscale(&screen.pixels, screen.width, screen.height, scale, &mut scaled);
            let (w, h) = (screen.width * scale, screen.height * scale);
            let (ww, wh) = client_size(&win, host_win.as_ref());
            native_bars(host_win.as_mut(), &mut view, ww, wh, w, h);
            view.compose(&scaled, w, h, &mut frame_buf, ww, wh);
            let (vw, vh, ..) = view.bars(ww, wh, w, h);
            let mut canvas = Canvas { width: ww, height: wh, pixels: std::mem::take(&mut frame_buf) };
            d.draw(&mut fonts, &mut canvas, vw, vh);
            frame_buf = canvas.pixels;
            win.update_with_buffer(&frame_buf, ww, wh).map_err(|e| e.to_string())?;
            let down = win.get_mouse_down(MouseButton::Left);
            let click = if down && !dlg_down {
                client_mouse_pos(&win, host_win.as_ref(), MouseMode::Discard)
            } else {
                None
            };
            let enter = win.is_key_pressed(Key::Enter, KeyRepeat::No) || win.is_key_pressed(Key::NumPadEnter, KeyRepeat::No);
            let escape = win.is_key_pressed(Key::Escape, KeyRepeat::No);
            match d.choice(vw, vh, click, enter, escape) {
                Some(0) if d.terminate => break,
                Some(_) => {
                    dialog = None;
                    if let Some(panel) = &mut help {
                        panel.cancel_drag();
                        help_down = down;
                        if let Some(host) = host_win.as_mut() {
                            host.set_scroll_bars(None, None);
                        }
                    }
                }
                None => {}
            }
            dlg_down = down;
            show_host_cursor(&mut win, &mut host_cursor, true);
            continue;
        }
        if let Some(a) = shared.borrow_mut().about.take() {
            agents(m).keyboard.release_all();
            buttons = [false; 3];
            was_active = false;
            about_box = Some(a);
        }
        if let Some(a) = &mut about_box {
            if let Some(host) = host_win.as_mut() {
                host.clear_pilot_cursor();
            }
            let (ww, wh) = client_size(&win, host_win.as_ref());
            let (cw, ch) = (screen.width * scale, screen.height * scale);
            let (vw, vh, ..) = view.bars(ww, wh, cw, ch);
            let down = win.get_mouse_down(MouseButton::Left);
            let mut close = client_mouse_pos(&win, host_win.as_ref(), MouseMode::Pass).is_some_and(|p| a.mouse((vw, vh), p, down));
            for key in win.get_keys_pressed(KeyRepeat::No) {
                close |= a.key(key);
            }
            shared.borrow_mut().warp = None;
            win.set_cursor_style(minifb::CursorStyle::Arrow);
            show_host_cursor(&mut win, &mut host_cursor, true);
            screen.render(m);
            display::upscale(&screen.pixels, screen.width, screen.height, scale, &mut scaled);
            view.compose(&scaled, cw, ch, &mut frame_buf, ww, wh);
            a.draw_over(&mut frame_buf, ww, (vw, vh));
            win.update_with_buffer(&frame_buf, ww, wh).map_err(|e| e.to_string())?;
            if close {
                ignore_help_buttons = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
                    .map(|button| win.get_mouse_down(button));
                about_box = None;
            }
            continue;
        }
        if let Some(viewer) = shared.borrow_mut().help.take() {
            agents(m).keyboard.release_all();
            buttons = [false; 3];
            was_active = false;
            help_down = win.get_mouse_down(MouseButton::Left);
            help = Some(Panel::new(viewer));
            if let Some(host) = host_win.as_mut() {
                host.set_scroll_bars(None, None);
            }
        }
        if let Some(panel) = &mut help {
            if let Some(host) = host_win.as_mut() {
                host.clear_pilot_cursor();
            }
            let (ww, wh) = client_size(&win, host_win.as_ref());
            let (cw, ch) = (screen.width * scale, screen.height * scale);
            let (vw, vh, ..) = view.bars(ww, wh, cw, ch);
            let down = win.get_mouse_down(MouseButton::Left);
            let pointer = client_mouse_pos(&win, host_win.as_ref(), MouseMode::Pass);
            let wheel = win.get_scroll_wheel().map_or(0.0, |(_, dy)| dy);
            let (mut close, cursor) = panel.mouse((vw, vh), pointer, down, down && !help_down, wheel);
            help_down = down;
            for key in win.get_keys_pressed(KeyRepeat::Yes) {
                if key != Key::Escape || win.is_key_pressed(Key::Escape, KeyRepeat::No) {
                    close |= panel.key(key);
                }
            }
            shared.borrow_mut().warp = None;
            win.set_cursor_style(cursor);
            show_host_cursor(&mut win, &mut host_cursor, true);
            screen.render(m);
            display::upscale(&screen.pixels, screen.width, screen.height, scale, &mut scaled);
            view.compose(&scaled, cw, ch, &mut frame_buf, ww, wh);
            panel.draw_over(&mut frame_buf, ww, (vw, vh));
            win.update_with_buffer(&frame_buf, ww, wh).map_err(|e| e.to_string())?;
            if close {
                ignore_help_buttons = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
                    .map(|button| win.get_mouse_down(button));
                win.set_cursor_style(minifb::CursorStyle::Arrow);
                help = None;
            }
            continue;
        }
        // input
        if debug && frame % 60 == 0 {
            let kf = agents(m).fcb[idx::KEYBOARD];
            let kw: Vec<u16> = (0..7).map(|i| m.mem.peek(kf + i).unwrap_or(0)).collect();
            eprintln!(
                "frame {frame} mouse {:?} keys {:?} kbd {:04x?} mp {} insns {}",
                client_mouse_pos(&win, host_win.as_ref(), MouseMode::Clamp),
                win.get_keys(),
                kw,
                m.mp,
                m.insns
            );
        }
        frame += 1;
        let (ww, wh) = client_size(&win, host_win.as_ref());
        let (cw, ch) = (screen.width * scale, screen.height * scale);
        if let Some((x, y, files)) = host_drop.as_mut().and_then(|h| h.poll()) {
            eprintln!("drop: {} file(s) at {x},{y}", files.len());
            let (cx, cy) = view.to_content(x as f32, y as f32, ww, wh, cw, ch).unwrap_or((0, 0));
            // a diskette image dropped alone goes into drive A: instead of being copied
            let image = match files.as_slice() {
                [f] if is_floppy_name(f) => mesa::agents::FloppyImage::open(f).ok(),
                _ => None,
            };
            if let Some(img) = image {
                eprintln!("floppy: {} inserted", files[0].display());
                with_floppy(m, |fl, m| fl.insert(m, Some(img)));
            } else {
                drop_files(m, shared, &drop_drives, (cx / scale) as i16, (cy / scale) as i16, &files);
            }
        }
        // the scroll bars take the left button over them (and while a thumb is dragged)
        let left = win.get_mouse_down(MouseButton::Left) && !ignore_help_buttons[0];
        let on_bar = match client_mouse_pos(&win, host_win.as_ref(), MouseMode::Pass) {
            Some((x, y)) => view.mouse(x, y, left, left && !buttons[0], ww, wh, cw, ch),
            None => false,
        };
        if let Some((_, dy)) = win.get_scroll_wheel() {
            let sideways = win.is_key_down(Key::LeftShift) || win.is_key_down(Key::RightShift);
            view.wheel(dy, sideways, ww, wh, cw, ch);
        }
        native_bars(host_win.as_mut(), &mut view, ww, wh, cw, ch);
        let (vw, vh, ..) = view.bars(ww, wh, cw, ch);
        update_ime_view(shared, &view, vw, vh, scale);
        // the pointer belongs to GlobalView only over the workspace: outside it (title bar,
        // scroll bars, other windows) Pilot's logical position stays where it was. The native
        // cursor still covers the whole client area: switching cursor shapes inside the window
        // makes the same physical pointer appear to move.
        let pointer = client_mouse_pos(&win, host_win.as_ref(), MouseMode::Discard);
        let over = pointer.and_then(|(x, y)| view.to_content(x, y, ww, wh, cw, ch));
        let over_bar = pointer.is_some_and(|(x, y)| view.on_bar(x, y, ww, wh, cw, ch));
        if let Some((x, y)) = over {
            agents(m).mouse.pointer((x / scale) as i16, (y / scale) as i16);
        }
        let pilot_cursor = {
            let a = agents(m);
            match a.display.mp_cursor {
                Some(mp) => gvwin::frontend::hostwin::PilotCursor::MaintenancePanel(mp),
                None => gvwin::frontend::hostwin::PilotCursor::Pattern {
                    pattern: a.display.cursor,
                    inverted: a.display.complemented,
                    hot_x: a.mouse.hot_x,
                    hot_y: a.mouse.hot_y,
                },
            }
        };
        // GVWMAIN used a real host cursor, so its pointer motion was not coupled to emulation
        // or framebuffer presentation. Use one where the backend permits it; otherwise draw it.
        let native_cursor = if pointer.is_some() {
            host_win.as_mut().is_some_and(|h| h.set_pilot_cursor(pilot_cursor))
        } else {
            if let Some(h) = host_win.as_mut() {
                h.clear_pilot_cursor();
            }
            false
        };
        let visibility_changed = show_host_cursor(&mut win, &mut host_cursor, over.is_none() || native_cursor);
        if native_cursor && visibility_changed {
            // MiniFB installs its standard cursor again when changing visibility.
            if let Some(h) = host_win.as_mut() {
                h.set_pilot_cursor(pilot_cursor);
            }
        }
        screen.show_cursor = over.is_some() && !native_cursor;
        for (i, (b, vk)) in [
            (MouseButton::Left, 1u8),
            (MouseButton::Right, 2),
            (MouseButton::Middle, 4),
        ]
        .into_iter()
        .enumerate()
        {
            let down = mouse_button_down(&win, host_win.as_ref(), b, pointer.is_some(), buttons[i]);
            if ignore_help_buttons[i] {
                ignore_help_buttons[i] = down;
                continue;
            }
            if i == 0 && (on_bar || over_bar) {
                continue;
            }
            if down != buttons[i] {
                buttons[i] = down;
                let inside = pointer.is_some();
                end_drag(m, keys, shared, inside);
                let k = PcKey {
                    vk: vk as i32,
                    scan: 0,
                    extended: false,
                };
                if let Some((key, _)) = keys.lookup(k) {
                    if debug {
                        eprintln!("button vk {vk} -> key {key} down={down}");
                    }
                    agents(m).keyboard.push(key, down);
                }
            }
        }
        let mut events: Vec<(Key, bool)> = win
            .get_keys_pressed(KeyRepeat::No)
            .into_iter()
            .map(|k| (k, true))
            .collect();
        events.extend(win.get_keys_released().into_iter().map(|k| (k, false)));
        for (k, down) in events {
            if debug {
                eprintln!(
                    "key {k:?} down={down} -> {:?}",
                    pc_key(k).and_then(|p| keys.lookup(p))
                );
            }
            let Some(pk) = pc_key(k) else { continue };
            let Some((key, toggle)) = keys.lookup(pk) else {
                continue;
            };
            if toggle {
                // GVWMAIN reports a toggle key as held while its lock state is on
                if down {
                    let on = !toggled.remove(&key);
                    if on {
                        toggled.insert(key);
                    }
                    agents(m).keyboard.push(key, on);
                }
            } else {
                agents(m).keyboard.push(key, down);
            }
        }
        // losing the focus releases every key (no key-up events arrive while unfocused)
        let active = win.is_active();
        // GVWMAIN 0x9bfc: on activation the lock keys follow the host's lock state
        if active && !was_active {
            let host_locks = host_win.as_ref().and_then(|h| h.locks());
            for (i, lk) in [Key::CapsLock, Key::NumLock, Key::ScrollLock].into_iter().enumerate() {
                let Some((key, true)) = pc_key(lk).and_then(|p| keys.lookup(p)) else { continue };
                let on = host_locks.map_or(toggled.contains(&key), |l| l[i]);
                if on {
                    toggled.insert(key);
                } else {
                    toggled.remove(&key);
                }
                agents(m).keyboard.push(key, on);
            }
        }
        // Pilot moved the mouse: the host pointer follows while it is over the window
        if let Some((x, y)) = shared.borrow_mut().warp.take() {
            if let (Some(h), true, Some(_)) = (host_win.as_ref(), active, pointer) {
                let (wx, wy) = view.to_window(x.max(0) as usize * scale, y.max(0) as usize * scale);
                h.warp(wx, wy);
            }
        }
        for f in std::mem::take(&mut shared.borrow().drag.borrow_mut().dropped_out) {
            eprintln!("dragged out of GlobalView: {f}");
        }
        if let Some(f) = shared.borrow_mut().beep.take() {
            beeper.set(f);
        }
        if was_active && !active {
            agents(m).keyboard.release_all();
            for (i, b) in buttons.iter_mut().enumerate() {
                if std::mem::take(b) {
                    let k = PcKey {
                        vk: [1, 2, 4][i],
                        scan: 0,
                        extended: false,
                    };
                    if let Some((key, _)) = keys.lookup(k) {
                        agents(m).keyboard.push(key, false);
                    }
                }
            }
        }
        was_active = active;
        // display
        screen.render(m);
        display::upscale(
            &screen.pixels,
            screen.width,
            screen.height,
            scale,
            &mut scaled,
        );
        let (ww, wh) = client_size(&win, host_win.as_ref());
        view.compose(&scaled, screen.width * scale, screen.height * scale, &mut frame_buf, ww, wh);
        win.update_with_buffer(&frame_buf, ww, wh).map_err(|e| e.to_string())?;
        let mp = shared.borrow().mp;
        if mp != last_mp {
            last_mp = mp;
            win.set_title(&if mp >= 8000 {
                "GlobalView".to_string()
            } else {
                format!("GlobalView - {mp:04}")
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_drive_mappings_are_unset() {
        let dir = std::env::temp_dir().join(format!("gvwin-drives-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(gvwin::frontend::settings::FILE_NAME), "[drives]\nA = \"\"\nB = \"/tmp\"\n").unwrap();
        let cfg = Config::from_args(&["--dir".into(), dir.to_string_lossy().into_owned()]).unwrap();
        let d = drives(&cfg);
        assert!(!d.drives().contains(&'A'));
        assert!(d.drives().contains(&'B'));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
