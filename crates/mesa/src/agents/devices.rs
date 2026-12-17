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

/// A debugging switch, read once (per-call lookups are slow where the environment belongs to
/// the UEFI shell).
fn trace_flag(cell: &'static std::sync::OnceLock<bool>, name: &str) -> bool {
    *cell.get_or_init(|| std::env::var_os(name).is_some())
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
        Ok(DiskAgent {
            file: Some(file),
            cylinders: (pages >> 5).min(65535) as u16,
            reads: 0,
            writes: 0,
        })
    }
    pub fn none() -> DiskAgent {
        DiskAgent {
            file: None,
            cylinders: 0,
            reads: 0,
            writes: 0,
        }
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
                static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let trace = trace_flag(&TRACE, "GVWIN_TRACE_DISK");
                let before = (
                    rd(m, iocb + 14),
                    rd(m, iocb + 15),
                    rd(m, iocb + 19),
                    rd(m, iocb + 20),
                    rdl(m, iocb + 16),
                );
                let status = self.execute(m, iocb);
                if trace {
                    eprintln!(
                        "disk: cyl={} hs={:#06x} cmd={} count={} data={:#x} -> status {}",
                        before.0, before.1, before.2, before.3, before.4, status
                    );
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
        let Some(file) = self.file.as_mut() else {
            return 2;
        };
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
                            let w = buf[(i * 2) as usize] as u16
                                | ((buf[(i * 2 + 1) as usize] as u16) << 8);
                            m.mem.peek(data + i) == Some(w)
                        });
                        if equal {
                            return 8;
                        }
                    }
                    for i in 0..256u32 {
                        let w = buf[(i * 2) as usize] as u16
                            | ((buf[(i * 2 + 1) as usize] as u16) << 8);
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
        wr(
            m,
            iocb + 15,
            ((((n >> 4) & 1) as u16) << 8) | (n & 15) as u16,
        );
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
/// A diskette in the drive: a raw sector image (sectors in cylinder, head, sector order).
pub struct FloppyImage {
    file: std::fs::File,
    writable: bool,
    cylinders: u32,
    heads: u32,
    sectors: u32,
}

impl FloppyImage {
    /// The PC formats by image size: (cylinders, heads, sectors per track).
    fn geometry(len: u64) -> Option<(u32, u32, u32)> {
        Some(match len {
            163_840 => (40, 1, 8),
            184_320 => (40, 1, 9),
            327_680 => (40, 2, 8),
            368_640 => (40, 2, 9),
            737_280 => (80, 2, 9),
            1_228_800 => (80, 2, 15),
            1_474_560 => (80, 2, 18),
            1_720_320 => (80, 2, 21),
            2_949_120 => (80, 2, 36),
            _ => return None,
        })
    }

    /// Open an image; read-only files are write-protected diskettes.
    pub fn open(path: &std::path::Path) -> Result<FloppyImage, String> {
        let (file, writable) = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
        {
            Ok(f) => (f, true),
            Err(_) => (
                std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?,
                false,
            ),
        };
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let (cylinders, heads, sectors) = Self::geometry(len)
            .ok_or_else(|| format!("{}: {len} bytes is not a floppy image size", path.display()))?;
        Ok(FloppyImage {
            file,
            writable,
            cylinders,
            heads,
            sectors,
        })
    }

    /// Byte offset of (cylinder, head, sector 1-based), if on the diskette.
    fn offset(&self, cyl: u32, head: u32, sector: u32) -> Option<u64> {
        (cyl < self.cylinders && head < self.heads && sector >= 1 && sector <= self.sectors)
            .then(|| (((cyl * self.heads + head) * self.sectors + sector - 1) as u64) * 512)
    }

    fn read(&mut self, at: u64, buf: &mut [u8; 512]) -> bool {
        use std::io::{Read, Seek, SeekFrom};
        self.file.seek(SeekFrom::Start(at)).is_ok() && self.file.read_exact(buf).is_ok()
    }

    fn write(&mut self, at: u64, buf: &[u8]) -> bool {
        use std::io::{Seek, SeekFrom, Write};
        self.file.seek(SeekFrom::Start(at)).is_ok() && self.file.write_all(buf).is_ok()
    }
}

/// GVWMAIN fpyagent.c (0x5a34 transition, 0x584c call, 0x5d6c start, 0x6008 completion), with
/// a disk image in place of the PC's drive A: through the BIOS (INT 13h). FCB (0x2c bytes):
/// 0-1 next IOCB, 2 interrupt selector, 3 stop agent, 4 agent stopped, 5 number of DCBs, then
/// 16-byte DCBs: device type, cylinders, heads, sectors per track, ready, disk changed, two
/// sided, suggested tries. IOCB: 0 device, 1 function (0 nop, 1 read, 2 write, 3 write deleted,
/// 4 read ID, 5 format), 2 cylinder, 3 head (high byte) / sector (low byte, from 1), 4-5 data,
/// 6 bit 15 increment data pointer, 7 count, 8 density, 9 sector length (words), 10 sectors
/// per track, 11 status (FloppyDiskFace.Status), 12-13 next IOCB.
#[derive(Default)]
pub struct FloppyAgent {
    fcb: u32,
    image: Option<FloppyImage>,
    /// the diskette was changed since the last operation (the BIOS change line)
    changed: bool,
}

/// FloppyDiskFace.Status as GVWMAIN 0x6008 maps the BIOS status bytes.
mod fstatus {
    pub const GOOD: u16 = 1;
    /// BIOS 6, change line active
    pub const DISK_CHANGE: u16 = 2;
    /// BIOS 0x80 time-out (no diskette), 0x20 / 0x40 / 5
    pub const NOT_READY: u16 = 3;
    /// BIOS 2 / 4 (address mark or sector not found)
    pub const RECORD_NOT_FOUND: u16 = 6;
    /// BIOS 3, write protected
    pub const WRITE_FAULT: u16 = 10;
    pub const MEMORY_ERROR: u16 = 11;
    pub const INVALID_OPERATION: u16 = 12;
    /// a device number above 2
    pub const OTHER_ERROR: u16 = 14;
}

impl FloppyAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        self.fcb = f;
        wrl(m, f, 0);
        wr(m, f + 2, 0);
        wr(m, f + 3, 0);
        wr(m, f + 4, 0);
        // GVWMAIN 0x5a34: one DCB per BIOS floppy drive; the port has drive A:
        wr(m, f + 5, 1);
        self.set_dcb(m);
    }

    /// The DCB from the drive's BIOS parameters (0x6d78 device type from INT 13h AH=8: 40
    /// cylinders 0x13; 80 cylinders with 15 / 18 / 36 sectors 0x15 / 0x17 / 0x16; else 0x13),
    /// ready, not changed, two sided, one try. Without a diskette it is a 1.44 MB drive.
    fn set_dcb(&self, m: &mut Machine) {
        let (c, h, s) = self
            .image
            .as_ref()
            .map(|i| (i.cylinders, i.heads, i.sectors))
            .unwrap_or((80, 2, 18));
        let kind = match (c, s) {
            (80, 15) => 0x15,
            (80, 18) => 0x17,
            (80, 36) => 0x16,
            _ => 0x13,
        };
        let d = self.fcb + 6;
        for (i, v) in [kind, c as u16, h as u16, s as u16, 1, 0, 1, 1]
            .iter()
            .enumerate()
        {
            wr(m, d + i as u32, *v);
        }
    }

    /// Put a diskette in the drive (None: take it out). The next operation reports the change.
    pub fn insert(&mut self, m: &mut Machine, image: Option<FloppyImage>) {
        self.image = image;
        self.changed = true;
        if self.fcb != 0 {
            self.set_dcb(m);
        }
    }

    /// A diskette is in the drive from the start (no change to report).
    pub fn load(&mut self, m: &mut Machine, image: FloppyImage) {
        self.insert(m, Some(image));
        self.changed = false;
    }

    pub fn call(&mut self, m: &mut Machine, f: u32) {
        // GVWMAIN 0x584c: stopping finishes the current operation and acknowledges
        if rd(m, f + 3) == 1 {
            wr(m, f + 4, 1);
            return;
        }
        // a chain whose first IOCB is done has nothing new
        let mut iocb = rdl(m, f);
        if iocb == 0 || rd(m, iocb + 11) != 0 {
            return;
        }
        let mut guard = 0;
        while iocb != 0 && guard < 1000 {
            guard += 1;
            let status = self.execute(m, iocb);
            wr(m, iocb + 11, status);
            m.raise_interrupt(rd(m, f + 2));
            iocb = rdl(m, iocb + 12);
        }
    }

    /// One IOCB, returning its status.
    fn execute(&mut self, m: &mut Machine, iocb: u32) -> u16 {
        use fstatus::*;
        let device = rd(m, iocb);
        if device > 2 {
            return OTHER_ERROR;
        }
        let function = rd(m, iocb + 1);
        let count = rd(m, iocb + 7);
        // 0x613e: a transfer of nothing is done at once
        if function != 0 && count == 0 {
            return GOOD;
        }
        // drives B: and C: are not there (BIOS time-out)
        let Some(img) = self.image.as_mut().filter(|_| device == 0) else {
            return NOT_READY;
        };
        if std::mem::take(&mut self.changed) {
            return DISK_CHANGE;
        }
        match function {
            // 0x60e2: read cylinder 1 sector 1 and write it back: the drive's state, write
            // protection included
            0 => {
                let mut buf = [0u8; 512];
                let at = img.offset(1, 0, 1).unwrap_or(0);
                if !img.read(at, &mut buf) {
                    return RECORD_NOT_FOUND;
                }
                if !img.writable {
                    return WRITE_FAULT;
                }
                if img.write(at, &buf) {
                    GOOD
                } else {
                    WRITE_FAULT
                }
            }
            1 | 2 => {
                if function == 2 && !img.writable {
                    return WRITE_FAULT;
                }
                let incr = rd(m, iocb + 6) & 0x8000 != 0;
                let words = (rd(m, iocb + 9) as u32).clamp(1, 256);
                let mut data = rdl(m, iocb + 4);
                let mut left = count;
                while left > 0 {
                    let cyl = rd(m, iocb + 2) as u32;
                    let hs = rd(m, iocb + 3);
                    let (head, sector) = ((hs >> 8) as u32, (hs & 0xff) as u32);
                    let Some(at) = img.offset(cyl, head, sector) else {
                        return RECORD_NOT_FOUND;
                    };
                    let mut buf = [0u8; 512];
                    // the sector's bytes are big-endian words in Pilot's memory (0xd005 swaps)
                    if function == 1 {
                        if !img.read(at, &mut buf) {
                            return RECORD_NOT_FOUND;
                        }
                        for i in 0..words {
                            let w =
                                u16::from_be_bytes([buf[2 * i as usize], buf[2 * i as usize + 1]]);
                            if !m.mem.poke(data + i, w) {
                                return MEMORY_ERROR;
                            }
                        }
                    } else {
                        if !img.read(at, &mut buf) {
                            return RECORD_NOT_FOUND;
                        }
                        for i in 0..words {
                            let Some(w) = m.mem.peek(data + i) else {
                                return MEMORY_ERROR;
                            };
                            buf[2 * i as usize..2 * i as usize + 2]
                                .copy_from_slice(&w.to_be_bytes());
                        }
                        if !img.write(at, &buf) {
                            return WRITE_FAULT;
                        }
                    }
                    // 0x6af8: the address moves on (sector, head, cylinder), the data pointer
                    // by the sector length when asked, the count down
                    let linear = (cyl * img.heads + head) * img.sectors + sector;
                    let (track, s) = (linear / img.sectors, linear % img.sectors + 1);
                    wr(m, iocb + 2, (track / img.heads) as u16);
                    wr(m, iocb + 3, (((track % img.heads) as u16) << 8) | s as u16);
                    if incr {
                        data += words;
                        wrl(m, iocb + 4, data);
                    }
                    left -= 1;
                    wr(m, iocb + 7, left);
                }
                GOOD
            }
            // 0x5f19: every track of the diskette is formatted (the BIOS fills sectors with
            // 0xF6); 0x637b: the address is left after `count` tracks and the count at 0
            5 => {
                if !img.writable {
                    return WRITE_FAULT;
                }
                let track = vec![0xf6u8; img.sectors as usize * 512];
                for t in 0..img.cylinders * img.heads {
                    if !img.write(t as u64 * track.len() as u64, &track) {
                        return WRITE_FAULT;
                    }
                }
                let sector = rd(m, iocb + 3) & 0xff;
                wr(
                    m,
                    iocb + 3,
                    (((count as u32 % img.heads) as u16) << 8) | sector,
                );
                wr(m, iocb + 2, (count as u32 / img.heads) as u16);
                wr(m, iocb + 7, 0);
                GOOD
            }
            // GVWMAIN leaves write-deleted-data and read-ID requests unanswered
            _ => INVALID_OPERATION,
        }
    }
}

