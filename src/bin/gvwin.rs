//! GlobalView for Windows: the emulator front end (window, input, display, printing).
//!
//! The window plays the role of GVWMAIN.EXE's main window: the workspace bitmap is shown at
//! its native size (any size, not limited to 1280x1024), the mouse and keyboard feed the Guam
//! keyboard/mouse agents through KEYBD.DAT, and the Pilot cursor is drawn at the host pointer.
use gvwin::frontend::config::Config;
use gvwin::frontend::display::{self, DisplayKind};
use gvwin::frontend::hostprint::{self, PrintMode};
use gvwin::frontend::keyboard::{pc_key, KeyTable, PcKey};
use gvwin::frontend::png;
use mesa::agents::{idx, io_region_pages, AgentConfig, DisplayAgent, GuamAgents, Host};
use mesa::boot::BootDevice;
use mesa::mem::Memory;
use mesa::{Ex, Machine, StopReason};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    mp: u16,
    printer: Vec<u8>,
    /// completed print jobs (PCL), handed to the host printing path by the main loop
    jobs: Vec<Vec<u8>>,
}

struct FrontHost(Rc<RefCell<Shared>>);
impl Host for FrontHost {
    fn maintenance_panel(&mut self, code: u16) {
        self.0.borrow_mut().mp = code;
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
}

impl Screen {
    fn render(&mut self, m: &mut Machine) {
        m.mem.display_words(&mut self.words);
        let a = agents(m);
        let stride = a.display.words_per_line();
        let (lut, invert, cursor) = (a.display.clt, a.display.complemented, a.display.cursor);
        let (cx, cy) = (a.mouse.host_x as i32, a.mouse.host_y as i32);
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match Config::from_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(cfg) {
        eprintln!("gvwin: {e}");
        std::process::exit(1);
    }
}

fn run(cfg: Config) -> Result<(), String> {
    let germ =
        std::fs::read(&cfg.germ_path).map_err(|e| format!("{}: {e}", cfg.germ_path.display()))?;
    // [Display] Mode 1 (four bit planes) is shown in byte colour, a superset (the planar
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
    let acfg = AgentConfig {
        disk_path: cfg.disk_path.clone(),
        processor_id: cfg.processor_id,
        display_type,
        width: w,
        height: h,
        gmt_offset_secs: 0,
    };
    let ga = GuamAgents::new(&mut m, &acfg, Box::new(FrontHost(shared.clone())))
        .map_err(|e| format!("{}: {e}", cfg.disk_path.display()))?;
    m.agents = Some(Box::new(ga));
    m.load_germ(&germ)?;
    m.set_boot_request(BootDevice::Disk, &cfg.boot_switches);
    m.start().map_err(|e| format!("start: {e:?}"))?;

    let keys = std::fs::read_to_string(cfg.gvwin_dir.join("KEYBD.DAT"))
        .map(|t| KeyTable::parse(&t))
        .unwrap_or_else(|_| KeyTable::builtin());
    let mut screen = Screen {
        kind: DisplayKind::from_type(display_type),
        width: cfg.width,
        height: cfg.height,
        words: Vec::new(),
        pixels: vec![0; cfg.width * cfg.height],
    };

    let result = if cfg.headless {
        run_headless(&cfg, &mut m, &shared)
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
        let pdf = pcl2pdf::convert(&job);
        match hostprint::spool(&pdf, &cfg.spool_dir) {
            Ok(path) => {
                eprintln!(
                    "print job: {} bytes of PCL -> {}",
                    job.len(),
                    path.display()
                );
                if let Err(e) = hostprint::deliver(&path, &PrintMode::from_ini(&cfg.print_mode)) {
                    eprintln!("print: {e}");
                }
            }
            Err(e) => eprintln!("print: {e}"),
        }
    }
}

/// Runs the machine for about `slice`; Err on an emulator stop.
fn run_slice(m: &mut Machine, slice: Duration) -> Result<bool, String> {
    let t = Instant::now();
    while t.elapsed() < slice {
        match m.run(200_000) {
            None => {}
            Some(Ex::Stop(StopReason::StopEmulator { .. })) => return Ok(false),
            Some(e) => return Err(format!("emulator stopped: {e:?} (MP {})", m.mp)),
        }
    }
    Ok(true)
}

fn run_headless(cfg: &Config, m: &mut Machine, shared: &Rc<RefCell<Shared>>) -> Result<(), String> {
    let start = Instant::now();
    let end = start + Duration::from_secs(cfg.max_seconds.unwrap_or(60));
    let mut test_keys: Vec<u8> = std::env::var("GVWIN_TEST_KEYS")
        .ok()
        .map(|s| s.split(',').filter_map(|k| k.parse().ok()).collect())
        .unwrap_or_default();
    while Instant::now() < end {
        if !test_keys.is_empty() && start.elapsed() > Duration::from_secs(20) {
            for k in test_keys.drain(..) {
                agents(m).keyboard.push(k, true);
                agents(m).keyboard.push(k, false);
            }
        }
        if !run_slice(m, Duration::from_millis(100))? {
            break;
        }
        flush_print_jobs(cfg, shared);
    }
    eprintln!("MP {}", m.mp);
    Ok(())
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
        borderless: cfg.fullscreen || !cfg.title_bar,
        ..WindowOptions::default()
    };
    let mut win = Window::new("GlobalView", cfg.width * scale, cfg.height * scale, opts)
        .map_err(|e| e.to_string())?;
    win.set_cursor_visibility(false);
    let mut scaled = Vec::new();
    let mut toggled = std::collections::HashSet::new();
    let mut buttons = [false; 3];
    let mut last_mp = u16::MAX;
    let debug = std::env::var_os("GVWIN_DEBUG_INPUT").is_some();
    let mut frame = 0u64;
    let mut was_active = false;
    while win.is_open() {
        if !run_slice(m, Duration::from_millis(15))? {
            break;
        }
        flush_print_jobs(cfg, shared);
        // input
        if debug && frame % 60 == 0 {
            let kf = agents(m).fcb[idx::KEYBOARD];
            let kw: Vec<u16> = (0..7).map(|i| m.mem.peek(kf + i).unwrap_or(0)).collect();
            eprintln!(
                "frame {frame} mouse {:?} keys {:?} kbd {:04x?} mp {} insns {}",
                win.get_mouse_pos(MouseMode::Clamp),
                win.get_keys(),
                kw,
                m.mp,
                m.insns
            );
        }
        frame += 1;
        if let Some((x, y)) = win.get_mouse_pos(MouseMode::Clamp) {
            agents(m)
                .mouse
                .pointer((x as usize / scale) as i16, (y as usize / scale) as i16);
        }
        for (i, (b, vk)) in [
            (MouseButton::Left, 1u8),
            (MouseButton::Right, 2),
            (MouseButton::Middle, 4),
        ]
        .into_iter()
        .enumerate()
        {
            let down = win.get_mouse_down(b);
            if down != buttons[i] {
                buttons[i] = down;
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
        win.update_with_buffer(&scaled, screen.width * scale, screen.height * scale)
            .map_err(|e| e.to_string())?;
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
