//! GVWin as a UEFI application: GVWMAIN's role on a bare PC. The GlobalView files are read
//! from (and the virtual disk written to) the FAT volume the program was started from,
//! normally the EFI system partition; the workspace fills the screen in byte colour.
//!
//! ESP layout (see docs/baremetal.md): `\EFI\BOOT\BOOTX64.EFI` (this program) and a `\GVWIN`
//! directory holding config.toml, GVWIN.GRM, KEYBD.DAT and GVWIN001.DSK, as C:\GVWIN did.
use crate::dialog::Dialog;
use crate::efi;
use crate::font::Font;
use crate::input::{usb::UsbMode, Event, Inputs, Policy};
use crate::keymap::{self, sc};
use crate::screen::{Cursor, Screen};
use crate::video::{self, Gop};
use gvwin::frontend::config::Config;
use gvwin::frontend::display::DisplayKind;
use gvwin::frontend::keyboard::{KeyTable, PcKey};
use gvwin::hostsvc::{
    self,
    window::{self, WinAction, WinCtl, WindowService},
};
use mesa::agents::{io_region_pages, AgentConfig, DisplayAgent, GuamAgents, Host, StreamService};
use mesa::boot::BootDevice;
use mesa::clock::Instant;
use mesa::mem::Memory;
use mesa::{snapshot, Ex, Machine, StopReason};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Default)]
struct Shared {
    mp: u16,
    warp: Option<(i16, i16)>,
    beep: Option<u16>,
    win: Rc<RefCell<WinCtl>>,
    printer: Vec<u8>,
    jobs: Vec<Vec<u8>>,
    boot_file: Option<Vec<u8>>,
    /// a help file the help service opened, for the front end to show
    help: Option<gvwin::helpview::viewer::Viewer>,
    /// the About box (Help menu > About GV Win)
    about: Option<gvwin::helpview::about::About>,
}

/// The clipboard of CUTPASTE: there is no other program to exchange with, but GlobalView
/// windows can still cut and paste through it.
#[derive(Default)]
struct MemoryClipboard {
    text: Option<Vec<u8>>,
    dib: Option<Vec<u8>>,
}

struct SharedClipboard(Rc<RefCell<MemoryClipboard>>);

impl hostsvc::cutpaste::Clipboard for SharedClipboard {
    fn get_text(&mut self) -> Result<Vec<u8>, u32> {
        self.0.borrow().text.clone().ok_or(6)
    }
    fn set_text(&mut self, ansi: &[u8]) -> Result<(), u32> {
        let mut c = self.0.borrow_mut();
        c.text = Some(ansi.to_vec());
        c.dib = None;
        Ok(())
    }
    fn get_dib(&mut self) -> Result<Vec<u8>, u32> {
        self.0.borrow().dib.clone().ok_or(6)
    }
    fn set_dib(&mut self, dib: &[u8]) -> Result<(), u32> {
        let mut c = self.0.borrow_mut();
        c.dib = Some(dib.to_vec());
        c.text = None;
        Ok(())
    }
}

struct UefiHost {
    shared: Rc<RefCell<Shared>>,
    drives: hostsvc::dospath::Drives,
    install_dir: String,
    install_file: hostsvc::install::Shared,
    clipboard: Rc<RefCell<MemoryClipboard>>,
    /// the GVWin directory: the Word-for-Word filter DLLs, and TEMP for their scratch files
    gvwin_dir: PathBuf,
    /// what PC File Access deletes and replaces
    keep: hostsvc::keep::Keep,
    /// GVWIN.HLP and GVSYSMSG.HLP
    help_files: (PathBuf, PathBuf),
    /// what the About box shows
    about: gvwin::helpview::about::AboutInfo,
}

/// GVWHELP's WinHelp calls: the help file opens in a panel over the workspace.
fn open_help(shared: &Rc<RefCell<Shared>>, req: hostsvc::help::HelpRequest, about: &gvwin::helpview::about::AboutInfo, dir: &Path) -> bool {
    use hostsvc::help::HelpRequest;
    let (path, context) = match req {
        HelpRequest::Index(p) => (p, None),
        HelpRequest::Context(p, c) => (p, Some(c)),
        // GVWHELP's "GuamAboutBox" dialog: this port's About box
        HelpRequest::About(_) => {
            return match gvwin::helpview::about::About::open(about, dir) {
                Ok(a) => {
                    shared.borrow_mut().about = Some(a);
                    true
                }
                Err(e) => {
                    eprintln!("about: {e}");
                    false
                }
            };
        }
        // the tutorial was a Windows program (ToolBook)
        HelpRequest::Tutorial(_) => return false,
    };
    match gvwin::helpview::viewer::Viewer::open(&path, context) {
        Ok(v) => {
            shared.borrow_mut().help = Some(v);
            true
        }
        Err(e) => {
            eprintln!("help: {e}");
            false
        }
    }
}

impl Host for UefiHost {
    fn stream_service(&mut self, server: u32) -> Option<Box<dyn StreamService>> {
        match server {
            hostsvc::server::PCFILE => Some(Box::new(hostsvc::pcfile::PcFileService::new(
                self.drives.clone(),
                self.keep.clone(),
            ))),
            hostsvc::server::CUTPASTE => Some(Box::new(hostsvc::cutpaste::CutPasteService::new(
                Box::new(SharedClipboard(self.clipboard.clone())),
            ))),
            hostsvc::server::WINDOW => Some(Box::new(WindowService::new(
                self.shared.borrow().win.clone(),
            ))),
            hostsvc::server::INSTALL => Some(Box::new(hostsvc::install::InstallService::new(
                self.drives.clone(),
                &self.install_dir,
                self.install_file.clone(),
            ))),
            hostsvc::server::HELP => {
                let shared = self.shared.clone();
                let (about, dir) = (self.about.clone(), self.gvwin_dir.clone());
                Some(Box::new(hostsvc::help::HelpService::new(
                    self.help_files.0.clone(),
                    self.help_files.1.clone(),
                    String::new(),
                    Box::new(move |req| open_help(&shared, req, &about, &dir)),
                )))
            }
            hostsvc::mslink::SERVER => Some(Box::new(hostsvc::mslink::MsLink::with_scratch(self.gvwin_dir.clone(), self.gvwin_dir.join("TEMP")))),
            hostsvc::admin::BOOT_SERVER => self
                .shared
                .borrow_mut()
                .boot_file
                .take()
                .map(|f| Box::new(hostsvc::admin::BootStream::new(f)) as Box<dyn StreamService>),
            _ => None,
        }
    }
    fn maintenance_panel(&mut self, code: u16) {
        let mut sh = self.shared.borrow_mut();
        // the germ alternates 0910 / 0920 for every boot file page it reads
        if code != sh.mp && !matches!(code, 910 | 920) {
            eprintln!("MP {code:04}");
        }
        sh.mp = code;
    }
    fn warp_mouse(&mut self, x: i16, y: i16) {
        self.shared.borrow_mut().warp = Some((x, y));
    }
    fn beep(&mut self, freq: u16) {
        self.shared.borrow_mut().beep = Some(freq);
    }
    fn print_open(&mut self) -> bool {
        self.shared.borrow_mut().printer.clear();
        true
    }
    fn print_data(&mut self, data: &[u8]) -> bool {
        self.shared.borrow_mut().printer.extend_from_slice(data);
        true
    }
    fn print_close(&mut self) -> bool {
        let mut sh = self.shared.borrow_mut();
        let job = std::mem::take(&mut sh.printer);
        sh.jobs.push(job);
        true
    }
}