// ------------------------------------------------------------------ network (3)
/// A host network the Ethernet agent sends and receives whole Ethernet frames on (GVWMAIN used
/// its EVD.386 driver over NDIS or ODI).
pub trait NetDevice {
    /// Send one frame (destination, source, type, data).
    fn send(&mut self, frame: &[u8]) -> bool;
    /// The next frame that arrived, if any (non-blocking).
    fn recv(&mut self) -> Option<Vec<u8>>;
}

/// GVWMAIN ethagent.c (0x7020 transition, 0x72a8 call, 0x7430 poll). FCB (15 words): 0-1
/// receive IOCB chain, 2-3 transmit IOCB chain, 4 receive / 5 transmit interrupt selector, 6
/// stopAgent, 7 receiveStopped, 8 transmitStopped, 9 hearSelf, 10-12 processor ID, 13
/// packetsMissed. IOCB: 0-1 buffer, 2 buffer length (bytes), 3 actual length, 4 status in the
/// low byte (1 in progress, 2 completed OK, 8 bad CRC, 0x20 packet too long), 5 retries, 6-7
/// next IOCB. Frame bytes are packed two to a word, the first in the high byte.
pub struct NetworkAgent {
    id: [u16; 3],
    pub device: Option<Box<dyn NetDevice>>,
    /// receive IOCBs handed over by Pilot, not yet filled
    receive: std::collections::VecDeque<u32>,
    stopped: bool,
    pub sent: u64,
    pub received: u64,
}

