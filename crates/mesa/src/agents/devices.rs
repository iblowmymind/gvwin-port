//! The individual Guam agents (GVWMAIN dskagent.c, fpyagent.c, ethagent.c, printer.c, beep.c,
//! mouseagt.c, sta.c, display.c, processor agent). FCB layouts: Pilot *IOFaceGuam records.

use super::Host;
use crate::machine::Machine;


fn rd(m: &Machine, a: u32) -> u16 {
    m.mem.peek(a).unwrap_or(0)
}
fn wr(m: &mut Machine, a: u32, v: u16) {
    m.mem.poke(a, v);
}
fn rdl(m: &Machine, a: u32) -> u32 {
    rd(m, a) as u32 | ((rd(m, a + 1) as u32) << 16)
}
fn wrl(m: &mut Machine, a: u32, v: u32) {
    wr(m, a, v as u16);
    wr(m, a + 1, (v >> 16) as u16);
}

// ------------------------------------------------------------------ processor (8)
pub struct ProcessorAgent {
    id: [u16; 3],
    gmt_offset: i64,
}
impl ProcessorAgent {
    pub fn new(id: [u16; 3], gmt_offset: i64) -> Self {
        ProcessorAgent { id, gmt_offset }
    }
    fn gmt(&self) -> u32 {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        (unix + self.gmt_offset + 2_177_452_800) as u32
    }
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..3 {
            wr(m, f + i, self.id[i as usize]);
        }
        wr(m, f + 3, 80); // microsecondsPerHundredPulses
        wr(m, f + 4, 20); // millisecondsPerTick
        wr(m, f + 5, 0);
        wrl(m, f + 6, m.mem.real_pages);
        wrl(m, f + 8, m.mem.virtual_pages);
        wrl(m, f + 10, self.gmt());
        wr(m, f + 12, 0);
        wr(m, f + 13, 1);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        match rd(m, f + 12) {
            0 => {
                wrl(m, f + 8, m.mem.virtual_pages);
                wr(m, f + 13, 1);
            }
            1 => {
                wrl(m, f + 10, self.gmt());
                wr(m, f + 13, 1);
            }
            2 => {
                // writeGMT: GVWMAIN adjusts its clock offset, never the host clock
                let want = rdl(m, f + 10) as i64;
                self.gmt_offset += want - self.gmt() as i64;
                wr(m, f + 13, 1);
            }
            _ => wr(m, f + 13, 2),
        }
    }
}

