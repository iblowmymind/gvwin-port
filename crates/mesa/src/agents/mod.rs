//! Guam agents as implemented by GVWMAIN.EXE (docs/gvwmain-re.md "Agents"). FCBs are allocated
//! in the IORegion in agent order with GVWMAIN's sizes; Pilot finds them through the
//! `fcbPtrs` array at the start of the region.

pub mod devices;
pub mod stream;

use crate::machine::{AgentBus, Machine};
pub use devices::*;
pub use stream::{StreamAgent, StreamService};

/// Host-side services the agents need (window, sound, printer, files...). The front end
/// implements this; every method has a harmless default.
pub trait Host {
    /// Display rectangle (pixels) changed and should be repainted.
    fn display_changed(&mut self, _x: u16, _y: u16, _w: u16, _h: u16) {}
    /// Cursor bitmap (16 words, MSB = leftmost pixel) changed.
    fn cursor_pattern(&mut self, _pattern: &[u16; 16]) {}
    /// Pilot asked to move the mouse pointer (setPosition).
    fn warp_mouse(&mut self, _x: i16, _y: i16) {}
    /// Beep at `freq` Hz, 0 = stop.
    fn beep(&mut self, _freq: u16) {}
    /// The parallel-port printer path (LaserJet desktop printing): GVWMAIN opens a job on the
    /// Windows spooler, writes the PCL stream to it and closes it. Return false on failure.
    fn print_open(&mut self) -> bool {
        true
    }
    fn print_data(&mut self, _data: &[u8]) -> bool {
        true
    }
    fn print_close(&mut self) -> bool {
        true
    }
    /// Move the host IME conversion window (GVWin 2.3 ESC 0214). The arguments are packed
    /// POINT/DIMENSION longs; the host computes the end of the conversion area itself.
    fn ime_move_convert_window(&mut self, _position: u32, _area_origin: u32, _area_extent: u32) -> bool {
        // When GVWMAIN's keyboard/IME integration is not active its host entry point is a
        // successful no-op rather than an error.
        true
    }
    /// Maintenance panel code.
    fn maintenance_panel(&mut self, _code: u16) {}
    /// Pilot connects to a PC service (stream agent): return the service for this server ID
    /// (GVWin: the Windows program registered with STREAM.DLL for it), None if there is none.
    fn stream_service(&mut self, _server: u32) -> Option<Box<dyn StreamService>> {
        None
    }
    /// TTY agent (GVWMAIN 0xc000 through TTD.DLL to the registered PC program): Pilot sends
    /// one character (TTDMesaTransmit).
    fn tty_transmit(&mut self, _byte: u8) {}
    /// Pilot asks for one character (TTDMesaReceive): (character, more characters follow).
    fn tty_receive(&mut self) -> (u8, bool) {
        (0, false)
    }
}
pub struct NoHost;
impl Host for NoHost {}

/// GVWMAIN agent numbering (Pilot GuamInputOutput.AgentDeviceIndex).
pub mod idx {
    pub const DISK: usize = 1;
    pub const FLOPPY: usize = 2;
    pub const NETWORK: usize = 3;
    pub const PARALLEL: usize = 4;
    pub const KEYBOARD: usize = 5;
    pub const BEEP: usize = 6;
    pub const MOUSE: usize = 7;
    pub const PROCESSOR: usize = 8;
    pub const STREAM: usize = 9;
    pub const TTY: usize = 11;
    pub const DISPLAY: usize = 12;
}

/// FCB sizes in bytes as allocated by GVWMAIN (rounded up to 4 bytes when allocated).
pub const FCB_BYTES: [(usize, u32); 11] = [
    (idx::DISK, 0x20),
    (idx::FLOPPY, 0x2c),
    (idx::NETWORK, 0x1e),
    (idx::PARALLEL, 0x0c),
    (idx::KEYBOARD, 0x0e),
    (idx::BEEP, 0x02),
    (idx::MOUSE, 0x0e),
    (idx::PROCESSOR, 0x1c),
    (idx::STREAM, 0x18),
    (idx::TTY, 0x1c),
    (idx::DISPLAY, 0x50),
];

/// Number of IORegion pages GVWMAIN ends up with: header (16 LONG POINTERs) + all FCBs.
pub fn io_region_pages() -> u32 {
    let bytes: u32 = 64 + FCB_BYTES.iter().map(|(_, b)| (b + 3) & !3).sum::<u32>();
    (bytes + 511) / 512
}

pub struct GuamAgents {
    pub fcb: [u32; 16],
    pub host: Box<dyn Host>,
    pub processor: ProcessorAgent,
    pub disk: DiskAgent,
    pub floppy: FloppyAgent,
    pub network: NetworkAgent,
    pub parallel: ParallelAgent,
    pub keyboard: KeyboardAgent,
    pub beep: BeepAgent,
    pub mouse: MouseAgent,
    pub stream: StreamAgent,
    pub tty: TtyAgent,
    pub display: DisplayAgent,
    pub trace: bool,
}

