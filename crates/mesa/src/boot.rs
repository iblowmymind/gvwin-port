//! Machine start-up as GVWMAIN.EXE does it (docs/gvwmain-re.md "Start-up and boot"):
//! germ loading, Boot.Request, register reset, boot XFER, and the run loop with GVWMAIN's
//! interrupt/timeout/agent-poll cadence.

use crate::consts::*;
use crate::machine::{Ex, Machine, XferType, TRANSFER_BUDGET};

/// Where the germ should boot from (GVWMAIN `/l=` modes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootDevice {
    /// action bootPhysicalVolume (2) from anyPilotDisk (64), ordinal 0
    Disk,
    /// action inLoad (0) from the ethernet (6): boot file number, broadcast host, socket 10
    Ethernet,
    /// action inLoad (0) from the stream device (4000): the PC-side boot stream agent
    Stream,
}

const SD_GERM_REQUEST: u32 = 0x3a0; // MDS 0x200 + 2*0xd0

impl Machine {
    /// Load a germ file (512-byte pages of big-endian words): the first page goes to virtual
    /// page 512 (the GFT page), the following pages to virtual pages 1, 2, ...
    pub fn load_germ(&mut self, germ: &[u8]) -> Result<(), String> {
        if germ.len() < 512 {
            return Err("germ file too small".into());
        }
        let pages = germ.len() / 512;
        for p in 0..pages {
            let target = if p == 0 { 512 } else { p as u32 };
            for i in 0..256 {
                let o = p * 512 + i * 2;
                let w = ((germ[o] as u16) << 8) | germ[o + 1] as u16;
                if !self.mem.load_word(target * 256 + i as u32, w) {
                    return Err(format!("germ page {p} -> unmapped virtual page {target}"));
                }
            }
        }
        Ok(())
    }