// ------------------------------------------------------------------ disk (1)
pub struct DiskAgent {
    file: Option<Box<dyn pilotfs::PageStore>>,
    pub cylinders: u16,
    pub reads: u64,
    pub writes: u64,
}
impl DiskAgent {
    pub fn open(path: &std::path::Path) -> std::io::Result<DiskAgent> {
        // a plain GVWIN001.DSK or a dynamically allocated GVWDSK container
        let file = pilotfs::open_disk(path)?;
        let pages = file.pages();
        Ok(DiskAgent { file: Some(file), cylinders: (pages >> 5).min(65535) as u16, reads: 0, writes: 0 })
    }
    pub fn none() -> DiskAgent {
        DiskAgent { file: None, cylinders: 0, reads: 0, writes: 0 }
    }
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        wrl(m, f, 0); // nextIOCB
        wr(m, f + 2, 0); // interruptSelector
        wr(m, f + 3, 0); // stopAgent
        wr(m, f + 4, 0); // agentStopped
        wr(m, f + 5, 1); // numberOfDCBs
        let d = f + 6;
        wr(m, d, 0x40); // deviceType
        wr(m, d + 1, self.cylinders);
        wr(m, d + 2, 2);
        wr(m, d + 3, 16);
        for i in 4..10 {
            wr(m, d + i, 0);
        }
    }
    pub fn poll(&mut self, _m: &mut Machine, _f: u32) {}

    pub fn call(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 3) != 0 {
            wr(m, f + 4, 1);
            return;
        }
        wr(m, f + 4, 0);
        let mut iocb = rdl(m, f);
        let mut guard = 0;
        while iocb != 0 && guard < 10000 {
            guard += 1;
            if rd(m, iocb + 21) == 0 {
                let trace = std::env::var_os("GVWIN_TRACE_DISK").is_some();
                let before = (rd(m, iocb + 14), rd(m, iocb + 15), rd(m, iocb + 19), rd(m, iocb + 20), rdl(m, iocb + 16));
                let status = self.execute(m, iocb);
                if trace {
                    eprintln!("disk: cyl={} hs={:#06x} cmd={} count={} data={:#x} -> status {}", before.0, before.1, before.2, before.3, before.4, status);
                }
                wr(m, iocb + 21, status);
                let sel = rd(m, f + 2);
                m.raise_interrupt(sel);
            }
            iocb = rdl(m, iocb + 22);
        }
    }

    /// Execute one IOCB, returning PilotDiskFace.Status.
    fn execute(&mut self, m: &mut Machine, iocb: u32) -> u16 {
        if rd(m, iocb + 13) > 1 {
            return 13;
        }
        let cmd = rd(m, iocb + 19);
        let count = rd(m, iocb + 20) as u32;
        if cmd == 0 || count == 0 {
            return 1;
        }
        if cmd > 4 {
            return 15; // readHeader/readHeaderAndData and others: clientError
        }
        let cyl = rd(m, iocb + 14) as u32;
        let hs = rd(m, iocb + 15);
        let (head, sector) = ((hs >> 8) as u32, (hs & 0xFF) as u32);
        let lba = ((cyl * 2 + head) << 4) + sector;
        let incr = rd(m, iocb + 18) != 0;
        let mut data = rdl(m, iocb + 16);
        let Some(file) = self.file.as_mut() else { return 2 };
        // GVWMAIN 0x12af0 / 0x12c04: a transfer that runs past the end of the disk file fails
        // as a whole before any page moves
        if (lba + count) as u64 > file.pages() {
            return if cmd == 2 { 12 } else { 8 };
        }
        let mut buf = [0u8; 512];
        for p in 0..count {
            let page = (lba + p) as u64;
            match cmd {
                2 => {
                    for i in 0..256u32 {
                        let w = m.mem.peek(data + i).unwrap_or(0);
                        // GVWIN001.DSK stores words little-endian (GVWMAIN copies pages as-is)
                        buf[(i * 2) as usize] = w as u8;
                        buf[(i * 2 + 1) as usize] = (w >> 8) as u8;
                    }
                    if file.write_page(page, &buf).is_err() {
                        return 12;
                    }
                    self.writes += 1;
                }
                _ => {
                    buf.fill(0);
                    if file.read_page(page, &mut buf).is_err() {
                        return 8;
                    }
                    self.reads += 1;
                    if cmd == 3 {
                        // GVWMAIN 0x494c: the verify loop stops at the first page whose memory
                        // contents are identical (memcmp == 0) and then reports status 8.
                        let equal = (0..256u32).all(|i| {
                            let w = buf[(i * 2) as usize] as u16 | ((buf[(i * 2 + 1) as usize] as u16) << 8);
                            m.mem.peek(data + i) == Some(w)
                        });
                        if equal {
                            return 8;
                        }
                    }
                    for i in 0..256u32 {
                        let w = buf[(i * 2) as usize] as u16 | ((buf[(i * 2 + 1) as usize] as u16) << 8);
                        if cmd == 1 && !m.mem.poke(data + i, w) {
                            return 14;
                        }
                    }
                }
            }
            if incr {
                data += 256;
            }
        }
        // advance the IOCB like GVWMAIN 0x56b8
        let n = lba + count;
        wr(m, iocb + 14, (n >> 5) as u16);
        wr(m, iocb + 15, ((((n >> 4) & 1) as u16) << 8) | (n & 15) as u16);
        wrl(m, iocb + 16, data);
        wr(m, iocb + 20, 0);
        1
    }

    pub fn flush(&mut self) {
        if let Some(f) = self.file.as_mut() {
            let _ = f.flush();
        }
    }
}