fn agents(m: &mut Machine) -> &mut GuamAgents {
    m.agents
        .as_mut()
        .unwrap()
        .as_any()
        .downcast_mut::<GuamAgents>()
        .unwrap()
}

/// config.toml `[uefi]` (bare metal only), as the rest of this file uses it.
struct Settings {
    input: Policy,
    usb: UsbMode,
    force_ps2: bool,
    no_ps2: bool,
    mouse_speed: i32,
    on_exit: String,
    rtc_offset_minutes: i64,
    screen: Option<(u32, u32)>,
}

impl Settings {
    fn from(cfg: &Config) -> Settings {
        use gvwin::frontend::settings::{InputPolicy, OnExit, Ps2, UsbMode as ConfigUsbMode};
        let u = &cfg.settings.uefi;
        Settings {
            input: match u.input {
                InputPolicy::Auto => Policy::Auto,
                InputPolicy::Firmware => Policy::Firmware,
            },
            usb: match u.usb {
                ConfigUsbMode::Off => UsbMode::Off,
                ConfigUsbMode::Async => UsbMode::Async,
                ConfigUsbMode::Poll => UsbMode::Poll,
                ConfigUsbMode::PollOnChange => UsbMode::PollOnChange,
                ConfigUsbMode::Auto => crate::input::usb::auto_mode(),
            },
            force_ps2: u.ps2 == Ps2::Force,
            no_ps2: u.ps2 == Ps2::Off,
            mouse_speed: u.mouse_speed as i32,
            on_exit: match u.on_exit {
                OnExit::Shutdown => "shutdown",
                OnExit::Reboot => "reboot",
                OnExit::Firmware => "firmware",
            }
            .into(),
            rtc_offset_minutes: u.rtc_offset_minutes,
            screen: gvwin::frontend::settings::nonempty(&u.screen).and_then(gvwin::frontend::settings::parse_size),
        }
    }
}

/// The GVWin directory: `\GVWIN` on the boot volume, else the program's own directory, else
/// the root, whichever holds the germ.
fn find_gvwin_dir() -> PathBuf {
    let mut cands = vec![PathBuf::from("\\GVWIN")];
    if let Ok(d) = std::env::current_dir() {
        cands.push(d);
    }
    cands.push(PathBuf::from("\\"));
    cands
        .iter()
        .find(|d| crate::payload::installed(d) || d.join("GVWIN.GRM").exists())
        .cloned()
        .unwrap_or_else(|| cands[0].clone())
}

/// Set up `dir` from gvwin-data.tar.xz when it holds no installation yet (the first boot after
/// the EFI folder and the archive were copied onto the ESP), like the packaged desktop builds.
fn first_boot(dir: &Path) -> Result<(), String> {
    if crate::payload::installed(dir) {
        return Ok(());
    }
    let Some(archive) = crate::payload::find(dir) else { return Ok(()) };
    let total = std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(1).max(1);
    console_message(&format!("GlobalView: setting up {} from {} ...", dir.display(), archive.display()));
    let mut shown = 0;
    let n = crate::payload::unpack(&archive, dir, |done| {
        let pct = done * 100 / total;
        if pct >= shown + 10 {
            shown = pct;
            console_message(&format!("  {pct}%"));
        }
    })
    .map_err(|e| format!("unpacking {}: {e}", archive.display()))?;
    if !crate::payload::installed(dir) {
        return Err(format!("{}: the archive has no settings (config.toml) or disk", archive.display()));
    }
    // on a PC the workspace is the screen (GVWin's default), not the desktop builds' window;
    // an archive with GVWIN.INI only is converted here
    use gvwin::frontend::settings;
    let mut loaded = settings::load(dir)?;
    if loaded.settings.display.width.is_some() || loaded.settings.display.height.is_some() || loaded.migrated {
        loaded.settings.display.width = None;
        loaded.settings.display.height = None;
        std::fs::write(&loaded.path, settings::render(&loaded.settings)).map_err(|e| format!("{}: {e}", loaded.path.display()))?;
    }
    eprintln!("first boot: {n} files from {} into {}", archive.display(), dir.display());
    Ok(())
}

/// Show a message on the firmware's console (before the workspace exists, or after a failure).
pub fn console_message(text: &str) {
    let out = crate::log::console();
    let w = efi::wide(&format!("\r\n{}\r\n", text.replace('\n', "\r\n")));
    // SAFETY: the firmware's ConOut with a NUL-terminated string.
    unsafe {
        ((*out).set_attribute)(out, 0x0f);
        ((*out).output_string)(out, w.as_ptr());
        ((*out).set_attribute)(out, 0x07);
    }
}

/// Wait until a key is pressed on the console (or `secs` pass).
fn wait_key(secs: usize) {
    // SAFETY: the system table's console input (Simple Text Input) is a valid protocol.
    unsafe {
        let st = efi::system_table();
        #[repr(C)]
        struct TextIn {
            reset: unsafe extern "efiapi" fn(*mut TextIn, bool) -> efi::Status,
            read: unsafe extern "efiapi" fn(*mut TextIn, *mut [u16; 2]) -> efi::Status,
        }
        let ci = (*st).con_in as *mut TextIn;
        if ci.is_null() {
            efi::stall(secs * 1_000_000);
            return;
        }
        ((*ci).reset)(ci, false);
        let mut k = [0u16; 2];
        for _ in 0..secs * 20 {
            if !efi::is_error(((*ci).read)(ci, &mut k)) {
                return;
            }
            efi::stall(50_000);
        }
    }
}

fn speaker(freq: u16) {
    use core::arch::asm;
    // SAFETY: the PC speaker: PIT channel 2 (ports 0x42 / 0x43) gated through port 0x61.
    unsafe {
        let inb = |p: u16| -> u8 {
            let v: u8;
            asm!("in al, dx", out("al") v, in("dx") p, options(nomem, nostack));
            v
        };
        let outb =
            |p: u16, v: u8| asm!("out dx, al", in("dx") p, in("al") v, options(nomem, nostack));
        if freq == 0 {
            outb(0x61, inb(0x61) & !3);
        } else {
            let div = (1_193_182 / freq.max(19) as u32).min(0xffff);
            outb(0x43, 0xb6);
            outb(0x42, div as u8);
            outb(0x42, (div >> 8) as u8);
            outb(0x61, inb(0x61) | 3);
        }
    }
}

thread_local! {
    /// Undo what was done to the firmware (input devices, console) when leaving abnormally.
    static CLEANUP: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

fn set_cleanup(f: Option<Box<dyn FnMut()>>) {
    CLEANUP.with(|c| *c.borrow_mut() = f);
}

fn run_cleanup() {
    // first what the firmware calls back into (USB callbacks and driver, timers): it must be
    // gone before the image is unloaded, and this needs no state that may be borrowed now
    emergency_stop();
    if let Some(mut f) = CLEANUP.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())) {
        f();
    }
}

/// Remove everything the firmware could call into in this image: USB transfers and driver,
/// the watchdog timer. Allocates nothing; safe to repeat.
fn emergency_stop() {
    crate::input::usb::shutdown();
    crate::checkpoints::shutdown();
}

static mut LOG_PATH: Option<PathBuf> = None;