/// The largest frame GVWMAIN sends (0x600 bytes) or receives.
const MAX_FRAME: usize = 0x600;
const S_COMPLETED: u16 = 2;
const S_BAD_CRC: u16 = 8;
const S_TOO_LONG: u16 = 0x20;

impl NetworkAgent {
    pub fn new(id: [u16; 3]) -> Self {
        NetworkAgent {
            id,
            device: None,
            receive: Default::default(),
            stopped: true,
            sent: 0,
            received: 0,
        }
    }
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..15 {
            wr(m, f + i, 0);
        }
        // GVWMAIN 0x71b6: both directions stopped, hearSelf off
        wr(m, f + 7, 1);
        wr(m, f + 8, 1);
        for i in 0..3 {
            wr(m, f + 10 + i, self.id[i as usize]);
        }
    }
    fn status(m: &mut Machine, iocb: u32, st: u16) {
        let w = rd(m, iocb + 4);
        wr(m, iocb + 4, (w & 0xFF00) | st);
    }
    pub fn call(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 6) != 0 {
            wr(m, f + 7, 1);
            wr(m, f + 8, 1);
            self.stopped = true;
            self.receive.clear();
            if let Some(d) = self.device.as_mut() {
                while d.recv().is_some() {}
            }
            return;
        }
        wr(m, f + 7, 0);
        wr(m, f + 8, 0);
        if self.stopped {
            self.receive.clear();
            self.stopped = false;
        }
        // receive buffers: every IOCB of the chain not queued yet
        let mut r = rdl(m, f);
        let mut guard = 0;
        while r != 0 && guard < 256 {
            guard += 1;
            // not one already filled and not yet taken back by Pilot
            if rd(m, r + 4) & 0xFF <= 1 && !self.receive.contains(&r) {
                self.receive.push_back(r);
            }
            r = rdl(m, r + 6);
        }
        // transmissions: the whole chain, in order
        let mut t = rdl(m, f + 2);
        let hear_self = rd(m, f + 9) != 0;
        let mut any = false;
        guard = 0;
        while t != 0 && guard < 256 {
            guard += 1;
            any = true;
            let len = rd(m, t + 2) as usize;
            let st = if len > MAX_FRAME {
                S_TOO_LONG
            } else {
                let buf = rdl(m, t);
                let mut frame = Vec::with_capacity(len + 1);
                for i in 0..(len as u32).div_ceil(2) {
                    let w = rd(m, buf + i);
                    frame.push((w >> 8) as u8);
                    frame.push(w as u8);
                }
                frame.truncate(len);
                let ok = match self.device.as_mut() {
                    Some(d) => len >= 14 && d.send(&frame),
                    None => false,
                };
                if ok {
                    self.sent += 1;
                    wr(m, t + 3, len as u16);
                    wr(m, t + 5, 0);
                    if hear_self {
                        self.deliver(m, f, &frame);
                    }
                    S_COMPLETED
                } else {
                    S_BAD_CRC
                }
            };
            Self::status(m, t, st);
            t = rdl(m, t + 6);
        }
        if any {
            m.raise_interrupt(rd(m, f + 5));
        }
    }
    /// Put a frame into the next receive buffer (GVWMAIN 0x75b6); without one it is missed.
    fn deliver(&mut self, m: &mut Machine, f: u32, frame: &[u8]) -> bool {
        let Some(iocb) = self.receive.pop_front() else {
            wr(m, f + 13, rd(m, f + 13).wrapping_add(1));
            return false;
        };
        let buf = rdl(m, iocb);
        let cap = rd(m, iocb + 2) as usize;
        let n = frame.len().min(cap);
        for (i, c) in frame[..n].chunks(2).enumerate() {
            let w = ((c[0] as u16) << 8) | *c.get(1).unwrap_or(&0) as u16;
            wr(m, buf + i as u32, w);
        }
        wr(m, iocb + 3, n as u16);
        Self::status(
            m,
            iocb,
            if n == frame.len() {
                S_COMPLETED
            } else {
                S_TOO_LONG
            },
        );
        self.received += 1;
        true
    }
    /// Frames from the host network for this machine: its processor ID, broadcast or
    /// multicast (the low bit of the first byte); its own frames only with hearSelf.
    pub fn poll(&mut self, m: &mut Machine, f: u32) {
        if self.stopped {
            if let Some(d) = self.device.as_mut() {
                while d.recv().is_some() {}
            }
            return;
        }
        let me: Vec<u8> = self.id.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut any = false;
        while !self.receive.is_empty() {
            let Some(frame) = self.device.as_mut().and_then(|d| d.recv()) else {
                break;
            };
            if frame.len() < 14 || frame.len() > MAX_FRAME {
                continue;
            }
            let to_me = frame[..6] == me[..] || frame[0] & 1 != 0;
            let from_me = frame[6..12] == me[..];
            if !to_me || from_me {
                continue;
            }
            any |= self.deliver(m, f, &frame);
        }
        if any {
            m.raise_interrupt(rd(m, f + 4));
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
    last_apply: Option<crate::clock::Instant>,
}
impl Default for KeyboardAgent {
    fn default() -> Self {
        KeyboardAgent {
            keys: [0xFFFF; 7],
            queue: Default::default(),
            last_apply: None,
        }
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
        let now = crate::clock::Instant::now();
        if self
            .last_apply
            .map_or(true, |t| now.duration_since(t) >= KEY_EVENT_SPACING)
        {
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
    /// hot spot of the current cursor shape inside its 16x16 bitmap. Pilot never tells the
    /// agent directly; it is learned from the position compensation that comes with every
    /// shape change (see `call`).
    pub hot_x: u16,
    pub hot_y: u16,
    /// the display agent just loaded a new cursor shape: the next setPosition is the shape's
    /// hot-spot compensation, not a genuine pointer warp
    shape_pending: bool,
    moved: bool,
}
/// GVWMAIN 0xa5dc / 0xa268 / 0xa528, as devhawala/dwarf's MouseAgent reads it. FCB words:
/// 0-1 position, 2-3 cursor offset (written by Pilot), 4-5 new position, 6 command. The
/// position Pilot sees is the host pointer minus the cursor hot spot - equivalently the
/// cursor bitmap's top-left corner, since the bitmap is drawn with its hot spot at the host
/// pointer. When Pilot changes the cursor shape it issues setPosition with the position the
/// new bitmap's top-left corner must have for the hot spot to stay over the same display
/// pixel. Moving the host pointer there is wrong twice over: the user is not pointing anywhere
/// new, and the synthetic motion re-triggers hit-testing, which flips the shape back, which
/// nudges the position again - the cursor oscillates. Instead the difference between the old
/// and the requested position is exactly the change in the shape's hot spot: absorb it into
/// `hot_x`/`hot_y`, leave the host pointer alone and recompute the logical position. A
/// setPosition that does not follow a shape change is a genuine warp and still moves the
/// host pointer.
impl MouseAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..7 {
            wr(m, f + i, 0);
        }
        self.moved = true;
        self.update(m, f);
    }
    /// The display agent loaded a new cursor bitmap.
    pub fn shape_loaded(&mut self) {
        self.shape_pending = true;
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
            wr(m, f, (self.host_x as u16).wrapping_sub(self.hot_x));
            wr(m, f + 1, (self.host_y as u16).wrapping_sub(self.hot_y));
        }
    }
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        match rd(m, f + 6) {
            1 => {
                let (nx, ny) = (rd(m, f + 4), rd(m, f + 5));
                let (px, py) = (rd(m, f), rd(m, f + 1));
                if self.shape_pending {
                    self.shape_pending = false;
                    self.hot_x = (self.hot_x as i32 + (px as i32 - nx as i32)).clamp(0, 15) as u16;
                    self.hot_y = (self.hot_y as i32 + (py as i32 - ny as i32)).clamp(0, 15) as u16;
                    wr(m, f, (self.host_x as u16).wrapping_sub(self.hot_x));
                    wr(m, f + 1, (self.host_y as u16).wrapping_sub(self.hot_y));
                } else if (nx, ny) != (px, py) {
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
        DisplayAgent {
            display_type,
            width,
            height,
            first_real_page,
            clt,
            complemented: false,
            cursor: [0; 16],
            mp_cursor: None,
        }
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
            let (x, y, w, h) = (
                rd(m, f + 8) as i16 as i32,
                rd(m, f + 9) as i16 as i32,
                rd(m, f + 10) as i16 as i32,
                rd(m, f + 11) as i16 as i32,
            );
            if x < 0
                || y < 0
                || w <= 0
                || h <= 0
                || x + w > me.width as i32
                || y + h > me.height as i32
            {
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
                    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                    if trace_flag(&TRACE, "GVWIN_TRACE_CLT") {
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
                    wr(
                        m,
                        f + 4,
                        (((c >> 8) & 0xFF) << 8) as u16 | ((c >> 16) & 0xFF) as u16,
                    );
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

#[cfg(test)]
mod floppy_tests {
    use super::*;
    use crate::mem::Memory;

    const FCB: u32 = 0x1000;
    const IOCB: u32 = 0x1100;
    const DATA: u32 = 0x2000;

    /// Run one IOCB: function, cylinder, head, sector, count; returns its status.
    fn run(
        m: &mut Machine,
        fl: &mut FloppyAgent,
        function: u16,
        c: u16,
        h: u16,
        s: u16,
        count: u16,
    ) -> u16 {
        let fields = [
            0,
            function,
            c,
            (h << 8) | s,
            DATA as u16,
            (DATA >> 16) as u16,
            0x8000,
            count,
            1,
            256,
            18,
            0,
            0,
            0,
        ];
        for (i, v) in fields.iter().enumerate() {
            wr(m, IOCB + i as u32, *v);
        }
        wrl(m, FCB, IOCB);
        fl.call(m, FCB);
        rd(m, IOCB + 11)
    }

    #[test]
    fn image_io() {
        let dir = std::env::temp_dir().join(format!("gvwin-fpy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.img");
        let mut bytes = vec![0u8; 1_474_560];
        // cylinder 0 head 1 sector 18: the last sector of the first cylinder
        bytes[(18 + 17) * 512] = 0x12;
        bytes[(18 + 17) * 512 + 1] = 0x34;
        std::fs::write(&path, &bytes).unwrap();

        let mut m = Machine::new(Memory::new(2048, 65536, 0, 8));
        let mut fl = FloppyAgent::default();
        fl.init(&mut m, FCB);
        assert_eq!(
            (rd(&m, FCB + 5), rd(&m, FCB + 6), rd(&m, FCB + 9)),
            (1, 0x17, 18)
        );
        // no diskette: not ready
        assert_eq!(run(&mut m, &mut fl, 1, 0, 0, 1, 1), fstatus::NOT_READY);
        // a diskette put in: the change is reported once
        fl.insert(&mut m, Some(FloppyImage::open(&path).unwrap()));
        assert_eq!(run(&mut m, &mut fl, 0, 0, 0, 0, 1), fstatus::DISK_CHANGE);
        assert_eq!(run(&mut m, &mut fl, 0, 0, 0, 0, 1), fstatus::GOOD);
        // two sectors across the head: big-endian words, the address and count move on
        assert_eq!(run(&mut m, &mut fl, 1, 0, 1, 18, 2), fstatus::GOOD);
        assert_eq!(m.mem.peek(DATA), Some(0x1234));
        assert_eq!(
            (rd(&m, IOCB + 2), rd(&m, IOCB + 3), rd(&m, IOCB + 7)),
            (1, 0x0002, 0)
        );
        assert_eq!(rdl(&m, IOCB + 4), DATA + 512);
        // a write lands in the file
        m.mem.poke(DATA, 0xabcd);
        assert_eq!(run(&mut m, &mut fl, 2, 79, 1, 18, 1), fstatus::GOOD);
        drop(fl);
        let b = std::fs::read(&path).unwrap();
        assert_eq!(&b[b.len() - 512..b.len() - 510], &[0xab, 0xcd]);
        // past the last cylinder: record not found
        let mut fl = FloppyAgent::default();
        fl.init(&mut m, FCB);
        fl.load(&mut m, FloppyImage::open(&path).unwrap());
        assert_eq!(
            run(&mut m, &mut fl, 1, 80, 0, 1, 1),
            fstatus::RECORD_NOT_FOUND
        );
        // a read-only image is a write-protected diskette
        let mut perm = std::fs::metadata(&path).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&path, perm).unwrap();
        let ro = FloppyImage::open(&path).unwrap();
        if !ro.writable {
            fl.load(&mut m, ro);
            assert_eq!(run(&mut m, &mut fl, 2, 0, 0, 1, 1), fstatus::WRITE_FAULT);
            assert_eq!(run(&mut m, &mut fl, 0, 0, 0, 0, 1), fstatus::WRITE_FAULT);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;
    use crate::mem::Memory;

    fn mouse(f: u32) -> (Machine, MouseAgent) {
        let mut m = Machine::new(Memory::new(2048, 65536, 0, 8));
        let mut mouse = MouseAgent::default();
        mouse.init(&mut m, f);
        mouse.pointer(100, 80);
        mouse.update(&mut m, f);
        (m, mouse)
    }

    struct NoHost;
    impl crate::agents::Host for NoHost {}

    #[test]
    fn position_is_host_pointer_minus_hotspot() {
        let f = 0x1000;
        let (mut m, mut mouse) = mouse(f);
        assert_eq!((rd(&m, f), rd(&m, f + 1)), (100, 80));
        mouse.pointer(101, 80);
        mouse.update(&mut m, f);
        assert_eq!((rd(&m, f), rd(&m, f + 1)), (101, 80));
    }

    #[test]
    fn setposition_after_shape_change_is_hotspot_compensation_not_a_warp() {
        let f = 0x1000;
        let (mut m, mut mouse) = mouse(f);
        // a new cursor shape was loaded, then Pilot compensates its hot spot: the position
        // it asks for is 8 pixels up and left of the current one
        mouse.shape_loaded();
        wr(&mut m, f + 4, 92);
        wr(&mut m, f + 5, 72);
        wr(&mut m, f + 6, 1);
        mouse.call(&mut m, f, &mut NoHost);
        // the host pointer does not move: the difference is the new shape's hot spot
        assert_eq!((mouse.hot_x, mouse.hot_y), (8, 8));
        assert_eq!((mouse.host_x, mouse.host_y), (100, 80));
        // and the logical position is the host pointer minus the hot spot
        assert_eq!((rd(&m, f), rd(&m, f + 1)), (92, 72));
        // the compensation is consumed: a second identical setPosition is a genuine warp
        wr(&mut m, f + 4, 300);
        wr(&mut m, f + 5, 200);
        mouse.call(&mut m, f, &mut NoHost);
        assert_eq!((rd(&m, f), rd(&m, f + 1)), (300, 200));
        assert_eq!((mouse.host_x, mouse.host_y), (300, 200));
        // motion reports the host pointer minus the learned hot spot
        mouse.pointer(110, 90);
        mouse.update(&mut m, f);
        assert_eq!((rd(&m, f), rd(&m, f + 1)), (102, 82));
    }

    #[test]
    fn hotspot_is_clamped_to_the_bitmap() {
        let f = 0x1000;
        let (mut m, mut mouse) = mouse(f);
        mouse.shape_loaded();
        // a compensation larger than the 16x16 bitmap clamps at its edge
        wr(&mut m, f + 4, 60);
        wr(&mut m, f + 5, 130);
        wr(&mut m, f + 6, 1);
        mouse.call(&mut m, f, &mut NoHost);
        assert_eq!((mouse.hot_x, mouse.hot_y), (15, 0));
    }
}