// ------------------------------------------------------------------ floppy (2)
#[derive(Default)]
pub struct FloppyAgent;
impl FloppyAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        wrl(m, f, 0);
        wr(m, f + 2, 0);
        wr(m, f + 3, 0);
        wr(m, f + 4, 0);
        wr(m, f + 5, 1);
        let d = f + 6;
        for (i, v) in [17u16, 80, 2, 18, 0, 0, 1, 1].iter().enumerate() {
            wr(m, d + i as u32, *v);
        }
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 3) != 0 {
            wr(m, f + 4, 1);
            return;
        }
        let mut iocb = rdl(m, f);
        let mut guard = 0;
        while iocb != 0 && guard < 1000 {
            guard += 1;
            if rd(m, iocb + 11) == 0 {
                wr(m, iocb + 11, 2); // notReady: no diskette
                m.raise_interrupt(rd(m, f + 2));
            }
            iocb = rdl(m, iocb + 12);
        }
    }
}

// ------------------------------------------------------------------ network (3)
pub struct NetworkAgent {
    id: [u16; 3],
}
impl NetworkAgent {
    pub fn new(id: [u16; 3]) -> Self {
        NetworkAgent { id }
    }
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..15 {
            wr(m, f + i, 0);
        }
        for i in 0..3 {
            wr(m, f + 10 + i, self.id[i as usize]);
        }
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 6) != 0 {
            wr(m, f + 7, 1);
            wr(m, f + 8, 1);
            return;
        }
        wr(m, f + 7, 0);
        wr(m, f + 8, 0);
        // transmissions complete immediately (no network attached)
        let mut t = rdl(m, f + 2);
        let mut sent = false;
        let mut guard = 0;
        while t != 0 && guard < 1000 {
            guard += 1;
            let w = rd(m, t + 4);
            if w & 0xFF == 1 {
                wr(m, t + 4, (w & 0xFF00) | 2);
                sent = true;
            }
            t = rdl(m, t + 6);
        }
        if sent {
            m.raise_interrupt(rd(m, f + 5));
        }
    }
}

// ------------------------------------------------------------------ parallel (4)
#[derive(Default)]
pub struct ParallelAgent {
    pub bytes_out: u64,
    pub job_open: bool,
}
/// GVWMAIN 0x8ae8 (call), 0x8624 (init), 0x88b0 (data). The "parallel port" is a printer job
/// on the host spooler: FCB words 0-1 IOCB chain, 2 interrupt selector, 3 stopAgent,
/// 4 agentStopped, 5 port availability. IOCB words 0-1 buffer, 2 byte count, 5 kind (0 control,
/// else data), 6-7 next, 8 status (0 pending, 1 done, 2 failed), 9 bytes transferred. A control
/// IOCB carries two bytes: 'o' opens a print job, 'c' closes it; data opens a job if needed.
/// Bytes are taken in Mesa order (high byte of each word first).
impl ParallelAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..6 {
            wr(m, f + i, 0);
        }
        wr(m, f + 5, 1);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        wr(m, f + 4, 0);
        if rd(m, f + 3) != 0 {
            wr(m, f + 4, 1);
            return;
        }
        let mut iocb = rdl(m, f);
        let mut guard = 0;
        while iocb != 0 && guard < 10_000 {
            guard += 1;
            if rd(m, iocb + 8) == 0 {
                let buf = rdl(m, iocb);
                let len = rd(m, iocb + 2) as u32;
                let status = if rd(m, iocb + 5) == 0 {
                    if len == 2 {
                        match (rd(m, buf) >> 8) as u8 {
                            b'o' => {
                                if self.job_open {
                                    host.print_close();
                                }
                                self.job_open = host.print_open();
                                if self.job_open { 1 } else { 2 }
                            }
                            b'c' => {
                                let ok = self.job_open && host.print_close();
                                self.job_open = false;
                                if ok { 1 } else { 2 }
                            }
                            _ => 2,
                        }
                    } else {
                        2
                    }
                } else {
                    if !self.job_open {
                        self.job_open = host.print_open();
                    }
                    let mut data = Vec::with_capacity(len as usize);
                    for i in 0..len {
                        let w = rd(m, buf + i / 2);
                        data.push(if i & 1 == 0 { (w >> 8) as u8 } else { w as u8 });
                    }
                    let ok = self.job_open && host.print_data(&data);
                    if ok {
                        self.bytes_out += len as u64;
                    }
                    wr(m, iocb + 9, if ok { len as u16 } else { 0 });
                    if ok { 1 } else { 2 }
                };
                wr(m, iocb + 8, status);
                m.raise_interrupt(rd(m, f + 2));
            }
            iocb = rdl(m, iocb + 6);
        }
    }
}