/// A step of starting up: its code in the corner (with checkpoints on) and in the log, and
/// the log saved, so that a freeze before the workspace shows where it happened.
fn stage(code: u16) {
    crate::checkpoints::cp(code);
    eprintln!("stage {code:04x}");
    save_log();
}

/// Append what was logged since the last call to GVWIN.LOG.
fn save_log() {
    // SAFETY: LOG_PATH is set once before the emulator starts; single-threaded.
    let Some(p) = (unsafe { (&raw const LOG_PATH).as_ref().and_then(|p| p.clone()) }) else {
        return;
    };
    let text = crate::log::take_pending();
    if text.is_empty() {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
    {
        let _ = f.write_all(&text);
        let _ = f.sync_data();
    }
}

pub fn main() {
    crate::log::install();
    crate::rng::ensure();
    // SAFETY: SetWatchdogTimer(0) turns off the boot manager's 5-minute watchdog.
    unsafe {
        (efi::boot_services().set_watchdog_timer)(0, 0, 0, core::ptr::null());
    }
    // out of memory aborts without the panic hook: at least undo what would make the firmware
    // call into the unloaded image (and give the console back)
    std::alloc::set_alloc_error_hook(|_| {
        emergency_stop();
        crate::rng::remove();
        crate::log::restore();
    });
    std::panic::set_hook(Box::new(|info| {
        eprintln!("gvwin: {info}");
        run_cleanup();
        save_log();
        crate::rng::remove();
        crate::log::restore();
        console_message(&format!("GlobalView stopped: {info}"));
        wait_key(30);
    }));
    eprintln!("GVWin for UEFI {} ({})", env!("CARGO_PKG_VERSION"), env!("GVWIN_BUILD"));
    let result = run();
    emergency_stop();
    save_log();
    crate::rng::remove();
    crate::log::restore();
    let exit = match result {
        Ok(exit) => exit,
        Err(e) => {
            console_message(&format!(
                "GlobalView: {e}\n\nPress a key to return to the firmware."
            ));
            wait_key(60);
            return;
        }
    };
    match exit.as_str() {
        "reboot" | "restart" => unsafe {
            (efi::runtime_services().reset_system)(efi::RESET_COLD, 0, 0, core::ptr::null())
        },
        "firmware" | "return" | "exit" => {}
        _ => unsafe {
            (efi::runtime_services().reset_system)(efi::RESET_SHUTDOWN, 0, 0, core::ptr::null())
        },
    }
}

/// Runs GlobalView; Ok(what to do at the end: uefi.on_exit).
fn run() -> Result<String, String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--dir") {
        args.splice(
            0..0,
            [
                "--dir".to_string(),
                find_gvwin_dir().to_string_lossy().into_owned(),
            ],
        );
    }
    if args.iter().any(|a| a == "--inputtest") {
        return input_test();
    }
    if let Some(i) = args.iter().position(|a| a == "--nettest") {
        let secs = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(5);
        return net_test(args.get(i + 1).map(String::as_str), secs);
    }
    if let Some(i) = args.iter().position(|a| a == "--printtest") {
        return print_test(args.get(i + 1).map(String::as_str), args.get(i + 2).map(String::as_str));
    }
    let selftest = args.iter().any(|a| a == "--selftest");
    args.retain(|a| a != "--selftest");
    if let Some(dir) = args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1)).map(PathBuf::from) {
        first_boot(&dir)?;
    }
    let cfg = Config::from_args(&args)?;
    // SAFETY: single-threaded, set before anything reads it.
    unsafe { LOG_PATH = Some(cfg.gvwin_dir.join("GVWIN.LOG")) };
    eprintln!("GVWin directory {}", cfg.gvwin_dir.display());
    for w in &cfg.warnings {
        eprintln!("settings: {w}");
    }
    let settings = Settings::from(&cfg);
    if selftest {
        crate::selftest::run(&cfg.gvwin_dir, &cfg.spool_dir);
        save_log();
        // back to the shell that started it
        return Ok("firmware".into());
    }
    let germ = std::fs::read(&cfg.germ_path).map_err(|e| {
        format!("{}: {e}\nThe GVWin files belong in \\GVWIN on the EFI system partition (see docs/baremetal.md).", cfg.germ_path.display())
    })?;

    // the screen: uefi.screen, else a mode that holds display.width x height times
    // display.scale, else the mode the firmware set up; the workspace is the screen's size
    // (GVWin's default) unless the settings or --size give one
    let mut gop = Gop::open().ok_or("no graphics output (GOP)")?;
    crate::checkpoints::install(gop.as_ptr(), cfg.settings.uefi.checkpoints);
    stage(0x0001);
    // display.scale: a whole number, or auto (2 on 4K screens: about 1920x1080 or more of
    // workspace at each step)
    let auto_scale = cfg.settings.display.scale == gvwin::frontend::settings::Scale::Auto;
    let mut scale = cfg.scale.max(1);
    let ws_ini = match (cfg.settings.display.width, cfg.settings.display.height) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    let ws_req = if args.iter().any(|a| a == "--size") {
        Some((cfg.width as u32, cfg.height as u32))
    } else {
        ws_ini
    };
    let modes = gop.modes();
    eprintln!(
        "gop: modes {}",
        modes.iter().map(|m| format!("{}x{}", m.1, m.2)).collect::<Vec<_>>().join(" ")
    );
    let want = settings
        .screen
        .or(ws_req.map(|(w, h)| (w * scale as u32, h * scale as u32)));
    if let Some(n) = video::choose_mode(&modes, want) {
        if n != gop.current() && !gop.set_mode(n) {
            eprintln!("gop: mode {n} could not be set");
        }
    }
    let (sw, sh) = gop.size();
    crate::checkpoints::describe();
    stage(0x0002);
    if auto_scale {
        scale = (sw / 1600).min(sh / 900).max(1);
    }
    let (mut ww, mut wh) = ws_req
        .map(|(w, h)| (w as usize, h as usize))
        .unwrap_or((sw / scale, sh / scale));
    ww = ww.clamp(64, sw / scale);
    wh = wh.clamp(64, sh / scale);
    eprintln!(
        "screen {sw}x{sh}, workspace {ww}x{wh} x{scale}, {}",
        if cfg.color {
            "256 colours"
        } else {
            "monochrome"
        }
    );

    let display_type: u16 = if cfg.color { 2 } else { 0 };
    let dpages = DisplayAgent::pages_for(display_type, ww as u16, wh as u16);
    let mut m = Machine::new(Memory::new(
        cfg.real_pages,
        cfg.virtual_pages,
        dpages,
        io_region_pages(),
    ));
    let shared = Rc::new(RefCell::new(Shared::default()));
    stage(0x0003);
    // PC File Access: C: is the boot volume, the other volumes as [drives] says
    let drives = {
        let vols = crate::volumes::list();
        for (i, v) in vols.iter().enumerate() {
            eprintln!("volume FS{i}: {:?} {}{}", v.label, v.root.display(), if v.boot { " (boot)" } else { "" });
        }
        let v = crate::volumes::drives(&cfg.settings.drives, &vols);
        for (c, p) in &v {
            eprintln!("drive {c}: {}", p.display());
        }
        hostsvc::dospath::Drives::new(v)
    };
    let install_dir = if cfg.boot_from == "stream" {
        drives
            .dos(&cfg.gvwin_dir)
            .unwrap_or_else(|| "C:\\GVWIN".into())
    } else {
        cfg.settings.files.package_dir.clone()
    };
    // the network: Ethernet frames directly on the interface (GVWin's NDIS / ODI; the desktop
    // builds' PCap), or Dodo's NetHub over TCP/IP. Without machine.processor_id the
    // workstation takes the Ethernet card's address, as GVWin did.
    use gvwin::frontend::settings::{nonempty, NetworkType};
    let netcfg = &cfg.settings.network;
    let id_set = cfg.settings.processor_id().is_some();
    let id_bytes = |id: [u16; 3]| -> [u8; 6] {
        let mut b = [0u8; 6];
        for i in 0..3 {
            b[2 * i..2 * i + 2].copy_from_slice(&id[i].to_be_bytes());
        }
        b
    };
    stage(0x0004);
    let mut net: Option<Box<dyn mesa::agents::NetDevice>> = None;
    let mut net_stack: Option<crate::netstack::Shared> = None;
    let mut processor_id = cfg.processor_id;
    match netcfg.kind {
        NetworkType::Ethernet => match crate::net::open(id_set.then(|| id_bytes(cfg.processor_id))) {
            Ok((dev, mac)) => {
                if !id_set {
                    processor_id = [u16::from_be_bytes([mac[0], mac[1]]), u16::from_be_bytes([mac[2], mac[3]]), u16::from_be_bytes([mac[4], mac[5]])];
                }
                net = Some(Box::new(dev));
            }
            Err(e) => eprintln!("net: {e}; running without a network"),
        },
        NetworkType::NetHub => {
            let ip = match nonempty(&netcfg.address).map(crate::nethub::parse_cidr) {
                None => Ok(None),
                Some(Some((address, mask))) => Ok(Some(crate::netstack::Ipv4Config { address, mask, gateway: nonempty(&netcfg.gateway).and_then(crate::nethub::parse_ip) })),
                Some(None) => Err(format!("network.address = \"{}\": not an IPv4 address with a prefix length, like 192.168.1.50/24", netcfg.address.as_deref().unwrap_or(""))),
            };
            match (netcfg.nethub_address(), ip) {
                (Err(e), _) | (_, Err(e)) => eprintln!("net: {e}; running without a network"),
                (Ok((host, port)), Ok(ip)) => match crate::nethub::parse_ip(&host) {
                    None => eprintln!("net: network.nethub = \"{host}:{port}\": an IPv4 address is needed on bare metal; running without a network"),
                    Some(addr) => match crate::net::open(None).and_then(|(link, mac)| crate::nethub::connect(Box::new(link), mac, ip, addr, port)) {
                        Ok(hub) => {
                            net_stack = Some(hub.stack());
                            net = Some(Box::new(hub));
                        }
                        Err(e) => eprintln!("net: {e}; running without a network"),
                    },
                },
            }
        }
        NetworkType::None => {}
    }
    let printer = net_printer(&cfg, net_stack);
    let acfg = AgentConfig {
        disk_path: cfg.disk_path.clone(),
        processor_id,
        display_type,
        width: ww as u16,
        height: wh as u16,
        gmt_offset_secs: -settings.rtc_offset_minutes * 60,
    };
    let host = UefiHost {
        shared: shared.clone(),
        drives,
        install_dir,
        install_file: Default::default(),
        clipboard: Default::default(),
        gvwin_dir: cfg.gvwin_dir.clone(),
        keep: hostsvc::keep::Keep::new(&cfg.gvwin_dir, cfg.settings.files.keep_deleted),
        help_files: (cfg.help_file.clone(), cfg.help_sysmsg_file.clone()),
        about: {
            let mut a = gvwin::helpview::about::AboutInfo::from_config(&cfg, "bare metal, x86-64 UEFI");
            a.workspace = (ww, wh);
            a
        },
    };
    stage(0x0005);
    let mut ga = GuamAgents::new(&mut m, &acfg, Box::new(host))
        .map_err(|e| format!("{}: {e}", cfg.disk_path.display()))?;
    if let Some(n) = net {
        ga.network.device = Some(n);
    }
    m.agents = Some(Box::new(ga));
    m.display_type = display_type;
    stage(0x0006);
    if !resume(&cfg, &mut m, ww, wh) {
        m.load_germ(&germ)?;
        let dev = match cfg.boot_from.as_str() {
            "stream" => BootDevice::Stream,
            "net" => BootDevice::Ethernet,
            "floppy" => return Err("booting from a floppy (/l=floppy) is not supported".into()),
            _ => BootDevice::Disk,
        };
        if dev == BootDevice::Stream {
            let f = cfg.gvwin_dir.join("NSINSTLR.DAT");
            shared.borrow_mut().boot_file =
                Some(std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?);
        }
        m.set_boot_request(dev, &cfg.boot_switches);
        m.start().map_err(|e| format!("start: {e:?}"))?;
    }
    if let Some(p) = &cfg.floppy_image {
        match mesa::agents::FloppyImage::open(p) {
            Ok(img) => {
                let mut fl = std::mem::take(&mut agents(&mut m).floppy);
                fl.load(&mut m, img);
                agents(&mut m).floppy = fl;
            }
            Err(e) => eprintln!("floppy: {e}"),
        }
    }
    let keys = std::fs::read_to_string(cfg.gvwin_dir.join("KEYBD.DAT"))
        .map(|t| KeyTable::parse(&t))
        .unwrap_or_else(|_| KeyTable::builtin());

    stage(0x0007);
    let font = Font::from_firmware().unwrap_or_else(|| {
        eprintln!("font: no firmware font; dialogs without text");
        Font::blank()
    });
    let ps2 = if settings.no_ps2 {
        Some(false)
    } else if settings.force_ps2 {
        Some(true)
    } else {
        None
    };
    stage(0x0008);
    let inputs = Inputs::open(settings.input, ps2, settings.usb);
    stage(0x0009);
    let inputs = Rc::new(RefCell::new(inputs));
    {
        let i = inputs.clone();
        // try_borrow: a panic in the main loop happens while the loop holds the borrow (the
        // devices are then released by emergency_stop)
        set_cleanup(Some(Box::new(move || {
            if let Ok(mut i) = i.try_borrow_mut() {
                i.close();
            }
        })));
    }
    save_log();
    let mut ui = Ui {
        screen: Screen::new(ww, wh, scale, sw, sh),
        kind: DisplayKind::from_type(display_type),
        keys,
        font,
        shared,
        pointer: (ww as i32 / 2, wh as i32 / 2),
        acc: (0, 0),
        speed: settings.mouse_speed,
        down: HashSet::new(),
        swallowed: HashSet::new(),
        toggled: HashSet::new(),
        locks: [false; 3],
        dialog: None,
        dialog_opened: false,
        help: None,
        about: None,
        left_down: false,
        printer,
        jobs: 0,
    };
    let result = ui.run(&cfg, &mut m, &gop, &mut inputs.borrow_mut());
    agents(&mut m).disk.flush();
    speaker(0);
    set_cleanup(None);
    inputs.borrow_mut().close();
    ui.flush_print_jobs(&cfg);
    if let Some(p) = ui.printer.as_mut().filter(|p| p.busy()) {
        console_message(&format!("GlobalView: sending the print jobs to {} ...", p.target.describe()));
        for o in p.drain(Duration::from_secs(120)) {
            print_outcome(&cfg, o);
        }
    }
    result.map(|()| settings.on_exit)
}

