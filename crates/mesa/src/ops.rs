//! WORK IN PROGRESS — not yet included in lib.rs (missing: pending_opcode field, vmfind, esc,
//! blt/bltl/bltc, check_xfer_trap_pub). See docs/RESUME.md.
//! Instruction execution: main and ESC opcodes as dispatched by GVWMAIN.EXE's tables at
//! 0x28e28 / 0x29628 (docs/gvwmain-re.md). Opcodes GVWMAIN does not implement raise the same
//! traps (sOpcodeTrap / ESC trap through the ETT) so Pilot's software emulation runs.

use crate::consts::*;
use crate::machine::{Ex, Machine, StopReason, XferType, R};

#[inline(always)]
fn field_mask(spec: u8) -> u16 {
    let len = (spec & 0xF) as u32;
    (((1u32 << (len + 1)) - 1) & 0xFFFF) as u16
}
#[inline(always)]
fn field_shift(spec: u8) -> u32 {
    let pos = (spec >> 4) as u32;
    let len = (spec & 0xF) as u32;
    16u32.saturating_sub(pos + len + 1)
}
#[inline(always)]
fn read_field(w: u16, spec: u8) -> u16 {
    (w >> field_shift(spec)) & field_mask(spec)
}
#[inline(always)]
fn write_field(w: u16, spec: u8, data: u16) -> u16 {
    let sh = field_shift(spec);
    let m = field_mask(spec) << sh;
    (w & !m) | ((data << sh) & m)
}

impl Machine {
    #[inline(always)]
    fn lfa(&self, i: u32) -> u32 {
        // GVWMAIN adds to the 32-bit LF long pointer
        self.mds.wrapping_add(self.lf as u32).wrapping_add(i)
    }
    #[inline(always)]
    fn gfa(&self, i: u32) -> u32 {
        self.gf.wrapping_add(i)
    }
    #[inline(always)]
    fn mds_ptr(&self, p: u16, off: u16) -> u32 {
        self.mds | p.wrapping_add(off) as u32
    }
    #[inline(always)]
    fn ll(&mut self, i: u32) -> R<()> {
        self.need(0, 1)?;
        let a = self.lfa(i);
        let v = self.rd(a)?;
        self.push(v)
    }
    #[inline(always)]
    fn lld(&mut self, i: u32) -> R<()> {
        self.need(0, 2)?;
        let a = self.lfa(i);
        let lo = self.rd(a)?;
        let hi = self.rd(a.wrapping_add(1))?;
        self.push(lo)?;
        self.push(hi)
    }
    #[inline(always)]
    fn sl(&mut self, i: u32) -> R<()> {
        self.need(1, 0)?;
        let a = self.lfa(i);
        let v = self.top(0);
        self.wr(a, v)?;
        self.sp -= 1;
        Ok(())
    }
    #[inline(always)]
    fn sld(&mut self, i: u32) -> R<()> {
        self.need(2, 0)?;
        let a = self.lfa(i);
        let (lo, hi) = (self.top(1), self.top(0));
        self.wr(a, lo)?;
        self.wr(a.wrapping_add(1), hi)?;
        self.sp -= 2;
        Ok(())
    }
    #[inline(always)]
    fn pl(&mut self, i: u32) -> R<()> {
        self.need(1, 0)?;
        let a = self.lfa(i);
        let v = self.top(0);
        self.wr(a, v)
    }
    #[inline(always)]
    fn lg(&mut self, i: u32) -> R<()> {
        self.need(0, 1)?;
        let a = self.gfa(i);
        let v = self.rd(a)?;
        self.push(v)
    }
    #[inline(always)]
    fn lgd(&mut self, i: u32) -> R<()> {
        self.need(0, 2)?;
        let a = self.gfa(i);
        let lo = self.rd(a)?;
        let hi = self.rd(a.wrapping_add(1))?;
        self.push(lo)?;
        self.push(hi)
    }
    #[inline(always)]
    fn li(&mut self, v: u16) -> R<()> {
        self.push(v)
    }

    /// relative jump from the start of the current instruction
    #[inline(always)]
    fn jump(&mut self, disp: i32) {
        self.pc = (self.saved_pc as i32 + disp) as u16;
        self.transferred = true;
    }