// ------------------------------------------------------------------ keyboard (5)
pub struct KeyboardAgent {
    pub keys: [u16; 7],
    queue: std::collections::VecDeque<(u8, bool)>,
    last_apply: Option<std::time::Instant>,
}
impl Default for KeyboardAgent {
    fn default() -> Self {
        KeyboardAgent { keys: [0xFFFF; 7], queue: Default::default(), last_apply: None }
    }
}
/// Level-V key numbers of the two shift keys: GVWMAIN releases both when either goes up.
const KEY_LEFT_SHIFT: u8 = 57;
const KEY_RIGHT_SHIFT: u8 = 76;
/// Minimum spacing between two applied key transitions, so that Pilot's keyboard sampling sees
/// every press and release (GVWMAIN applies one queued transition per window message).
const KEY_EVENT_SPACING: std::time::Duration = std::time::Duration::from_millis(25);

/// GVWMAIN 0x92dc / 0x9560: key transitions (keyboard and mouse buttons, already translated to
/// level-V key numbers through KEYBD.DAT) go through a 100-entry queue and are applied to the
/// active-low key state words of the FCB one at a time.
impl KeyboardAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        self.write(m, f);
    }
    /// Queue a transition; false when the queue is full (GVWMAIN drops it).
    pub fn push(&mut self, key: u8, down: bool) -> bool {
        if self.queue.len() >= 100 {
            return false;
        }
        self.queue.push_back((key, down));
        true
    }
    pub fn update(&mut self, m: &mut Machine, f: u32) {
        let now = std::time::Instant::now();
        if self.last_apply.map_or(true, |t| now.duration_since(t) >= KEY_EVENT_SPACING) {
            if let Some((key, down)) = self.queue.pop_front() {
                self.set_key(key, down);
                if !down && key == KEY_LEFT_SHIFT {
                    self.set_key(KEY_RIGHT_SHIFT, false);
                } else if !down && key == KEY_RIGHT_SHIFT {
                    self.set_key(KEY_LEFT_SHIFT, false);
                }
                self.last_apply = Some(now);
            }
        }
        self.write(m, f);
    }
    fn write(&self, m: &mut Machine, f: u32) {
        for i in 0..7 {
            wr(m, f + i as u32, self.keys[i]);
        }
    }
    pub fn set_key(&mut self, key: u8, down: bool) {
        let w = key as usize / 16;
        if w < 7 {
            let bit = 1u16 << (15 - (key as usize % 16));
            if down {
                self.keys[w] &= !bit;
            } else {
                self.keys[w] |= bit;
            }
        }
    }
    /// Transitions not yet applied.
    pub fn pending(&self) -> usize {
        self.queue.len()
    }
    pub fn release_all(&mut self) {
        self.queue.clear();
        self.keys = [0xFFFF; 7];
    }
}

// ------------------------------------------------------------------ beep (6)
#[derive(Default)]
pub struct BeepAgent;
impl BeepAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        wr(m, f, 0);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        host.beep(rd(m, f));
    }
}