/// `--inputtest` (from the UEFI shell): the keyboards and mice as GlobalView would use them,
/// each event shown on the console (and logged), without GlobalView. Esc three times, or a
/// minute without input, ends it.
fn input_test() -> Result<String, String> {
    if let Some(gop) = Gop::open() {
        crate::checkpoints::install(gop.as_ptr(), true);
        crate::checkpoints::describe();
    }
    console_message("Input test: press keys, move and click the mice. Esc three times ends it.");
    // on a panic the USB devices go back to the firmware through emergency_stop
    let mut inputs = Inputs::open(Policy::Auto, None, crate::input::usb::auto_mode());
    inputs.set_leds(false, false, true);
    let mut events = Vec::new();
    let (mut escapes, mut last) = (0, Instant::now());
    while escapes < 3 && last.elapsed() < Duration::from_secs(60) {
        crate::checkpoints::alive();
        events.clear();
        inputs.poll(&mut events);
        for e in &events {
            last = Instant::now();
            eprintln!("input: {e:?}");
            console_message(&format!("{e:?}"));
            if let Event::Key { scan: 1, down: true, .. } = e {
                escapes += 1;
            }
        }
        efi::stall(1000);
    }
    inputs.close();
    crate::checkpoints::shutdown();
    Ok("firmware".into())
}