    /// Execute one instruction. Must be called with saved_pc/saved_sp set.
    pub fn step(&mut self) -> R<()> {
        let op = self.code_byte()?;
        self.insns += 1;
        match op {
            0x01..=0x0c => self.ll((op - 0x01) as u32),
            0x0d => {
                let a = self.code_byte()?;
                self.ll(a as u32)
            }
            0x0e..=0x16 => self.lld((op - 0x0e) as u32),
            0x17 => self.lld(10),
            0x18 => {
                let a = self.code_byte()?;
                self.lld(a as u32)
            }
            0x19..=0x23 => self.sl((op - 0x19) as u32),
            0x24 => {
                let a = self.code_byte()?;
                self.sl(a as u32)
            }
            0x25..=0x2b => self.sld((op - 0x25) as u32),
            0x2c => self.sld(8),
            0x2d..=0x30 => self.pl((op - 0x2d) as u32),
            0x31 => {
                let a = self.code_byte()?;
                self.pl(a as u32)
            }
            0x32 => {
                self.need(2, 0)?;
                let a = self.lfa(0);
                let (lo, hi) = (self.top(1), self.top(0));
                self.wr(a, lo)?;
                self.wr(a.wrapping_add(1), hi)
            }
            0x33 => {
                let al = self.code_byte()? as u32;
                self.need(2, 0)?;
                let a = self.lfa(al);
                let (lo, hi) = (self.top(1), self.top(0));
                self.wr(a, lo)?;
                self.wr(a.wrapping_add(1), hi)
            }
            0x34..=0x36 => self.lg((op - 0x34) as u32),
            0x37 => {
                let a = self.code_byte()?;
                self.lg(a as u32)
            }
            0x38 => self.lgd(0),
            0x39 => self.lgd(2),
            0x3a => {
                let a = self.code_byte()?;
                self.lgd(a as u32)
            }
            0x3b => {
                let al = self.code_byte()? as u32;
                self.need(1, 0)?;
                let a = self.gfa(al);
                let v = self.top(0);
                self.wr(a, v)?;
                self.sp -= 1;
                Ok(())
            }
            0x3c => {
                // BNDCK
                self.need(2, 0)?;
                if self.top(1) >= self.top(0) {
                    return Err(self.trap0(S_BOUNDS_TRAP));
                }
                self.sp -= 1;
                Ok(())
            }
            0x3d => {
                // BRK
                if self.break_byte == 0 {
                    return Err(self.trap0(S_BREAK_TRAP));
                }
                let b = self.break_byte;
                self.break_byte = 0;
                self.exec_with_opcode(b)
            }
            0x40 | 0x41 => {
                self.need(1, 1)?;
                let p = self.top(0);
                let a = self.mds_ptr(p, (op - 0x40) as u16);
                let v = self.rd(a)?;
                self.stack[self.sp - 1] = v;
                Ok(())
            }
            0x42 => {
                let al = self.code_byte()? as u16;
                self.need(1, 1)?;
                let p = self.top(0);
                let a = self.mds_ptr(p, al);
                let v = self.rd(a)?;
                self.stack[self.sp - 1] = v;
                Ok(())
            }
            0x43 | 0x44 => {
                let al = if op == 0x44 { self.code_byte()? as u32 } else { 0 };
                self.need(2, 0)?;
                let p = ((self.top(0) as u32) << 16) | self.top(1) as u32;
                let v = self.rd(p.wrapping_add(al))?;
                self.sp -= 1;
                self.stack[self.sp - 1] = v;
                Ok(())
            }
            0x45 | 0x46 => {
                let al = if op == 0x46 { self.code_byte()? as u16 } else { 0 };
                self.need(1, 2)?;
                let p = self.top(0);
                let a = self.mds_ptr(p, al);
                let a2 = self.mds_ptr(p, al.wrapping_add(1));
                let lo = self.rd(a)?;
                let hi = self.rd(a2)?;
                self.stack[self.sp - 1] = lo;
                self.push(hi)
            }
            0x47 | 0x48 => {
                let al = if op == 0x48 { self.code_byte()? as u32 } else { 0 };
                self.need(2, 0)?;
                let p = (((self.top(0) as u32) << 16) | self.top(1) as u32).wrapping_add(al);
                let lo = self.rd(p)?;
                let hi = self.rd(p.wrapping_add(1))?;
                self.stack[self.sp - 2] = lo;
                self.stack[self.sp - 1] = hi;
                Ok(())
            }
            0x49 | 0x4a => {
                // W0, WB: ptr = Pop, data = Pop
                let al = if op == 0x4a { self.code_byte()? as u16 } else { 0 };
                self.need(2, 0)?;
                let p = self.top(0);
                let a = self.mds_ptr(p, al);
                let v = self.top(1);
                self.wr(a, v)?;
                self.sp -= 2;
                Ok(())
            }
            0x4b => {
                // PSB: data = Pop, ptr remains
                let al = self.code_byte()? as u16;
                self.need(2, 0)?;
                let p = self.top(1);
                let a = self.mds_ptr(p, al);
                let v = self.top(0);
                self.wr(a, v)?;
                self.sp -= 1;
                Ok(())
            }
            0x4c => {
                // WLB: long ptr = Pop, data = Pop
                let al = self.code_byte()? as u32;
                self.need(3, 0)?;
                let p = ((self.top(0) as u32) << 16) | self.top(1) as u32;
                let v = self.top(2);
                self.wr(p.wrapping_add(al), v)?;
                self.sp -= 3;
                Ok(())
            }
            0x4d => {
                // PSLB: data = Pop, long ptr remains
                let al = self.code_byte()? as u32;
                self.need(3, 0)?;
                let p = ((self.top(1) as u32) << 16) | self.top(2) as u32;
                let v = self.top(0);
                self.wr(p.wrapping_add(al), v)?;
                self.sp -= 1;
                Ok(())
            }
            0x4e => {
                // WDB: ptr = Pop, then the doubleword
                let al = self.code_byte()? as u16;
                self.need(3, 0)?;
                let p = self.top(0);
                let (lo, hi) = (self.top(2), self.top(1));
                let a = self.mds_ptr(p, al);
                let a2 = self.mds_ptr(p, al.wrapping_add(1));
                self.wr(a, lo)?;
                self.wr(a2, hi)?;
                self.sp -= 3;
                Ok(())
            }
            0x4f | 0x50 => {
                // PSD0/PSDB: doubleword popped, ptr remains
                let al = if op == 0x50 { self.code_byte()? as u16 } else { 0 };
                self.need(3, 0)?;
                let p = self.top(2);
                let (lo, hi) = (self.top(1), self.top(0));
                let a = self.mds_ptr(p, al);
                let a2 = self.mds_ptr(p, al.wrapping_add(1));
                self.wr(a, lo)?;
                self.wr(a2, hi)?;
                self.sp -= 2;
                Ok(())
            }
            0x51 => {
                // WDLB: long ptr = Pop, doubleword popped
                let al = self.code_byte()? as u32;
                self.need(4, 0)?;
                let p = (((self.top(0) as u32) << 16) | self.top(1) as u32).wrapping_add(al);
                let (lo, hi) = (self.top(3), self.top(2));
                self.wr(p, lo)?;
                self.wr(p.wrapping_add(1), hi)?;
                self.sp -= 4;
                Ok(())
            }
            0x52 => {
                // PSDLB: doubleword popped, long ptr remains
                let al = self.code_byte()? as u32;
                self.need(4, 0)?;
                let p = (((self.top(2) as u32) << 16) | self.top(3) as u32).wrapping_add(al);
                let (lo, hi) = (self.top(1), self.top(0));
                self.wr(p, lo)?;
                self.wr(p.wrapping_add(1), hi)?;
                self.sp -= 2;
                Ok(())
            }
            0x53..=0x56 => {
                self.need(0, 1)?;
                let a = self.lfa(0);
                let p = self.rd(a)?;
                let v = self.rd(self.mds_ptr(p, (op - 0x53) as u16))?;
                self.push(v)
            }
            0x57 => {
                let pair = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd(a)?;
                let v = self.rd(self.mds_ptr(p, (pair & 0xF) as u16))?;
                self.push(v)
            }
            0x58 => {
                let pair = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd_long(a)?;
                let v = self.rd(p.wrapping_add((pair & 0xF) as u32))?;
                self.push(v)
            }
            0x59 => {
                self.need(0, 2)?;
                let a = self.lfa(0);
                let p = self.rd(a)?;
                let lo = self.rd(self.mds_ptr(p, 0))?;
                let hi = self.rd(self.mds_ptr(p, 1))?;
                self.push(lo)?;
                self.push(hi)
            }
            0x5a => {
                let pair = self.code_byte()?;
                self.need(0, 2)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd(a)?;
                let o = (pair & 0xF) as u16;
                let lo = self.rd(self.mds_ptr(p, o))?;
                let hi = self.rd(self.mds_ptr(p, o + 1))?;
                self.push(lo)?;
                self.push(hi)
            }
            0x5b => {
                let pair = self.code_byte()?;
                self.need(0, 2)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd_long(a)?.wrapping_add((pair & 0xF) as u32);
                let lo = self.rd(p)?;
                let hi = self.rd(p.wrapping_add(1))?;
                self.push(lo)?;
                self.push(hi)
            }
            0x5c => {
                let pair = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.gfa((pair >> 4) as u32);
                let p = self.rd(a)?;
                let v = self.rd(self.mds_ptr(p, (pair & 0xF) as u16))?;
                self.push(v)
            }
            0x5d => {
                let pair = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.gfa((pair >> 4) as u32);
                let p = self.rd_long(a)?;
                let v = self.rd(p.wrapping_add((pair & 0xF) as u32))?;
                self.push(v)
            }
            0x5e => {
                let pair = self.code_byte()?;
                self.need(1, 0)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd(a)?;
                let v = self.top(0);
                self.wr(self.mds_ptr(p, (pair & 0xF) as u16), v)?;
                self.sp -= 1;
                Ok(())
            }
            0x5f => {
                let pair = self.code_byte()?;
                self.need(1, 0)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd_long(a)?;
                let v = self.top(0);
                self.wr(p.wrapping_add((pair & 0xF) as u32), v)?;
                self.sp -= 1;
                Ok(())
            }
            0x60 => {
                let pair = self.code_byte()?;
                self.need(2, 0)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd_long(a)?.wrapping_add((pair & 0xF) as u32);
                let (lo, hi) = (self.top(1), self.top(0));
                self.wr(p, lo)?;
                self.wr(p.wrapping_add(1), hi)?;
                self.sp -= 2;
                Ok(())
            }
            0x61 => {
                // RS: index = Pop, ptr = Pop (MDS), push byte
                let al = self.code_byte()? as u16;
                self.need(2, 0)?;
                let off = self.top(0).wrapping_add(al);
                let p = self.top(1);
                let w = self.rd(self.mds_ptr(p, off >> 1))?;
                let b = if off & 1 == 0 { w >> 8 } else { w & 0xFF };
                self.sp -= 1;
                self.stack[self.sp - 1] = b;
                Ok(())
            }
            0x62 => {
                // RLS: index = Pop, long ptr = Pop
                let al = self.code_byte()? as u32;
                self.need(3, 0)?;
                let off = self.top(0) as u32 + al;
                let p = ((self.top(1) as u32) << 16) | self.top(2) as u32;
                let w = self.rd(p.wrapping_add(off >> 1))?;
                let b = if off & 1 == 0 { w >> 8 } else { w & 0xFF };
                self.sp -= 2;
                self.stack[self.sp - 1] = b;
                Ok(())
            }
            0x63 => {
                // WS: index, ptr, data
                let al = self.code_byte()? as u16;
                self.need(3, 0)?;
                let off = self.top(0).wrapping_add(al);
                let p = self.top(1);
                let data = self.top(2) & 0xFF;
                let a = self.mds_ptr(p, off >> 1);
                let w = self.rd(a)?;
                let nw = if off & 1 == 0 { (w & 0x00FF) | (data << 8) } else { (w & 0xFF00) | data };
                self.wr(a, nw)?;
                self.sp -= 3;
                Ok(())
            }
            0x64 => {
                let al = self.code_byte()? as u32;
                self.need(4, 0)?;
                let off = self.top(0) as u32 + al;
                let p = ((self.top(1) as u32) << 16) | self.top(2) as u32;
                let data = self.top(3) & 0xFF;
                let a = p.wrapping_add(off >> 1);
                let w = self.rd(a)?;
                let nw = if off & 1 == 0 { (w & 0x00FF) | (data << 8) } else { (w & 0xFF00) | data };
                self.wr(a, nw)?;
                self.sp -= 4;
                Ok(())
            }
            0x65 | 0x66 => {
                // R0F spec / RF alpha spec
                let (al, spec) = if op == 0x66 {
                    let a = self.code_byte()? as u16;
                    (a, self.code_byte()?)
                } else {
                    (0, self.code_byte()?)
                };
                self.need(1, 0)?;
                let p = self.top(0);
                let w = self.rd(self.mds_ptr(p, al))?;
                self.stack[self.sp - 1] = read_field(w, spec);
                Ok(())
            }
            0x67 | 0x68 => {
                let (al, spec) = if op == 0x68 {
                    let a = self.code_byte()? as u32;
                    (a, self.code_byte()?)
                } else {
                    (0, self.code_byte()?)
                };
                self.need(2, 0)?;
                let p = ((self.top(0) as u32) << 16) | self.top(1) as u32;
                let w = self.rd(p.wrapping_add(al))?;
                self.sp -= 1;
                self.stack[self.sp - 1] = read_field(w, spec);
                Ok(())
            }
            0x69 => {
                // RLFS: desc = Pop (offset:spec), long ptr = Pop
                self.need(3, 0)?;
                let desc = self.top(0);
                let p = ((self.top(1) as u32) << 16) | self.top(2) as u32;
                let w = self.rd(p.wrapping_add((desc >> 8) as u32))?;
                self.sp -= 2;
                self.stack[self.sp - 1] = read_field(w, desc as u8);
                Ok(())
            }
            0x6a => {
                let pair = self.code_byte()?;
                let spec = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd(a)?;
                let w = self.rd(self.mds_ptr(p, (pair & 0xF) as u16))?;
                self.push(read_field(w, spec))
            }
            0x6b => {
                let pair = self.code_byte()?;
                let spec = self.code_byte()?;
                self.need(0, 1)?;
                let a = self.lfa((pair >> 4) as u32);
                let p = self.rd_long(a)?;
                let w = self.rd(p.wrapping_add((pair & 0xF) as u32))?;
                self.push(read_field(w, spec))
            }
            0x6c | 0x6d => {
                // W0F / WF: ptr = Pop, data = Pop
                let (al, spec) = if op == 0x6d {
                    let a = self.code_byte()? as u16;
                    (a, self.code_byte()?)
                } else {
                    (0, self.code_byte()?)
                };
                self.need(2, 0)?;
                let p = self.top(0);
                let data = self.top(1);
                let a = self.mds_ptr(p, al);
                let w = self.rd(a)?;
                self.wr(a, write_field(w, spec, data))?;
                self.sp -= 2;
                Ok(())
            }
            0x6e | 0x6f => {
                // PSF / PS0F: data = Pop, ptr remains
                let (al, spec) = if op == 0x6e {
                    let a = self.code_byte()? as u16;
                    (a, self.code_byte()?)
                } else {
                    (0, self.code_byte()?)
                };
                self.need(2, 0)?;
                let data = self.top(0);
                let p = self.top(1);
                let a = self.mds_ptr(p, al);
                let w = self.rd(a)?;
                self.wr(a, write_field(w, spec, data))?;
                self.sp -= 1;
                Ok(())
            }
            0x70 => {
                // WS0F: data = Pop, ptr = Pop
                let spec = self.code_byte()?;
                self.need(2, 0)?;
                let data = self.top(0);
                let p = self.top(1);
                let a = self.mds_ptr(p, 0);
                let w = self.rd(a)?;
                self.wr(a, write_field(w, spec, data))?;
                self.sp -= 2;
                Ok(())
            }
            0x71 | 0x72 => {
                let (al, spec) = if op == 0x72 {
                    let a = self.code_byte()? as u32;
                    (a, self.code_byte()?)
                } else {
                    (0, self.code_byte()?)
                };
                self.need(3, 0)?;
                let p = (((self.top(0) as u32) << 16) | self.top(1) as u32).wrapping_add(al);
                let data = self.top(2);
                let w = self.rd(p)?;
                self.wr(p, write_field(w, spec, data))?;
                self.sp -= 3;
                Ok(())
            }
            0x73 => {
                // PSLF: data = Pop, long ptr remains
                let al = self.code_byte()? as u32;
                let spec = self.code_byte()?;
                self.need(3, 0)?;
                let data = self.top(0);
                let p = (((self.top(1) as u32) << 16) | self.top(2) as u32).wrapping_add(al);
                let w = self.rd(p)?;
                self.wr(p, write_field(w, spec, data))?;
                self.sp -= 1;
                Ok(())
            }
            0x74 => {
                // WLFS: desc, long ptr, data
                self.need(4, 0)?;
                let desc = self.top(0);
                let p = (((self.top(1) as u32) << 16) | self.top(2) as u32).wrapping_add((desc >> 8) as u32);
                let data = self.top(3);
                let w = self.rd(p)?;
                self.wr(p, write_field(w, desc as u8, data))?;
                self.sp -= 4;
                Ok(())
            }
            0x75 => {
                let a = self.code_byte()?;
                self.sld(a as u32)
            }
            0x76 => {
                let al = self.code_byte()? as u32;
                self.need(2, 0)?;
                let a = self.gfa(al);
                let (lo, hi) = (self.top(1), self.top(0));
                self.wr(a, lo)?;
                self.wr(a.wrapping_add(1), hi)?;
                self.sp -= 2;
                Ok(())
            }
            0x77 => {
                // LLKB
                let al = self.code_byte()?;
                self.need(0, 2)?;
                let l = self.fetch_link(al as u16)?;
                self.push_long(l)
            }
            0x78 => {
                // RKIB
                let al = self.code_byte()?;
                self.need(0, 1)?;
                let l = self.fetch_link(al as u16)?;
                let v = self.rd(l)?;
                self.push(v)
            }
            0x79 => {
                // RKDIB
                let al = self.code_byte()?;
                self.need(0, 2)?;
                let l = self.fetch_link(al as u16)?;
                let lo = self.rd(l)?;
                let hi = self.rd(l.wrapping_add(1))?;
                self.push(lo)?;
                self.push(hi)
            }
            0x7a => {
                // LKB: LF[0] := word above TOS - alpha
                let al = self.code_byte()? as u16;
                let v = if self.sp < STACK_LENGTH { self.stack[self.sp] } else { 0 };
                let a = self.lfa(0);
                self.wr(a, v.wrapping_sub(al))
            }
            0x7b => {
                self.need(2, 0)?;
                let shift = self.top(0) as i16;
                let v = self.top(1);
                self.sp -= 1;
                self.stack[self.sp - 1] = shift16(v, shift);
                Ok(())
            }
            0x7c => {
                let s = self.code_byte()? as i8 as i16;
                self.need(1, 0)?;
                let v = self.top(0);
                self.stack[self.sp - 1] = shift16(v, s);
                Ok(())
            }
            0x80 => {
                // CATCH: skip operand
                self.code_byte()?;
                Ok(())
            }
            0x81..=0x87 => {
                self.jump((op - 0x81 + 2) as i32);
                Ok(())
            }
            0x88 => {
                let d = self.code_byte()? as i8 as i32;
                self.jump(d);
                Ok(())
            }
            0x89 => {
                let d = self.code_word()? as i16 as i32;
                self.jump(d);
                Ok(())
            }
            0x8a | 0x8d => {
                let pair = self.code_byte()?;
                self.need(1, 0)?;
                let v = self.top(0);
                self.sp -= 1;
                let eq = v == (pair >> 4) as u16;
                if eq == (op == 0x8a) {
                    self.jump((pair & 0xF) as i32 + 4);
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0x8b | 0x8e | 0x90..=0x97 => {
                let d = self.code_byte()? as i8 as i32;
                self.need(2, 0)?;
                let v = self.top(0);
                let u = self.top(1);
                self.sp -= 2;
                let c = match op {
                    0x8b => u == v,
                    0x8e => u != v,
                    0x90 => (u as i16) < (v as i16),
                    0x91 => (u as i16) >= (v as i16),
                    0x92 => (u as i16) > (v as i16),
                    0x93 => (u as i16) <= (v as i16),
                    0x94 => u < v,
                    0x95 => u >= v,
                    0x96 => u > v,
                    _ => u <= v,
                };
                if c {
                    self.jump(d);
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0x8c | 0x8f => {
                let b = self.code_byte()? as u16;
                let d = self.code_byte()? as i8 as i32;
                self.need(1, 0)?;
                let v = self.top(0);
                self.sp -= 1;
                if (v == b) == (op == 0x8c) {
                    self.jump(d);
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0x98 | 0x99 | 0x9b | 0x9c => {
                self.need(1, 0)?;
                let v = self.top(0);
                self.sp -= 1;
                let z = v == 0;
                let want_zero = op == 0x98 || op == 0x99;
                if z == want_zero {
                    self.jump(if op == 0x98 || op == 0x9b { 3 } else { 4 });
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0x9a | 0x9d => {
                let d = self.code_byte()? as i8 as i32;
                self.need(1, 0)?;
                let v = self.top(0);
                self.sp -= 1;
                if (v == 0) == (op == 0x9a) {
                    self.jump(d);
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0x9e | 0x9f => {
                let d = self.code_byte()? as i8 as i32;
                self.need(4, 0)?;
                let v = ((self.top(0) as u32) << 16) | self.top(1) as u32;
                let u = ((self.top(2) as u32) << 16) | self.top(3) as u32;
                self.sp -= 4;
                if (u == v) == (op == 0x9e) {
                    self.jump(d);
                } else {
                    self.transferred = true;
                }
                Ok(())
            }
            0xa0 | 0xa1 => {
                // JIB / JIW: index, limit; table in code at word operand
                let base = self.code_word()?;
                self.need(2, 0)?;
                let limit = self.top(0);
                let index = self.top(1);
                self.sp -= 2;
                self.transferred = true;
                if index < limit {
                    let disp = if op == 0xa0 {
                        let w = self.read_code(base.wrapping_add(index >> 1))?;
                        if index & 1 == 0 { w >> 8 } else { w & 0xFF }
                    } else {
                        self.read_code(base.wrapping_add(index))?
                    };
                    self.pc = self.saved_pc.wrapping_add(disp);
                }
                Ok(())
            }
            0xa2 => {
                self.need(0, 1)?;
                self.sp += 1;
                Ok(())
            }
            0xa3 => {
                self.need(0, 2)?;
                self.sp += 2;
                Ok(())
            }
            0xa4 => {
                self.need(1, 0)?;
                self.sp -= 1;
                Ok(())
            }
            0xa5 => {
                self.need(2, 0)?;
                self.sp -= 2;
                Ok(())
            }
            0xa6 => {
                self.need(2, 0)?;
                self.stack.swap(self.sp - 1, self.sp - 2);
                Ok(())
            }
            0xa7 => {
                self.need(4, 0)?;
                let s = self.sp;
                let (a, b) = (self.stack[s - 4], self.stack[s - 3]);
                self.stack[s - 4] = self.stack[s - 2];
                self.stack[s - 3] = self.stack[s - 1];
                self.stack[s - 2] = a;
                self.stack[s - 1] = b;
                Ok(())
            }
            0xa8 => {
                self.need(1, 2)?;
                let v = self.top(0);
                self.push(v)
            }
            0xa9 => {
                self.need(2, 4)?;
                let (lo, hi) = (self.top(1), self.top(0));
                self.push(lo)?;
                self.push(hi)
            }
            0xaa => {
                self.need(2, 0)?;
                let v = self.top(0);
                self.sp -= 1;
                self.stack[self.sp - 1] = v;
                Ok(())
            }
            0xab => self.un(|v| v.wrapping_neg()),
            0xac => self.un(|v| v.wrapping_add(1)),
            0xad => self.un(|v| v.wrapping_sub(1)),
            0xae => {
                self.need(2, 0)?;
                let v = self.long_at(0).wrapping_add(1);
                self.set_long_at(0, v);
                Ok(())
            }
            0xaf => self.un(|v| v.wrapping_add(v)),
            0xb0 => {
                self.need(2, 0)?;
                let v = self.long_at(0);
                self.set_long_at(0, v.wrapping_add(v));
                Ok(())
            }
            0xb1 => self.un(|v| v.wrapping_mul(3)),
            0xb2 => self.bin(|u, v| u & v),
            0xb3 => self.bin(|u, v| u | v),
            0xb4 => {
                let a = self.code_byte()? as i8 as u16;
                self.un(|v| v.wrapping_add(a))
            }
            0xb5 => self.bin(|u, v| u.wrapping_add(v)),
            0xb6 => self.bin(|u, v| u.wrapping_sub(v)),
            0xb7 => self.dbin(|u, v| u.wrapping_add(v)),
            0xb8 => self.dbin(|u, v| u.wrapping_sub(v)),
            0xb9 => {
                // ADC: [L, w] -> L + w
                self.need(3, 0)?;
                let w = self.top(0) as u32;
                self.sp -= 1;
                let l = self.long_at(0).wrapping_add(w);
                self.set_long_at(0, l);
                Ok(())
            }
            0xba => {
                // ACD: [w, L] -> L + w
                self.need(3, 0)?;
                let l = self.long_at(0);
                let w = self.top(2) as u32;
                self.sp -= 1;
                self.set_long_at(0, l.wrapping_add(w));
                Ok(())
            }
            0xbb => {
                // AL0IB: push LF[0] + alpha
                let al = self.code_byte()? as u16;
                self.need(0, 1)?;
                let a = self.lfa(0);
                let v = self.rd(a)?;
                self.push(v.wrapping_add(al))
            }
            0xbc => {
                // MUL: unsigned 16x16 -> 32 (low word, high word left above TOS)
                self.need(2, 0)?;
                let p = self.top(1) as u32 * self.top(0) as u32;
                self.sp -= 1;
                self.stack[self.sp - 1] = p as u16;
                self.stack[self.sp] = (p >> 16) as u16;
                Ok(())
            }
            0xbd | 0xbe => {
                self.need(4, 0)?;
                let v = self.long_at(0);
                let u = self.long_at(2);
                self.sp -= 3;
                let r: i16 = if op == 0xbd {
                    ((u as i32) > (v as i32)) as i16 - ((u as i32) < (v as i32)) as i16
                } else {
                    (u > v) as i16 - (u < v) as i16
                };
                self.stack[self.sp - 1] = r as u16;
                Ok(())
            }
            0xbf => self.vmfind(),
            0xc0..=0xca => self.li((op - 0xc0) as u16),
            0xcb => self.li(0xFFFF),
            0xcc => self.li(0x8000),
            0xcd => {
                let a = self.code_byte()? as u16;
                self.li(a)
            }
            0xce => {
                let w = self.code_word()?;
                self.li(w)
            }
            0xcf => {
                let a = self.code_byte()? as u16;
                self.li(0xFF00 | a)
            }
            0xd0 => {
                let a = self.code_byte()? as u16;
                self.li(a << 8)
            }
            0xd1 => {
                self.need(0, 2)?;
                self.push(0)?;
                self.push(0)
            }
            0xd2..=0xd5 => self.li(self.lf.wrapping_add((op - 0xd2) as u16)),
            0xd6 => self.li(self.lf.wrapping_add(6)),
            0xd7 => self.li(self.lf.wrapping_add(8)),
            0xd8 => {
                let a = self.code_byte()? as u16;
                self.li(self.lf.wrapping_add(a))
            }
            0xd9 => {
                let w = self.code_word()?;
                self.li(self.lf.wrapping_add(w))
            }
            0xda => self.li(self.gf as u16),
            0xdb => self.li((self.gf as u16).wrapping_add(1)),
            0xdc => {
                let a = self.code_byte()? as u16;
                self.li((self.gf as u16).wrapping_add(a))
            }
            0xdd => {
                let w = self.code_word()?;
                self.li((self.gf as u16).wrapping_add(w))
            }
            0xdf..=0xeb => self.efc((op - 0xdf) as u16),
            0xec => {
                let a = self.code_byte()? as u16;
                self.efc(a)
            }
            0xed => self.lfc(),
            0xee => {
                // SFC
                self.need(2, 0)?;
                let l = self.pop_long()?;
                self.call(l)
            }
            0xef => self.ret(),
            0xf0 => {
                // KFCB
                let a = self.code_byte()? as u32;
                let l = self.rd_mds_long(sd_ptr(a) as u16)?;
                self.call(l)
            }
            0xf1 => self.me(),
            0xf2 => self.mx(),
            0xf3 => self.blt(),
            0xf4 => self.bltl(),
            0xf5 => self.bltc(false),
            0xf6 => self.bltc(true),
            0xf7 => {
                self.need(1, 1)?;
                let p = self.top(0);
                if p == 0 {
                    self.stack[self.sp - 1] = 0;
                    self.push(0)
                } else {
                    self.push((self.mds >> 16) as u16)
                }
            }
            0xf8 | 0xf9 => {
                let e = self.code_byte()?;
                self.esc(e)
            }
            0xfa => {
                self.need(0, 2)?;
                self.push_long(self.gf)
            }
            0xfb => {
                let a = self.code_byte()? as u32;
                self.need(0, 2)?;
                self.push_long(self.gf.wrapping_add(a))
            }
            0xfc => {
                let w = self.code_word()? as u32;
                self.need(0, 2)?;
                self.push_long(self.gf.wrapping_add(w))
            }
            0xfd => {
                // DESC: push GFI|3 (tagged new procedure), then PC word
                let w = self.code_word()?;
                self.need(0, 2)?;
                self.push(self.gfi | 3)?;
                self.push(w)
            }
            _ => Err(self.opcode_trap(op)),
        }
    }

    /// BRK re-execution of the opcode saved in the break byte.
    fn exec_with_opcode(&mut self, op: u8) -> R<()> {
        // Re-dispatch as if `op` had been read from the code stream: PC already advanced by
        // one byte (the BRK), which is where the real opcode's operands start.
        let saved = self.pc;
        self.pc = saved.wrapping_sub(1);
        // patch: emulate by running step on a synthetic stream is not possible; instead the
        // break byte replaced the first byte only, so decode operands from the stream.
        self.pc = saved;
        self.step_with(op)
    }
    fn step_with(&mut self, op: u8) -> R<()> {
        // Temporarily route through `step` by faking the fetched opcode.
        self.pending_opcode = Some(op);
        let r = self.step();
        self.pending_opcode = None;
        r
    }

    #[inline(always)]
    fn un(&mut self, f: impl Fn(u16) -> u16) -> R<()> {
        self.need(1, 0)?;
        let v = self.top(0);
        self.stack[self.sp - 1] = f(v);
        Ok(())
    }
    #[inline(always)]
    fn bin(&mut self, f: impl Fn(u16, u16) -> u16) -> R<()> {
        self.need(2, 0)?;
        let v = self.top(0);
        let u = self.top(1);
        self.sp -= 1;
        self.stack[self.sp - 1] = f(u, v);
        Ok(())
    }
    #[inline(always)]
    fn dbin(&mut self, f: impl Fn(u32, u32) -> u32) -> R<()> {
        self.need(4, 0)?;
        let v = self.long_at(0);
        let u = self.long_at(2);
        self.sp -= 2;
        self.set_long_at(0, f(u, v));
        Ok(())
    }
    /// long whose high word is at depth `d` (0 = TOS)
    #[inline(always)]
    pub fn long_at(&self, d: usize) -> u32 {
        ((self.top(d) as u32) << 16) | self.top(d + 1) as u32
    }
    #[inline(always)]
    pub fn set_long_at(&mut self, d: usize, v: u32) {
        let s = self.sp;
        self.stack[s - 1 - d] = (v >> 16) as u16;
        self.stack[s - 2 - d] = v as u16;
    }

    // ------------------------------------------------------------ control transfers
    fn save_pc(&mut self) -> R<()> {
        let a = self.lfa(LO_PC as u32 & 0xFFFF_FFFF);
        let _ = a;
        let a = self.lf_addr(LO_PC);
        self.wr(a, self.pc)
    }
    fn call(&mut self, dst: u32) -> R<()> {
        self.save_pc()?;
        let lf = self.lf;
        self.xfer(dst, lf, XferType::Call, false)
    }
    fn efc(&mut self, n: u16) -> R<()> {
        let l = self.fetch_link(n)?;
        self.call(l)
    }
    fn lfc(&mut self) -> R<()> {
        let npc = self.code_word()?;
        self.save_pc()?;
        self.transferred = true;
        if npc == 0 {
            return Err(self.trap2(S_UNBOUND_TRAP, 0));
        }
        let w = self.read_code(npc >> 1)?;
        let fsi = if npc & 1 == 0 { w >> 8 } else { w & 0xFF };
        let nlf = self.alloc(fsi)?;
        self.wr_mds(nlf.wrapping_sub(2), self.gfi)?;
        self.wr_mds(nlf.wrapping_sub(3), self.lf)?;
        self.lf = nlf;
        self.pc = npc.wrapping_add(1);
        self.check_xfer_trap_pub()
    }
    fn ret(&mut self) -> R<()> {
        let a = self.lf_addr(LO_RETURNLINK);
        let dst = self.rd(a)? as u32;
        self.xfer(dst, 0, XferType::Return, true)
    }

    // ------------------------------------------------------------ monitors
    fn me(&mut self) -> R<()> {
        self.need(2, 1)?;
        let m = self.long_at(0);
        if self.sp != 2 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        let mon = self.rd(m)?;
        if mon & 1 == 0 {
            self.wr(m, mon | 1)?;
            self.sp = 0;
            self.push(TRUE)
        } else {
            self.sp = 0;
            self.enter_failed(m)?;
            Err(Ex::Abort)
        }
    }
    fn mx(&mut self) -> R<()> {
        self.need(2, 0)?;
        let m = self.long_at(0);
        if self.sp != 2 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        self.sp = 0;
        if self.exit_monitor(m)? {
            self.reschedule(false)?;
            return Err(Ex::Abort);
        }
        Ok(())
    }
}

#[inline(always)]
fn shift16(v: u16, s: i16) -> u16 {
    if s >= 16 || s <= -16 {
        0
    } else if s >= 0 {
        v << s
    } else {
        v >> (-s)
    }
}