// ------------------------------------------------------------------ mouse (7)
#[derive(Default)]
pub struct MouseAgent {
    /// host pointer position in display pixels (window client coordinates)
    pub host_x: i16,
    pub host_y: i16,
    moved: bool,
}
/// GVWMAIN 0xa5dc / 0xa268 / 0xa528. FCB words: 0-1 position, 2-3 cursor offset (written by
/// Pilot), 4-5 new position, 6 command. The position Pilot sees is the host pointer minus the
/// cursor offset (the host cursor's hot spot is its top-left corner).
impl MouseAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..7 {
            wr(m, f + i, 0);
        }
        self.moved = true;
        self.update(m, f);
    }
    /// The host pointer moved (WM_MOUSEMOVE).
    pub fn pointer(&mut self, x: i16, y: i16) {
        if (x, y) != (self.host_x, self.host_y) {
            self.host_x = x;
            self.host_y = y;
            self.moved = true;
        }
    }
    pub fn update(&mut self, m: &mut Machine, f: u32) {
        if self.moved {
            self.moved = false;
            wr(m, f, (self.host_x as u16).wrapping_sub(rd(m, f + 2)));
            wr(m, f + 1, (self.host_y as u16).wrapping_sub(rd(m, f + 3)));
        }
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        match rd(m, f + 6) {
            1 => {
                let (nx, ny) = (rd(m, f + 4), rd(m, f + 5));
                if (nx, ny) != (rd(m, f), rd(m, f + 1)) {
                    wr(m, f, nx);
                    wr(m, f + 1, ny);
                    self.warp(m, f, host);
                }
            }
            2 => self.warp(m, f, host),
            _ => {}
        }
    }
    fn warp(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        let x = rd(m, f).wrapping_add(rd(m, f + 2)) as i16;
        let y = rd(m, f + 1).wrapping_add(rd(m, f + 3)) as i16;
        self.host_x = x;
        self.host_y = y;
        host.warp_mouse(x, y);
    }
}

// ------------------------------------------------------------------ tty (11)
/// TTY agent (GVWMAIN transition 0xbe78, call 0xc000, TTD.DLL callbacks 0xc0bd / 0xc110).
/// FCB (14 words): 0 interrupt selector, 1 command, 2 status, 3 data (low byte), 12 data
/// available; 10, 11 and 13 start at 1. Command 1 transmits the data byte, command 2 receives
/// one when data is available (status 5 when not); the character and "more follow" come
/// back synchronously from the PC program. When the PC program has input it calls
/// TTDMoreDataIsAvailable: data available := 1 and the interrupt is raised
/// (`TtyAgent::input_ready`).
#[derive(Default)]
pub struct TtyAgent {
    pub fcb: u32,
}
impl TtyAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        self.fcb = f;
        for i in 0..14 {
            wr(m, f + i, 0);
        }
        wr(m, f + 10, 1);
        wr(m, f + 11, 1);
        wr(m, f + 13, 1);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        match rd(m, f + 1) {
            1 => {
                host.tty_transmit(rd(m, f + 3) as u8);
                wr(m, f + 2, 0);
            }
            2 => {
                if rd(m, f + 12) != 0 {
                    let (c, more) = host.tty_receive();
                    wr(m, f + 3, c as u16);
                    wr(m, f + 12, more as u16);
                    if more {
                        m.raise_interrupt(rd(m, f));
                    }
                    wr(m, f + 2, 0);
                } else {
                    wr(m, f + 2, 5);
                }
            }
            _ => wr(m, f + 2, 0),
        }
    }
    /// The PC program has input (TTDMoreDataIsAvailable, GVWMAIN 0xc110).
    pub fn input_ready(&mut self, m: &mut Machine) {
        if self.fcb != 0 {
            wr(m, self.fcb + 12, 1);
            m.raise_interrupt(rd(m, self.fcb));
        }
    }
}