/// `--nettest [a.b.c.d:port [seconds]]` (from the UEFI shell): the Ethernet interface as
/// GlobalView would use it, and with a NetHub address DHCP and the connection to the hub (a
/// frame sent every second for `seconds`, default 5, counting the frames that come back),
/// reported on the console; the interface is given back to the firmware afterwards.
fn net_test(hub: Option<&str>, secs: u64) -> Result<String, String> {
    let report = |m: &str| {
        eprintln!("nettest: {m}");
        console_message(m);
    };
    let (link, mac) = crate::net::open(None)?;
    report(&format!("interface {}", mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")));
    match hub.and_then(|h| h.split_once(':')).and_then(|(h, p)| Some((crate::nethub::parse_ip(h)?, p.parse::<u16>().ok()?))) {
        Some((host, port)) => match crate::nethub::connect(Box::new(link), mac, None, host, port) {
            Ok(mut n) => {
                use mesa::agents::NetDevice;
                // a frame to the hub every second, and whatever comes back
                let t = Instant::now();
                let (mut sent, mut frames, mut next) = (0u32, 0u32, Duration::ZERO);
                while t.elapsed() < Duration::from_secs(secs) {
                    if t.elapsed() >= next {
                        next += Duration::from_secs(1);
                        if n.send(&[0xff; 60]) {
                            sent += 1;
                        }
                    }
                    if n.recv().is_some() {
                        frames += 1;
                    }
                    efi::stall(1000);
                }
                report(&format!("connected to NetHub; {sent} frame(s) sent, {frames} received in {secs} s"));
            }
            Err(e) => report(&format!("NetHub: {e}")),
        },
        None => {
            drop(link);
            report("no NetHub address (a.b.c.d:port) given: the interface only");
        }
    }
    report("interface given back to the firmware");
    Ok("firmware".into())
}

/// `--printtest ipp://... | socket://... [file.pcl]` (from the UEFI shell): a test page (or
/// the file's PCL) to a network printer as GlobalView would send it, over the program's own
/// TCP/IP with an address by DHCP; the outcome on the console.
fn print_test(uri: Option<&str>, file: Option<&str>) -> Result<String, String> {
    let report = |m: &str| {
        eprintln!("printtest: {m}");
        console_message(m);
    };
    let target = crate::netprint::Target::parse(uri.ok_or("--printtest needs a printer address: ipp://a.b.c.d/printers/NAME or socket://a.b.c.d")?)?;
    let pcl = match file {
        Some(f) => std::fs::read(f).map_err(|e| format!("{f}: {e}"))?,
        None => test_page(),
    };
    let pdf = gvwin::pcl2pdf::convert(&pcl);
    let (link, mac) = crate::net::open(None)?;
    let stack = crate::nethub::start(Box::new(link), mac, None)?;
    let mut p = crate::netprint::NetPrinter::new(stack, target);
    report(&format!("sending {} bytes of PCL ({} of PDF) to {}", pcl.len(), pdf.len(), p.target.describe()));
    p.submit(crate::netprint::Job { name: "GVWin test page".into(), pcl, pdf });
    for o in p.drain(Duration::from_secs(180)) {
        match o.result {
            Ok(what) => report(&format!("printed ({what})")),
            Err(why) => report(&format!("not printed: {why}")),
        }
    }
    drop(p);
    report("interface given back to the firmware");
    Ok("firmware".into())
}

/// A LaserJet test page: text in the printer's default font, a heading in a larger one.
fn test_page() -> Vec<u8> {
    let mut v = b"\x1bE\x1b&l0O\x1b&a2R\x1b(s1p18v0s3b4148T".to_vec();
    v.extend_from_slice(b"GVWin network printing\r\n\x1b(s0p10h12v0s0b3T\r\n");
    for line in [
        "This page came from GlobalView for UEFI, sent over the network",
        "by the program's own TCP/IP stack.",
        "",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789",
    ] {
        v.extend_from_slice(line.as_bytes());
        v.extend_from_slice(b"\r\n");
    }
    v.extend_from_slice(b"\x0c\x1bE");
    v
}

/// What a dialog is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Terminate,
    Message,
}

struct Ui {
    screen: Screen,
    kind: DisplayKind,
    keys: KeyTable,
    font: Font,
    shared: Rc<RefCell<Shared>>,
    /// the pointer in workspace pixels, and the sub-pixel remainder of relative motion
    pointer: (i32, i32),
    acc: (i32, i32),
    speed: i32,
    /// PC keys down (key repeat is dropped: Pilot sees key states)
    down: HashSet<(u8, bool)>,
    /// PC keys whose release is not passed on (front-end shortcuts)
    swallowed: HashSet<(u8, bool)>,
    /// GlobalView lock keys that are on (Caps Lock = LOCK)
    toggled: HashSet<u8>,
    /// Scroll, Num, Caps Lock lights
    locks: [bool; 3],
    dialog: Option<(Dialog, Purpose)>,
    /// a dialog was opened: GlobalView no longer gets input, so nothing stays held down
    dialog_opened: bool,
    /// print.mode = "direct" with a printer address: jobs go there (else to the spool)
    printer: Option<crate::netprint::NetPrinter>,
    /// print jobs so far (their names)
    jobs: u32,
    /// the help viewer, over the workspace
    help: Option<gvwin::helpview::viewer::Panel>,
    about: Option<gvwin::helpview::about::About>,
    left_down: bool,
}

impl Ui {
    fn run(
        &mut self,
        cfg: &Config,
        m: &mut Machine,
        gop: &Gop,
        inputs: &mut Inputs,
    ) -> Result<(), String> {
        inputs.set_leds(false, false, false);
        let mut events = Vec::new();
        let mut last_full = Instant::now();
        // the last frame shown (the pointer moves at most 60 times a second)
        let mut last_frame = Instant::now();
        let mut last_flush = Instant::now();
        let mut last_log = Instant::now();
        let mut last_input = Instant::now();
        let mut flushed_writes = 0u64;
        let mut last_writes = (0u64, Instant::now());
        let mut last_cursor: Option<(Cursor, i32, i32)> = None;
        let mut close_sent: Option<Instant> = None;
        let mut heart = 0u32;
        loop {
            // short slices: input is read and the pointer drawn between them (the machine
            // runs as much as before, in smaller pieces)
            crate::checkpoints::cp(0x0200);
            if !run_slice(cfg, m, Duration::from_millis(4))? {
                return Ok(());
            }
            crate::checkpoints::cp(0x0300);
            events.clear();
            inputs.poll(&mut events);
            if !events.is_empty() {
                last_input = Instant::now();
            }
            for (ei, &e) in events.iter().enumerate() {
                crate::checkpoints::cp(0x0900 + ei.min(0xff) as u16);
                match self.event(m, e, inputs) {
                    Some(Action::Close) => {
                        request_close(m, &self.shared);
                        close_sent = Some(Instant::now());
                    }
                    Some(Action::Terminate) => self.open_dialog(
                        Dialog::new(
                            window::TERMINATE_CAPTION,
                            window::TERMINATE_TEXT,
                            vec!["OK", "Cancel"],
                        ),
                        Purpose::Terminate,
                    ),
                    Some(Action::Quit) => return Ok(()),
                    None => {}
                }
                crate::checkpoints::cp(0x0a00);
            }
            heart = heart.wrapping_add(1);
            crate::checkpoints::alive();
            if heart % 32 == 0 {
                crate::checkpoints::cp(0x0100 + (heart / 32 % 0x40) as u16);
            }
            // nothing in Pilot took a close request: offer Terminate
            if close_sent.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
                close_sent = None;
                if self.shared.borrow().win.borrow().connections == 0 && self.dialog.is_none() {
                    self.open_dialog(
                        Dialog::new(
                            window::TERMINATE_CAPTION,
                            window::TERMINATE_TEXT,
                            vec!["OK", "Cancel"],
                        ),
                        Purpose::Terminate,
                    );
                }
            }
            // window control: GlobalView's own requests
            let acts: Vec<WinAction> =
                std::mem::take(&mut self.shared.borrow().win.borrow_mut().actions);
            for a in acts {
                match a {
                    WinAction::SetState(st) => {
                        self.shared.borrow().win.borrow_mut().size_changed(st)
                    }
                    WinAction::Terminate => self.open_dialog(
                        Dialog::new(
                            window::TERMINATE_CAPTION,
                            window::TERMINATE_TEXT,
                            vec!["OK", "Cancel"],
                        ),
                        Purpose::Terminate,
                    ),
                    WinAction::Message(text, caption) => {
                        self.open_dialog(Dialog::new(&caption, &text, vec!["OK"]), Purpose::Message)
                    }
                }
            }
            open_notifications(m, &self.shared);
            if let Some(a) = self.shared.borrow_mut().about.take() {
                self.about = Some(a);
                self.dialog_opened = true;
            }
            if let Some(v) = self.shared.borrow_mut().help.take() {
                self.help = Some(gvwin::helpview::viewer::Panel::new(v));
                self.dialog_opened = true;
            }
            if std::mem::take(&mut self.dialog_opened) {
                agents(m).keyboard.release_all();
            }
            if let Some((x, y)) = self.shared.borrow_mut().warp.take() {
                self.pointer = (
                    x.clamp(0, self.screen.width as i16 - 1) as i32,
                    y.clamp(0, self.screen.height as i16 - 1) as i32,
                );
                agents(m)
                    .mouse
                    .pointer(self.pointer.0 as i16, self.pointer.1 as i16);
            }
            if let Some(f) = self.shared.borrow_mut().beep.take() {
                speaker(f);
            }
            self.flush_print_jobs(cfg);
            if let Some(p) = self.printer.as_mut() {
                for o in p.pump() {
                    if let Some(why) = print_outcome(cfg, o) {
                        self.open_dialog(Dialog::new("Printing", &why, vec!["OK"]), Purpose::Message);
                    }
                }
            }
            // the screen: the display bitmap's changed rows about 30 times a second, the
            // pointer whenever it moves (the loop comes round every few milliseconds)
            let cursor = self.cursor(m);
            let full = last_full.elapsed() >= Duration::from_millis(33);
            let pointer_due = Some(cursor) != last_cursor && last_frame.elapsed() >= Duration::from_micros(16_600);
            if full || pointer_due {
                last_frame = Instant::now();
                let mut changed = None;
                if full {
                    last_full = Instant::now();
                    m.mem.display_words(&mut self.screen.words);
                    let a = agents(m);
                    let (stride, lut, invert) = (a.display.words_per_line(), a.display.clt, a.display.complemented);
                    changed = self.screen.convert(self.kind, stride, &lut, invert);
                }
                let overlaid = self.dialog.is_some() || self.help.is_some() || self.about.is_some();
                let mut about = self.about.as_mut();
                let dialog = self.dialog.as_ref().map(|d| &d.0);
                let help = self.help.as_mut();
                let font = &self.font;
                let mut help = help;
                let mut draw = |buf: &mut [u32], w: usize, h: usize| {
                    if let Some(a) = about.as_mut() {
                        a.draw_over(buf, w, (w, h));
                    }
                    if let Some(p) = help.as_mut() {
                        p.draw_over(buf, w, (w, h));
                    }
                    if let Some(d) = dialog {
                        d.draw(buf, w, h, font);
                    }
                };
                self.screen.frame(gop, Some(cursor), if overlaid { Some(&mut draw) } else { None }, changed);
                last_cursor = Some(cursor);
            }
            // the disk to the medium a moment after GlobalView stops writing (the firmware's
            // FAT driver keeps written data in its cache until then). Writing to the medium
            // stops everything for a while (a tenth of a second for a line of the log on a
            // USB stick), so both this and the log wait for a pause in the input, within
            // limits: the pointer does not stop in the middle of a movement
            let quiet = last_input.elapsed() > Duration::from_millis(300);
            let w = agents(m).disk.writes;
            if w != last_writes.0 {
                last_writes = (w, Instant::now());
            }
            if w != flushed_writes
                && ((last_writes.1.elapsed() > Duration::from_secs(1) && (quiet || last_writes.1.elapsed() > Duration::from_secs(4)))
                    || last_flush.elapsed() > Duration::from_secs(10))
            {
                agents(m).disk.flush();
                flushed_writes = w;
                last_flush = Instant::now();
            }
            if last_log.elapsed() > Duration::from_secs(2) && (quiet || last_log.elapsed() > Duration::from_secs(10)) {
                last_log = Instant::now();
                save_log();
            }
        }
    }

    fn open_dialog(&mut self, d: Dialog, p: Purpose) {
        if self.dialog.is_none() {
            self.dialog = Some((d, p));
            self.dialog_opened = true;
        }
    }

    fn cursor(&self, m: &mut Machine) -> (Cursor, i32, i32) {
        let (x, y) = self.pointer;
        if self.dialog.is_some() || self.help.is_some() || self.about.is_some() {
            return (Cursor::Arrow, x, y);
        }
        let a = agents(m);
        match a.display.mp_cursor {
            Some(mp) => (Cursor::Mp(mp), x, y),
            None => (
                Cursor::Pilot {
                    pattern: a.display.cursor,
                    ink: if a.display.complemented { 0xffffff } else { 0 },
                },
                x,
                y,
            ),
        }
    }

    fn push_pc(&self, m: &mut Machine, k: PcKey, down: bool) {
        if let Some((key, _)) = self.keys.lookup(k) {
            agents(m).keyboard.push(key, down);
        }
    }

    fn event(&mut self, m: &mut Machine, e: Event, inputs: &mut Inputs) -> Option<Action> {
        let (w, h) = (self.screen.width as i32, self.screen.height as i32);
        match e {
            Event::Move { dx, dy } => {
                self.acc.0 += dx * self.speed;
                self.acc.1 += dy * self.speed;
                let (mx, my) = (self.acc.0 / 100, self.acc.1 / 100);
                self.acc = (self.acc.0 % 100, self.acc.1 % 100);
                self.pointer = (
                    (self.pointer.0 + mx).clamp(0, w - 1),
                    (self.pointer.1 + my).clamp(0, h - 1),
                );
                if self.about.is_some() {
                    return self.about_mouse();
                }
                if self.help.is_some() {
                    return self.help_mouse(false);
                }
                agents(m)
                    .mouse
                    .pointer(self.pointer.0 as i16, self.pointer.1 as i16);
            }
            Event::Abs { x, y } => {
                let (sw, sh) = self.screen.screen_size();
                let (sx, sy) = ((x as i64 * sw as i64) >> 16, (y as i64 * sh as i64) >> 16);
                let p = self.screen.to_workspace(sx, sy);
                self.pointer = p;
                if self.about.is_some() {
                    return self.about_mouse();
                }
                if self.help.is_some() {
                    return self.help_mouse(false);
                }
                agents(m).mouse.pointer(p.0 as i16, p.1 as i16);
            }
            Event::Wheel { notches } => {
                // the help viewer scrolls; GlobalView has no wheel
                if self.dialog.is_none() {
                    if let Some(p) = self.help.as_mut() {
                        let (w, h) = (self.screen.width, self.screen.height);
                        let point = Some((self.pointer.0 as f32, self.pointer.1 as f32));
                        p.mouse((w, h), point, self.left_down, false, notches as f32);
                    }
                }
            }
            Event::Button { index, down } => {
                let pressed = index == 0 && down && !self.left_down;
                if index == 0 {
                    self.left_down = down;
                }
                if self.about.is_some() && self.dialog.is_none() {
                    return self.about_mouse();
                }
                if self.help.is_some() && self.dialog.is_none() {
                    return self.help_mouse(pressed);
                }
                if let Some((d, purpose)) = &self.dialog {
                    if index == 0 && down {
                        if let Some(b) = d.hit(
                            self.screen.width,
                            self.screen.height,
                            &self.font,
                            self.pointer.0,
                            self.pointer.1,
                        ) {
                            let p = *purpose;
                            return self.close_dialog(b, p);
                        }
                    }
                    return None;
                }
                let vk = [1, 2, 4][index.min(2)];
                self.push_pc(
                    m,
                    PcKey {
                        vk,
                        scan: 0,
                        extended: false,
                    },
                    down,
                );
            }
            Event::Key { scan, ext, down } => {
                let k = (scan, ext);
                if down {
                    if !self.down.insert(k) {
                        return None;
                    }
                } else {
                    self.down.remove(&k);
                    if self.swallowed.remove(&k) {
                        return None;
                    }
                }
                if self.dialog.is_some() {
                    return if down { self.dialog_key(scan) } else { None };
                }
                if let Some(a) = self.about.as_mut() {
                    use gvwin::helpview::viewer::Key;
                    let key = match scan {
                        0x01 => Key::Escape,
                        0x1c => Key::Enter,
                        0x39 => Key::Space,
                        _ => Key::Other,
                    };
                    if down && a.key(key) {
                        self.about = None;
                        self.screen.invalidate();
                    }
                    return None;
                }
                if let Some(p) = self.help.as_mut() {
                    use gvwin::helpview::viewer::Key;
                    let key = match (scan, ext) {
                        (0x01, _) => Key::Escape,
                        (0x50, true) => Key::Down,
                        (0x48, true) => Key::Up,
                        (0x51, true) => Key::PageDown,
                        (0x49, true) => Key::PageUp,
                        (0x39, _) => Key::Space,
                        (0x47, true) => Key::Home,
                        (0x4f, true) => Key::End,
                        (0x0e, _) => Key::Backspace,
                        (0x2e, _) => Key::C,
                        (0x1f, _) => Key::S,
                        _ => Key::Other,
                    };
                    if down && p.key(key) {
                        self.close_help();
                    }
                    return None;
                }
                let alt =
                    self.down.contains(&(sc::ALT, false)) || self.down.contains(&(sc::ALT, true));
                let ctrl =
                    self.down.contains(&(sc::CTRL, false)) || self.down.contains(&(sc::CTRL, true));
                // Alt+F4 closes (GlobalView's Logoff sheet), Ctrl+Alt+Delete terminates, as the
                // window's Close and Terminate commands did
                if down && alt && scan == sc::F4 && !ext {
                    self.swallowed.insert(k);
                    return Some(Action::Close);
                }
                if down && alt && ctrl && scan == sc::DELETE {
                    self.swallowed.insert(k);
                    return Some(Action::Terminate);
                }
                let pk = keymap::pc_key(scan, ext)?;
                let (key, toggle) = self.keys.lookup(pk)?;
                if toggle {
                    // GVWMAIN reports a lock key as held while its lock is on
                    if down {
                        let on = !self.toggled.remove(&key);
                        if on {
                            self.toggled.insert(key);
                        }
                        agents(m).keyboard.push(key, on);
                    }
                } else {
                    agents(m).keyboard.push(key, down);
                }
                if down && !ext {
                    let i = match scan {
                        sc::SCROLL => Some(0),
                        sc::NUM => Some(1),
                        sc::CAPS => Some(2),
                        _ => None,
                    };
                    if let Some(i) = i {
                        self.locks[i] = !self.locks[i];
                        inputs.set_leds(self.locks[0], self.locks[1], self.locks[2]);
                    }
                }
            }
        }
        None
    }

    /// The pointer over the About box: OK released over its button closes it.
    fn about_mouse(&mut self) -> Option<Action> {
        let (w, h) = (self.screen.width, self.screen.height);
        let point = (self.pointer.0 as f32, self.pointer.1 as f32);
        if self.about.as_mut()?.mouse((w, h), point, self.left_down) {
            self.about = None;
            self.screen.invalidate();
        }
        None
    }

    /// The pointer over the help panel (moved, or the left button pressed).
    fn help_mouse(&mut self, pressed: bool) -> Option<Action> {
        let (w, h) = (self.screen.width, self.screen.height);
        let point = Some((self.pointer.0 as f32, self.pointer.1 as f32));
        let (close, _) = self.help.as_mut()?.mouse((w, h), point, self.left_down, pressed, 0.0);
        if close {
            self.close_help();
        }
        None
    }

    fn close_help(&mut self) {
        self.help = None;
        self.screen.invalidate();
    }

    fn dialog_key(&mut self, scan: u8) -> Option<Action> {
        let (d, purpose) = self.dialog.as_mut()?;
        let n = d.buttons.len();
        match scan {
            sc::TAB | sc::RIGHT => d.selected = (d.selected + 1) % n,
            sc::LEFT => d.selected = (d.selected + n - 1) % n,
            sc::ENTER | sc::SPACE => {
                let (b, p) = (d.selected, *purpose);
                return self.close_dialog(b, p);
            }
            sc::ESC => {
                let p = *purpose;
                return self.close_dialog(n - 1, p);
            }
            _ => {}
        }
        None
    }

    fn close_dialog(&mut self, button: usize, purpose: Purpose) -> Option<Action> {
        self.dialog = None;
        self.screen.invalidate();
        (purpose == Purpose::Terminate && button == 0).then_some(Action::Quit)
    }
}