    /// Parse a GVWMAIN switch string (characters, `\ooo` octal escapes) into 16 words,
    /// MSB-first; codes >= 255 are ignored like GVWMAIN does.
    pub fn parse_switches(s: &str) -> [u16; 16] {
        let mut words = [0u16; 16];
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let mut c = b[i] as u32;
            i += 1;
            if c == b'\\' as u32 && i + 3 <= b.len() {
                if let Ok(v) = u32::from_str_radix(std::str::from_utf8(&b[i..i + 3]).unwrap_or("x"), 8) {
                    c = v;
                    i += 3;
                }
            }
            if c < 0xff {
                words[(c >> 4) as usize] |= 1 << (15 - (c & 15));
            }
        }
        words
    }

    /// Write the 30-word Boot.Request into SD[sFirstGermRequest] (MDS 0x3a0).
    pub fn set_boot_request(&mut self, dev: BootDevice, switches: &str) {
        let mut r = [0u16; 30];
        r[0] = 1838; // currentRequestBasicVersion (03456B)
        match dev {
            BootDevice::Disk => {
                r[1] = 2; // bootPhysicalVolume
                r[2] = 64; // anyPilotDisk
                r[3] = 0;
            }
            BootDevice::Ethernet => {
                r[1] = 0;
                r[2] = 6;
                r[3] = 0;
                r[4] = 0; // boot file number 0000 aa00 0e60
                r[5] = 0xaa00;
                r[6] = 0x0e60;
                r[7] = 0;
                r[8] = 0;
                r[9] = 0xffff;
                r[10] = 0xffff;
                r[11] = 0xffff;
                r[12] = 0x000a;
            }
            BootDevice::Stream => {
                r[1] = 0;
                r[2] = 4000;
                r[3] = 0;
            }
        }
        let sw = Self::parse_switches(switches);
        r[14..30].copy_from_slice(&sw);
        for (i, w) in r.iter().enumerate() {
            self.mem.poke(SD_GERM_REQUEST + i as u32, *w);
        }
    }

    /// Reset registers and perform the boot XFER through SD[sBoot].
    pub fn start(&mut self) -> Result<(), Ex> {
        self.reset_registers();
        let link = self.rd_mds_long(sd_ptr(S_BOOT) as u16)?;
        match self.xfer(link, 0, XferType::Call, false) {
            Ok(()) | Err(Ex::Abort) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Execute up to `max_insns` instructions. Returns Some(reason) if the machine stopped.
    pub fn run(&mut self, max_insns: u64) -> Option<Ex> {
        let end = self.insns + max_insns;
        while self.insns < end {
            if self.running {
                self.saved_pc = self.pc;
                self.saved_sp = self.sp;
                self.saved_wdc = self.wdc;
                if self.ring.is_some() {
                    let (cb, pc) = (self.cb, self.pc);
                    let w = self.mem.peek(cb + (pc as u32 >> 1)).unwrap_or(0) as u32;
                    let w2 = self.mem.peek(cb + (pc as u32 >> 1) + 1).unwrap_or(0) as u32;
                    let bytes = if pc & 1 == 0 { w << 16 | w2 } else { (w << 24) | (w2 << 8) };
                    let e = (self.insns, self.psb >> 3, self.gfi, cb, pc, bytes, self.wdc);
                    let r = self.ring.as_mut().unwrap();
                    let n = r.entries.len();
                    r.entries[r.pos] = e;
                    let sp = self.sp;
                    r.stk[r.pos] = (
                        sp as u8,
                        if sp > 0 { self.stack[sp - 1] } else { 0 },
                        if sp > 1 { self.stack[sp - 2] } else { 0 },
                    );
                    r.pos = (r.pos + 1) % n;
                }
                match self.step() {
                    Ok(()) | Err(Ex::Abort) => {}
                    Err(e) => return Some(e),
                }
            } else {
                // no runnable process: poll the agents and the timer; if nothing is pending,
                // wait a moment and hand control back to the host (GVWMAIN returns to the
                // Windows message loop here)
                if let Some(mut a) = self.agents.take() {
                    a.poll(self);
                    self.agents = Some(a);
                }
                self.tick_timer();
                self.transferred = true;
                // nothing to wake (or interrupts disabled): idle and give the host control
                // back; spinning here would hang the host loop
                if self.wp != 0 && self.wdc != 0 && std::env::var_os("GVWIN_TRACE_MP").is_some() {
                    eprintln!("idle with interrupts disabled: wp {:04x} wdc {} @insn {}", self.wp, self.wdc, self.insns);
                }
                if self.wp == 0 || self.wdc != 0 {
                    if let Some(mut a) = self.agents.take() {
                        a.idle(self, 1);
                        self.agents = Some(a);
                    }
                    return None;
                }
            }
            if self.transferred {
                self.transferred = false;
                if self.check_ready && self.running && self.psb_index() != 0 && !self.running_is_ready() {
                    self.check_ready = false;
                    eprintln!(
                        "CHECK: running PSB {} is not on the ready queue (insn {}, gfi {:#x}, pc {:#x}, ready word {:#06x}, wdc {})",
                        self.psb_index(),
                        self.insns,
                        self.gfi,
                        self.pc,
                        self.mem.peek(crate::consts::PDA).unwrap_or(0),
                        self.wdc
                    );
                    let pda = crate::consts::PDA;
                    let count = self.mem.peek(pda + 1).unwrap_or(0) as u32;
                    eprintln!("PDA ready {:#06x} count {} state {:04x?} wp {:#06x} ptc {}", self.mem.peek(pda).unwrap_or(0), count,
                        (0..8).map(|i| self.mem.peek(pda + 8 + i).unwrap_or(0)).collect::<Vec<_>>(), self.wp, self.ptc);
                    for i in 0..count {
                        let a = pda + (8 + i) * 8;
                        let w: Vec<u16> = (0..4).map(|k| self.mem.peek(a + k).unwrap_or(0)).collect();
                        if w != [0, 0, 0, 0] {
                            eprintln!("PSB {} link {:04x} (pri {} next {} {}{}{}) flags {:04x} (cleanup {} {}{}) context {:04x} timeout {}",
                                8 + i, w[0], w[0] >> 13, (w[0] >> 3) & 0x3ff,
                                if w[0] & 1 != 0 { "preempted " } else { "" }, if w[0] & 2 != 0 { "permanent " } else { "" }, if w[0] & 4 != 0 { "failed" } else { "" },
                                w[1], (w[1] >> 3) & 0x3ff, if w[1] & 2 != 0 { "waiting " } else { "" }, if w[1] & 1 != 0 { "abort" } else { "" },
                                w[2], w[3]);
                        }
                    }
                    eprintln!("fault queues/conditions {:04x?}", (0..8).map(|i| self.mem.peek(pda + 0x30 + i).unwrap_or(0)).collect::<Vec<_>>());
                    for lvl in 0..16u32 {
                        let c = self.mem.peek(pda + 16 + lvl * 2).unwrap_or(0);
                        if c != 0 {
                            eprintln!("interrupt level {lvl} condition {c:#06x}");
                        }
                    }
                    if let Some(r) = self.ring.as_mut() {
                        r.dumped = true;
                        r.dump();
                    }
                }
                self.transfer_budget -= 1;
                if self.transfer_budget <= 0 {
                    self.transfer_budget = TRANSFER_BUDGET;
                    self.tick_timer();
                    if let Some(mut a) = self.agents.take() {
                        a.poll(self);
                        self.agents = Some(a);
                    }
                }
                if self.wp != 0 && self.wdc == 0 {
                    match self.check_interrupts() {
                        Ok(()) | Err(Ex::Abort) => {}
                        Err(e) => return Some(e),
                    }
                }
            }
        }
        None
    }

    /// The processor agent's 20 ms Windows timer raises WP bit 15 (timeout tick).
    pub fn tick_timer(&mut self) {
        let now = std::time::Instant::now();
        if now.duration_since(self.last_tick).as_millis() >= 20 {
            self.last_tick = now;
            self.wp |= 0x8000;
        }
    }
}