// ------------------------------------------------------------------ display (12)
pub struct DisplayAgent {
    pub display_type: u16,
    pub width: u16,
    pub height: u16,
    pub first_real_page: u32,
    pub clt: [u32; 256],
    pub complemented: bool,
    pub cursor: [u16; 16],
    /// GVWMAIN (WRMP, 0x20cd0) shows a non-zero maintenance-panel code as the mouse cursor
    /// until Pilot sets a cursor pattern again (or writes MP 0)
    pub mp_cursor: Option<u16>,
}
impl DisplayAgent {
    pub fn new(display_type: u16, width: u16, height: u16, first_real_page: u32) -> Self {
        // GVWMAIN display set-up (0x167f4 mono: 0 black, 1 white; 0x16cd8 byte colour: entry 0
        // white, the others black)
        let mut clt = [0u32; 256];
        if display_type == 0 {
            clt[1] = 0xFFFFFF;
        } else {
            clt[0] = 0xFFFFFF;
        }
        DisplayAgent { display_type, width, height, first_real_page, clt, complemented: false, cursor: [0; 16], mp_cursor: None }
    }
    /// Words per scan line in display memory (byte colour lines are padded to 512 pixels).
    pub fn words_per_line(&self) -> usize {
        match self.display_type {
            // byte colour: lines padded to a multiple of 512 bytes (GVWMAIN 0x16cd8)
            2 => ((self.width as usize + 511) & !511) / 2,
            1 => (self.width as usize + 3) / 4,
            _ => (self.width as usize + 15) / 16,
        }
    }
    /// Display memory pages needed for a display of the given geometry.
    pub fn pages_for(display_type: u16, width: u16, height: u16) -> u32 {
        let d = DisplayAgent::new(display_type, width, height, 0);
        ((d.words_per_line() * height as usize + 255) / 256) as u32
    }
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..40 {
            wr(m, f + i, 0);
        }
        wrl(m, f + 2, self.first_real_page);
        if self.display_type == 2 {
            // the byte-colour bitmap starts out filled with 0xff
            m.mem.fill_display(0xFFFF);
        }
        wr(m, f + 37, self.display_type);
        wr(m, f + 38, self.width);
        wr(m, f + 39, self.height);
    }
    /// GVWMAIN 0xc600: command word 0 (1-based), status word 1. Commands 5-7 only repaint the
    /// host window from display memory; Pilot has already changed the bitmap itself.
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        let rect_ok = |m: &mut Machine, me: &DisplayAgent| {
            let (x, y, w, h) = (rd(m, f + 8) as i16 as i32, rd(m, f + 9) as i16 as i32, rd(m, f + 10) as i16 as i32, rd(m, f + 11) as i16 as i32);
            if x < 0 || y < 0 || w <= 0 || h <= 0 || x + w > me.width as i32 || y + h > me.height as i32 {
                None
            } else {
                Some((x as u16, y as u16, w as u16, h as u16))
            }
        };
        let status = match rd(m, f) {
            1 => {
                // setCLTEntry: only with a byte-per-pixel display
                let i = rd(m, f + 36) as usize;
                if self.display_type != 2 {
                    3
                } else if i > 255 {
                    2
                } else {
                    if std::env::var_os("GVWIN_TRACE_CLT").is_some() {
                        eprintln!("setCLT {i} {:04x} {:04x}", rd(m, f + 4), rd(m, f + 5));
                    }
                    self.clt[i] = clt_from_words(rd(m, f + 4), rd(m, f + 5));
                    host.display_changed(0, 0, self.width, self.height);
                    0
                }
            }
            2 => {
                let i = rd(m, f + 36) as usize;
                let max = match self.display_type {
                    0 => 1,
                    1 => 15,
                    _ => 255,
                };
                if i > max {
                    2
                } else {
                    let c = self.clt[i];
                    wr(m, f + 4, (((c >> 8) & 0xFF) << 8) as u16 | ((c >> 16) & 0xFF) as u16);
                    wr(m, f + 5, (c & 0xFF) as u16);
                    0
                }
            }
            3 => {
                // setBackground: rebuild the cursor and repaint everything
                self.complemented = rd(m, f + 35) != 0;
                self.load_cursor(m, f, host);
                host.display_changed(0, 0, self.width, self.height);
                0
            }
            4 => {
                // setCursorPattern leaves the status word alone
                self.load_cursor(m, f, host);
                return;
            }
            5 | 6 => match rect_ok(m, self) {
                Some((x, y, w, h)) => {
                    host.display_changed(x, y, w, h);
                    0
                }
                None => 4,
            },
            7 => match rect_ok(m, self) {
                None => 4,
                Some(_) if rd(m, f + 34) > 3 => 1,
                Some((x, y, w, h)) => {
                    host.display_changed(x, y, w, h);
                    0
                }
            },
            _ => 1,
        };
        wr(m, f + 1, status);
    }
    fn load_cursor(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        for i in 0..16 {
            self.cursor[i] = rd(m, f + 14 + i as u32);
        }
        self.mp_cursor = None;
        host.cursor_pattern(&self.cursor);
    }
}

/// A CLT entry as Windows' PALETTEENTRY in words 4-5 (red, green, blue, flags) -> 0xRRGGBB.
fn clt_from_words(w0: u16, w1: u16) -> u32 {
    let (r, g, b) = (w0 & 0xFF, w0 >> 8, w1 & 0xFF);
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}