enum Action {
    Close,
    Terminate,
    Quit,
}

/// The user asked to close: GlobalView decides (its Logoff option sheet), through WNDCTRL.
fn request_close(m: &mut Machine, shared: &Rc<RefCell<Shared>>) {
    let ctl = shared.borrow().win.clone();
    ctl.borrow_mut().close_request();
    open_notifications(m, shared);
}

fn open_notifications(m: &mut Machine, shared: &Rc<RefCell<Shared>>) {
    let ctl = shared.borrow().win.clone();
    while let Some(s) = WinCtl::take_notification(&ctl) {
        agents(m).stream.create(window::NOTIFY_SERVER, Box::new(s));
    }
}

/// The network printer (print.mode = "direct" and print.printer an ipp:// or socket://
/// address), when the network is up through NetHub.
fn net_printer(cfg: &Config, stack: Option<crate::netstack::Shared>) -> Option<crate::netprint::NetPrinter> {
    use gvwin::frontend::settings::PrintMode;
    let p = &cfg.settings.print;
    if p.mode != PrintMode::Direct {
        return None;
    }
    let Some(uri) = p.printer.as_deref().filter(|u| u.contains("://")) else {
        eprintln!("print: print.printer must be a printer address on bare metal (ipp://a.b.c.d/printers/NAME or socket://a.b.c.d); the jobs are saved as PDFs");
        return None;
    };
    let target = match crate::netprint::Target::parse(uri) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("print: {e}; the jobs are saved as PDFs");
            return None;
        }
    };
    let Some(stack) = stack else {
        eprintln!("print: printing to {uri} needs the network (network.type = \"nethub\", connected); the jobs are saved as PDFs");
        return None;
    };
    eprintln!("print: jobs go to {}", target.describe());
    Some(crate::netprint::NetPrinter::new(stack, target))
}

