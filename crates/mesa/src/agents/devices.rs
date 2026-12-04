//! The individual Guam agents (GVWMAIN dskagent.c, fpyagent.c, ethagent.c, printer.c, beep.c,
//! mouseagt.c, sta.c, display.c, processor agent). FCB layouts: Pilot *IOFaceGuam records.

use super::Host;
use crate::machine::Machine;
use std::io::{Read, Seek, SeekFrom, Write};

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
    file: Option<std::fs::File>,
    pub cylinders: u16,
    pub reads: u64,
    pub writes: u64,
}
impl DiskAgent {
    pub fn open(path: &std::path::Path) -> std::io::Result<DiskAgent> {
        let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
        let len = file.metadata()?.len();
        Ok(DiskAgent { file: Some(file), cylinders: (len >> 14).min(65535) as u16, reads: 0, writes: 0 })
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
        let mut buf = [0u8; 512];
        for p in 0..count {
            let off = (lba + p) as u64 * 512;
            match cmd {
                2 => {
                    for i in 0..256u32 {
                        let w = m.mem.peek(data + i).unwrap_or(0);
                        // GVWIN001.DSK stores words little-endian (GVWMAIN copies pages as-is)
                        buf[(i * 2) as usize] = w as u8;
                        buf[(i * 2 + 1) as usize] = (w >> 8) as u8;
                    }
                    if file.seek(SeekFrom::Start(off)).and_then(|_| file.write_all(&buf)).is_err() {
                        return 12;
                    }
                    self.writes += 1;
                }
                _ => {
                    buf.fill(0);
                    if file.seek(SeekFrom::Start(off)).and_then(|_| file.read_exact(&mut buf)).is_err() {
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
            let _ = f.sync_data();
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
}
impl ParallelAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        wrl(m, f, 0);
        wr(m, f + 2, 0);
        wr(m, f + 3, 0);
        wr(m, f + 4, 0);
        wr(m, f + 5, 1); // numberOfPorts
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        if rd(m, f + 3) != 0 {
            wr(m, f + 4, 1);
            return;
        }
        wr(m, f + 4, 0);
        let mut iocb = rdl(m, f);
        let mut guard = 0;
        while iocb != 0 && guard < 1000 {
            guard += 1;
            if rd(m, iocb + 8) == 0 {
                let buf = rdl(m, iocb);
                let len = rd(m, iocb + 2) as u32;
                let port = rd(m, iocb + 3);
                let mode = rd(m, iocb + 4); // 0 put, 1 get
                let what = rd(m, iocb + 5); // 0 control, 1 data
                let mut n = 0;
                if mode == 0 && what == 1 {
                    let mut data = Vec::with_capacity(len as usize);
                    for i in 0..len {
                        let w = rd(m, buf + i / 2);
                        data.push(if i & 1 == 0 { (w >> 8) as u8 } else { w as u8 });
                    }
                    host.parallel_out(port, &data);
                    self.bytes_out += len as u64;
                    n = len;
                } else if mode == 0 {
                    n = len;
                }
                wr(m, iocb + 9, n as u16);
                wr(m, iocb + 8, 1);
                m.raise_interrupt(rd(m, f + 2));
            }
            iocb = rdl(m, iocb + 6);
        }
    }
}

// ------------------------------------------------------------------ keyboard (5)
pub struct KeyboardAgent {
    pub keys: [u16; 7],
}
impl Default for KeyboardAgent {
    fn default() -> Self {
        KeyboardAgent { keys: [0xFFFF; 7] }
    }
}
impl KeyboardAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        self.update(m, f);
    }
    pub fn update(&mut self, m: &mut Machine, f: u32) {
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
    pub fn release_all(&mut self) {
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
    pub x: i16,
    pub y: i16,
    pub cursor_dx: i16,
    pub cursor_dy: i16,
}
impl MouseAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..7 {
            wr(m, f + i, 0);
        }
    }
    pub fn update(&mut self, m: &mut Machine, f: u32) {
        wr(m, f, self.x as u16);
        wr(m, f + 1, self.y as u16);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        match rd(m, f + 6) {
            1 => {
                self.x = rd(m, f + 4) as i16;
                self.y = rd(m, f + 5) as i16;
                host.warp_mouse(self.x, self.y);
                self.update(m, f);
            }
            2 => {
                self.cursor_dx = rd(m, f + 4) as i16;
                self.cursor_dy = rd(m, f + 5) as i16;
                wr(m, f + 2, self.cursor_dx as u16);
                wr(m, f + 3, self.cursor_dy as u16);
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ stream (9)
/// CoProcessor stream agent; services are attached by the host layer (hostsvc). Until a
/// service is registered for a server ID, connects fail like an absent PC service.
#[derive(Default)]
pub struct StreamAgent;
impl StreamAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..12 {
            wr(m, f + i, 0);
        }
        wr(m, f + 10, 1); // agentStopped
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 9) != 0 {
            wr(m, f + 10, 1);
            return;
        }
        wr(m, f + 10, 0);
        if rdl(m, f) == 0 {
            return;
        }
        wr(m, f + 6, 2); // headResult := error
    }
}

// ------------------------------------------------------------------ tty (11)
#[derive(Default)]
pub struct TtyAgent;
impl TtyAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..14 {
            wr(m, f + i, 0);
        }
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        wr(m, f + 2, 0); // success
        wr(m, f + 1, 0);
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
}
impl DisplayAgent {
    pub fn new(display_type: u16, width: u16, height: u16, first_real_page: u32) -> Self {
        let mut clt = [0u32; 256];
        clt[0] = 0xFFFFFF;
        clt[255] = 0x000000;
        DisplayAgent { display_type, width, height, first_real_page, clt, complemented: false, cursor: [0; 16] }
    }
    /// Words per scan line in display memory (byte colour lines are padded to 512 pixels).
    pub fn words_per_line(&self) -> usize {
        match self.display_type {
            2 => ((self.width as usize + 511) / 512) * 512 / 2,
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
        wr(m, f + 37, self.display_type);
        wr(m, f + 38, self.width);
        wr(m, f + 39, self.height);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        let status = match rd(m, f) {
            0 => 0,
            1 | 2 => {
                let i = rd(m, f + 36) as usize;
                if i > 255 {
                    2
                } else if rd(m, f) == 1 {
                    let (w0, w1) = (rd(m, f + 4), rd(m, f + 5));
                    let (r, g, b) = (w0 & 0xFF, w0 >> 8, w1 & 0xFF);
                    self.clt[i] = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                    host.display_changed(0, 0, self.width, self.height);
                    0
                } else {
                    let c = self.clt[i];
                    wr(m, f + 4, (((c >> 8) & 0xFF) << 8) as u16 | ((c >> 16) & 0xFF) as u16);
                    wr(m, f + 5, (c & 0xFF) as u16);
                    0
                }
            }
            3 => {
                self.complemented = rd(m, f + 35) != 0;
                host.display_changed(0, 0, self.width, self.height);
                0
            }
            4 => {
                for i in 0..16 {
                    self.cursor[i] = rd(m, f + 14 + i as u32);
                }
                host.cursor_pattern(&self.cursor);
                0
            }
            5 => {
                let (x, y, w, h) = (rd(m, f + 8), rd(m, f + 9), rd(m, f + 10), rd(m, f + 11));
                host.display_changed(x, y, w, h);
                0
            }
            6 => self.copy_rect(m, f, host),
            7 => self.pattern_fill(m, f, host),
            _ => 1,
        };
        wr(m, f + 1, status);
    }

    fn bpp(&self) -> u32 {
        match self.display_type {
            2 => 8,
            1 => 4,
            _ => 1,
        }
    }
    fn pixel_addr(&self, m: &Machine, x: u32, y: u32) -> Option<(u32, u32)> {
        let fv = m.mem.display_first_virtual?;
        let bit = y as u64 * self.words_per_line() as u64 * 16 + x as u64 * self.bpp() as u64;
        Some((fv * 256 + (bit / 16) as u32, (bit % 16) as u32))
    }
    fn get_px(&self, m: &Machine, x: u32, y: u32) -> u32 {
        let Some((a, b)) = self.pixel_addr(m, x, y) else { return 0 };
        let w = m.mem.peek(a).unwrap_or(0) as u32;
        let bpp = self.bpp();
        (w >> (16 - b - bpp)) & ((1 << bpp) - 1)
    }
    fn set_px(&self, m: &mut Machine, x: u32, y: u32, v: u32) {
        let Some((a, b)) = self.pixel_addr(m, x, y) else { return };
        let bpp = self.bpp();
        let sh = 16 - b - bpp;
        let mask = (((1u32 << bpp) - 1) << sh) as u16;
        let w = m.mem.peek(a).unwrap_or(0);
        m.mem.poke(a, (w & !mask) | (((v << sh) as u16) & mask));
    }
    fn copy_rect(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) -> u16 {
        let (dx, dy, w, h) = (rd(m, f + 8) as u32, rd(m, f + 9) as u32, rd(m, f + 10) as u32, rd(m, f + 11) as u32);
        let (sx, sy) = (rd(m, f + 12) as u32, rd(m, f + 13) as u32);
        if dx + w > self.width as u32 || dy + h > self.height as u32 {
            return 4;
        }
        if sx + w > self.width as u32 || sy + h > self.height as u32 {
            return 5;
        }
        let mut tmp = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                tmp[(y * w + x) as usize] = self.get_px(m, sx + x, sy + y);
            }
        }
        for y in 0..h {
            for x in 0..w {
                self.set_px(m, dx + x, dy + y, tmp[(y * w + x) as usize]);
            }
        }
        host.display_changed(dx as u16, dy as u16, w as u16, h as u16);
        0
    }
    fn pattern_fill(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) -> u16 {
        let (dx, dy, w, h) = (rd(m, f + 8) as u32, rd(m, f + 9) as u32, rd(m, f + 10) as u32, rd(m, f + 11) as u32);
        if dx + w > self.width as u32 || dy + h > self.height as u32 {
            return 4;
        }
        let pat: Vec<u16> = (0..4).map(|i| rd(m, f + 30 + i)).collect();
        let mode = rd(m, f + 34);
        let map = [rd(m, f + 6) as u32, rd(m, f + 7) as u32];
        for y in 0..h {
            let pw = pat[((dy + y) % 4) as usize];
            for x in 0..w {
                let bit = (pw >> (15 - ((dx + x) % 16))) & 1;
                let v = if self.bpp() == 1 { bit as u32 } else { map[bit as usize] };
                let old = self.get_px(m, dx + x, dy + y);
                let nv = match mode {
                    0 => v,
                    1 => old & v,
                    2 => old | v,
                    _ => old ^ v,
                };
                self.set_px(m, dx + x, dy + y, nv);
            }
        }
        host.display_changed(dx as u16, dy as u16, w as u16, h as u16);
        0
    }
}