pub struct AgentConfig {
    pub disk_path: std::path::PathBuf,
    pub processor_id: [u16; 3],
    pub display_type: u16,
    pub width: u16,
    pub height: u16,
    pub gmt_offset_secs: i64,
}

impl GuamAgents {
    /// Allocate FCBs in the IORegion and initialise every agent (GVWMAIN "transition 0").
    pub fn new(m: &mut Machine, cfg: &AgentConfig, host: Box<dyn Host>) -> std::io::Result<GuamAgents> {
        let base = m.mem.io_region_va();
        let mut fcb = [0u32; 16];
        let mut next = base + 32; // after 16 LONG POINTERs
        for (i, bytes) in FCB_BYTES {
            fcb[i] = next;
            next += ((bytes + 3) & !3) / 2;
        }
        for i in 0..16 {
            m.mem.poke_long(base + 2 * i as u32, fcb[i]);
        }
        let disk = DiskAgent::open(&cfg.disk_path)?;
        let mut a = GuamAgents {
            fcb,
            host,
            processor: ProcessorAgent::new(cfg.processor_id, cfg.gmt_offset_secs),
            disk,
            floppy: FloppyAgent::default(),
            network: NetworkAgent::new(cfg.processor_id),
            parallel: ParallelAgent::default(),
            keyboard: KeyboardAgent::default(),
            beep: BeepAgent::default(),
            mouse: MouseAgent::default(),
            stream: StreamAgent::default(),
            tty: TtyAgent::default(),
            display: DisplayAgent::new(cfg.display_type, cfg.width, cfg.height, m.mem.display_first_real),
            trace: std::env::var_os("GVWIN_TRACE_AGENTS").is_some(),
        };
        a.processor.init(m, fcb[idx::PROCESSOR]);
        a.disk.init(m, fcb[idx::DISK]);
        a.floppy.init(m, fcb[idx::FLOPPY]);
        a.network.init(m, fcb[idx::NETWORK]);
        a.parallel.init(m, fcb[idx::PARALLEL]);
        a.keyboard.init(m, fcb[idx::KEYBOARD]);
        a.beep.init(m, fcb[idx::BEEP]);
        a.mouse.init(m, fcb[idx::MOUSE]);
        a.stream.init(m, fcb[idx::STREAM]);
        a.tty.init(m, fcb[idx::TTY]);
        a.display.init(m, fcb[idx::DISPLAY]);
        m.display_type = cfg.display_type;
        Ok(a)
    }
}

impl AgentBus for GuamAgents {
    fn call_agent(&mut self, m: &mut Machine, agent: u16) -> Option<u16> {
        let f = self.fcb[(agent & 15) as usize];
        if self.trace {
            eprintln!("agent {} call @insn {} cmd/words {:04x?}", agent, m.insns, (0..8).map(|i| m.mem.peek(f + i).unwrap_or(0)).collect::<Vec<_>>());
        }
        let h = &mut *self.host;
        match agent as usize {
            idx::DISK => self.disk.call(m, f),
            idx::FLOPPY => self.floppy.call(m, f),
            idx::NETWORK => self.network.call(m, f),
            idx::PARALLEL => self.parallel.call(m, f, h),
            idx::BEEP => self.beep.call(m, f, h),
            idx::MOUSE => self.mouse.call(m, f, h),
            idx::PROCESSOR => self.processor.call(m, f),
            idx::STREAM => self.stream.call(m, f, h),
            idx::TTY => self.tty.call(m, f, h),
            idx::DISPLAY => {
                let before = self.display.cursor;
                self.display.call(m, f, h);
                if self.display.cursor != before {
                    self.mouse.shape_loaded();
                }
            }
            // keyboard, serial and unregistered agents: GVWMAIN returns 2 (leave the loop)
            _ => return Some(2),
        }
        None
    }

    fn poll(&mut self, m: &mut Machine) {
        self.keyboard.update(m, self.fcb[idx::KEYBOARD]);
        self.mouse.update(m, self.fcb[idx::MOUSE]);
        self.disk.poll(m, self.fcb[idx::DISK]);
        self.network.poll(m, self.fcb[idx::NETWORK]);
        self.stream.service(m, self.fcb[idx::STREAM]);
    }

    fn esc8c(&mut self, _m: &mut Machine, position: u32, area_origin: u32, area_extent: u32) -> u16 {
        self.host.ime_move_convert_window(position, area_origin, area_extent) as u16
    }

    fn set_mp(&mut self, mp: u16) {
        self.display.mp_cursor = if mp == 0 { None } else { Some(mp) };
        self.host.maintenance_panel(mp);
    }

    fn idle(&mut self, _m: &mut Machine, max_ms: u32) {
        std::thread::sleep(std::time::Duration::from_millis(max_ms as u64));
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