/// How a network print job ended, in the log; a job that failed is saved as a PDF instead.
/// Returns the message for the user when it failed.
fn print_outcome(cfg: &Config, o: crate::netprint::Outcome) -> Option<String> {
    match o.result {
        Ok(what) => {
            eprintln!("print: {} printed ({what})", o.job.name);
            None
        }
        Err(why) => {
            eprintln!("print: {}: {why}", o.job.name);
            let saved = match gvwin::frontend::hostprint::spool(&o.job.pdf, &cfg.spool_dir) {
                Ok(p) => format!("It was saved as {}.", p.display()),
                Err(e) => format!("It could not be saved either: {e}."),
            };
            eprintln!("print: {saved}");
            Some(format!("{} could not be printed:\n{why}\n\n{saved}", o.job.name))
        }
    }
}

impl Ui {
    /// LaserJet jobs: PCL -> PDF, to the network printer, else a file in the spool directory
    /// (print.spool_dir, default \GVWIN\SPOOL).
    fn flush_print_jobs(&mut self, cfg: &Config) {
        let jobs = std::mem::take(&mut self.shared.borrow_mut().jobs);
        for job in jobs {
            let pdf = gvwin::pcl2pdf::convert_on(&job, cfg.paper);
            self.jobs += 1;
            match self.printer.as_mut() {
                Some(p) => p.submit(crate::netprint::Job { name: format!("GlobalView job {}", self.jobs), pcl: job, pdf }),
                None => match gvwin::frontend::hostprint::spool(&pdf, &cfg.spool_dir) {
                    Ok(p) => eprintln!("print job: {} bytes of PCL -> {}", job.len(), p.display()),
                    Err(e) => eprintln!("print: {e}"),
                },
            }
        }
    }
}

/// Runs the machine for about `slice`; Ok(false) when GlobalView ended the session.
fn run_slice(cfg: &Config, m: &mut Machine, slice: Duration) -> Result<bool, String> {
    let t = Instant::now();
    while t.elapsed() < slice {
        match m.run(20_000) {
            None => {}
            Some(Ex::Stop(StopReason::StopEmulator { .. })) => return Ok(false),
            Some(Ex::Stop(StopReason::Suspend)) => {
                if suspend(cfg, m) {
                    return Ok(false);
                }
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

fn outload_path(cfg: &Config) -> PathBuf {
    cfg.gvwin_dir.join("OUTLOAD")
}

fn fingerprint(cfg: &Config, m: &Machine, w: usize, h: usize) -> snapshot::Fingerprint {
    let meta = std::fs::metadata(&cfg.disk_path).ok();
    snapshot::Fingerprint {
        real_pages: m.mem.real_pages,
        virtual_pages: m.mem.virtual_pages,
        display_pages: m.mem.display_pages,
        io_pages: m.mem.io_pages,
        display_type: m.display_type,
        width: w as u16,
        height: h as u16,
        disk_len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
        // FAT keeps the modification time to two seconds, and the snapshot is written after
        // the disk: compare the length only
        disk_mtime: 0,
    }
}

thread_local! {
    static WORKSPACE: RefCell<(usize, usize)> = const { RefCell::new((0, 0)) };
}

/// SUSPEND ("Exit with Quick Restart"): the machine to OUTLOAD, as GVWMAIN.
fn suspend(cfg: &Config, m: &mut Machine) -> bool {
    agents(m).disk.flush();
    let (w, h) = WORKSPACE.with(|s| *s.borrow());
    let fp = fingerprint(cfg, m, w, h);
    let a = agents(m);
    let st = snapshot::AgentState {
        clt: a.display.clt.to_vec(),
        complemented: a.display.complemented,
        cursor: a.display.cursor,
    };
    let path = outload_path(cfg);
    let res = std::fs::File::create(&path).and_then(|f| {
        let mut wr = std::io::BufWriter::new(f);
        snapshot::save(m, &fp, &st, &mut wr)?;
        use std::io::Write;
        wr.flush()?;
        wr.get_ref().sync_data()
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

/// Resume from OUTLOAD when it was made with this configuration; it is deleted either way.
fn resume(cfg: &Config, m: &mut Machine, w: usize, h: usize) -> bool {
    WORKSPACE.with(|s| *s.borrow_mut() = (w, h));
    let path = outload_path(cfg);
    if !path.exists() {
        return false;
    }
    let ok = restore(cfg, m, &path, w, h);
    let _ = std::fs::remove_file(&path);
    ok
}

fn restore(cfg: &Config, m: &mut Machine, path: &Path, w: usize, h: usize) -> bool {
    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    match snapshot::peek_fingerprint(&mut std::io::BufReader::new(f)) {
        Ok(fp) if fp == fingerprint(cfg, m, w, h) => {}
        Ok(_) => {
            eprintln!(
                "quick restart: {} does not match the configuration or the disk; booting",
                path.display()
            );
            return false;
        }
        Err(e) => {
            eprintln!("quick restart: {}: {e}; booting", path.display());
            return false;
        }
    }
    let r = std::fs::File::open(path)
        .map_err(|e| e.to_string())
        .and_then(|f| {
            snapshot::restore(m, &mut std::io::BufReader::new(f)).map_err(|e| e.to_string())
        });
    match r {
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
