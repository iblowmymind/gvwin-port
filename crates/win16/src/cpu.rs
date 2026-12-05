//! A 16-bit protected-mode x86 interpreter: the 8086/186/286 instruction set with the 386
//! operand-size prefix and the 0F extensions 16-bit compilers emitted, segment registers as
//! selectors (mem::Mem), and the x87 FPU (fpu.rs). Software interrupts go to the caller.
use crate::fpu::Fpu;
use crate::mem::Mem;

pub const ES: usize = 0;
pub const CS: usize = 1;
pub const SS: usize = 2;
pub const DS: usize = 3;
pub const FS: usize = 4;
pub const GS: usize = 5;

pub const AX: usize = 0;
pub const CX: usize = 1;
pub const DX: usize = 2;
pub const BX: usize = 3;
pub const SP: usize = 4;
pub const BP: usize = 5;
pub const SI: usize = 6;
pub const DI: usize = 7;

pub const CF: u32 = 1;
pub const PF: u32 = 4;
pub const AF: u32 = 0x10;
pub const ZF: u32 = 0x40;
pub const SF: u32 = 0x80;
pub const TF: u32 = 0x100;
pub const IF: u32 = 0x200;
pub const DF: u32 = 0x400;
pub const OF: u32 = 0x800;

#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// INT n executed (the caller services it and continues)
    Int(u8),
    /// HLT
    Halt,
    /// an instruction this interpreter does not know
    Invalid(u16, u16, Vec<u8>),
    DivideError,
    /// segment register loaded with a selector that does not exist
    BadSelector(u16),
}

#[derive(Clone)]
pub struct Cpu {
    pub r: [u32; 8],
    pub ip: u16,
    pub seg: [u16; 6],
    pub flags: u32,
    pub fpu: Fpu,
    pub insns: u64,
}

impl Default for Cpu {
    fn default() -> Self {
        Cpu { r: [0; 8], ip: 0, seg: [0; 6], flags: 0x202, fpu: Fpu::default(), insns: 0 }
    }
}

/// An operand: a register (index, size) or memory (linear address).
#[derive(Clone, Copy, Debug)]
enum Loc {
    Reg(usize),
    Mem(u32),
}

struct Decoded {
    seg_override: Option<usize>,
    op32: bool,
    rep: u8,
}

fn parity(v: u32) -> bool {
    (v as u8).count_ones() % 2 == 0
}

fn mask(sz: u8) -> u32 {
    match sz {
        1 => 0xff,
        2 => 0xffff,
        _ => 0xffff_ffff,
    }
}

fn sign(sz: u8) -> u32 {
    match sz {
        1 => 0x80,
        2 => 0x8000,
        _ => 0x8000_0000,
    }
}

impl Cpu {
    // ------------------------------------------------------------------ registers
    pub fn get(&self, r: usize, sz: u8) -> u32 {
        match sz {
            1 => {
                if r < 4 {
                    self.r[r] & 0xff
                } else {
                    (self.r[r - 4] >> 8) & 0xff
                }
            }
            2 => self.r[r] & 0xffff,
            _ => self.r[r],
        }
    }
    pub fn set(&mut self, r: usize, sz: u8, v: u32) {
        match sz {
            1 => {
                if r < 4 {
                    self.r[r] = (self.r[r] & !0xff) | (v & 0xff);
                } else {
                    self.r[r - 4] = (self.r[r - 4] & !0xff00) | ((v & 0xff) << 8);
                }
            }
            2 => self.r[r] = (self.r[r] & !0xffff) | (v & 0xffff),
            _ => self.r[r] = v,
        }
    }
    pub fn ax(&self) -> u16 {
        self.r[AX] as u16
    }
    pub fn set16(&mut self, r: usize, v: u16) {
        self.set(r, 2, v as u32);
    }
    pub fn sp(&self) -> u16 {
        self.r[SP] as u16
    }

    pub fn load_seg(&mut self, mem: &Mem, s: usize, sel: u16) -> Result<(), Fault> {
        if sel & !3 != 0 && !mem.valid(sel) {
            return Err(Fault::BadSelector(sel));
        }
        self.seg[s] = sel;
        Ok(())
    }

    pub fn lin(&self, mem: &Mem, s: usize, off: u16) -> u32 {
        mem.lin(self.seg[s], off)
    }

    // ------------------------------------------------------------------ stack
    pub fn push16(&mut self, mem: &mut Mem, v: u16) {
        let sp = self.sp().wrapping_sub(2);
        self.set16(SP, sp);
        let a = mem.lin(self.seg[SS], sp);
        mem.ww(a, v);
    }
    pub fn pop16(&mut self, mem: &Mem) -> u16 {
        let sp = self.sp();
        let v = mem.rw(mem.lin(self.seg[SS], sp));
        self.set16(SP, sp.wrapping_add(2));
        v
    }
    fn push(&mut self, mem: &mut Mem, v: u32, op32: bool) {
        if op32 {
            self.push16(mem, (v >> 16) as u16);
            self.push16(mem, v as u16);
        } else {
            self.push16(mem, v as u16);
        }
    }
    fn pop(&mut self, mem: &Mem, op32: bool) -> u32 {
        if op32 {
            let lo = self.pop16(mem) as u32;
            lo | (self.pop16(mem) as u32) << 16
        } else {
            self.pop16(mem) as u32
        }
    }

    // ------------------------------------------------------------------ fetch
    fn fetch8(&mut self, mem: &Mem) -> u8 {
        let v = mem.rb(mem.lin(self.seg[CS], self.ip));
        self.ip = self.ip.wrapping_add(1);
        v
    }
    fn fetch16(&mut self, mem: &Mem) -> u16 {
        let lo = self.fetch8(mem) as u16;
        lo | (self.fetch8(mem) as u16) << 8
    }
    fn fetch(&mut self, mem: &Mem, sz: u8) -> u32 {
        match sz {
            1 => self.fetch8(mem) as u32,
            2 => self.fetch16(mem) as u32,
            _ => {
                let lo = self.fetch16(mem) as u32;
                lo | (self.fetch16(mem) as u32) << 16
            }
        }
    }

    // ------------------------------------------------------------------ modrm (16-bit addressing)
    /// Returns (reg field, operand, offset of a memory operand, its segment).
    fn modrm(&mut self, mem: &Mem, d: &Decoded) -> (usize, Loc, u16, usize) {
        let m = self.fetch8(mem);
        let md = m >> 6;
        let reg = ((m >> 3) & 7) as usize;
        let rm = (m & 7) as usize;
        if md == 3 {
            return (reg, Loc::Reg(rm), 0, DS);
        }
        let r16 = |i: usize| self.r[i] as u16;
        let (mut off, mut seg) = match rm {
            0 => (r16(BX).wrapping_add(r16(SI)), DS),
            1 => (r16(BX).wrapping_add(r16(DI)), DS),
            2 => (r16(BP).wrapping_add(r16(SI)), SS),
            3 => (r16(BP).wrapping_add(r16(DI)), SS),
            4 => (r16(SI), DS),
            5 => (r16(DI), DS),
            6 => (r16(BP), SS),
            _ => (r16(BX), DS),
        };
        match md {
            0 if rm == 6 => {
                off = self.fetch16(mem);
                seg = DS;
            }
            1 => off = off.wrapping_add(self.fetch8(mem) as i8 as i16 as u16),
            2 => off = off.wrapping_add(self.fetch16(mem)),
            _ => {}
        }
        if let Some(s) = d.seg_override {
            seg = s;
        }
        (reg, Loc::Mem(mem.lin(self.seg[seg], off)), off, seg)
    }

    fn rd(&self, mem: &Mem, l: Loc, sz: u8) -> u32 {
        match l {
            Loc::Reg(r) => self.get(r, sz),
            Loc::Mem(a) => match sz {
                1 => mem.rb(a) as u32,
                2 => mem.rw(a) as u32,
                _ => mem.rd(a),
            },
        }
    }
    fn wr(&mut self, mem: &mut Mem, l: Loc, sz: u8, v: u32) {
        match l {
            Loc::Reg(r) => self.set(r, sz, v),
            Loc::Mem(a) => match sz {
                1 => mem.wb(a, v as u8),
                2 => mem.ww(a, v as u16),
                _ => mem.wd(a, v),
            },
        }
    }

    // ------------------------------------------------------------------ flags
    fn set_szp(&mut self, v: u32, sz: u8) {
        let v = v & mask(sz);
        self.flags &= !(ZF | SF | PF);
        if v == 0 {
            self.flags |= ZF;
        }
        if v & sign(sz) != 0 {
            self.flags |= SF;
        }
        if parity(v) {
            self.flags |= PF;
        }
    }
    fn setf(&mut self, f: u32, on: bool) {
        if on {
            self.flags |= f;
        } else {
            self.flags &= !f;
        }
    }
    fn cf(&self) -> bool {
        self.flags & CF != 0
    }

    /// ALU operation 0..7: add or adc sbb and sub xor cmp.
    fn alu(&mut self, op: usize, a: u32, b: u32, sz: u8) -> u32 {
        let m = mask(sz);
        let (a, b) = (a & m, b & m);
        let sb = sign(sz);
        match op {
            0 | 2 => {
                let c = if op == 2 && self.cf() { 1u64 } else { 0 };
                let r64 = a as u64 + b as u64 + c;
                let r = (r64 as u32) & m;
                self.setf(CF, r64 > m as u64);
                self.setf(OF, (!(a ^ b) & (a ^ r) & sb) != 0);
                self.setf(AF, ((a ^ b ^ r) & 0x10) != 0);
                self.set_szp(r, sz);
                r
            }
            3 | 5 | 7 => {
                let c = if op == 3 && self.cf() { 1u64 } else { 0 };
                let r = (a as u64).wrapping_sub(b as u64).wrapping_sub(c) as u32 & m;
                self.setf(CF, (b as u64 + c) > a as u64);
                self.setf(OF, ((a ^ b) & (a ^ r) & sb) != 0);
                self.setf(AF, ((a ^ b ^ r) & 0x10) != 0);
                self.set_szp(r, sz);
                r
            }
            _ => {
                let r = match op {
                    1 => a | b,
                    4 => a & b,
                    _ => a ^ b,
                };
                self.flags &= !(CF | OF | AF);
                self.set_szp(r, sz);
                r
            }
        }
    }

    fn inc_dec(&mut self, v: u32, sz: u8, dec: bool) -> u32 {
        let cf = self.cf();
        let r = self.alu(if dec { 5 } else { 0 }, v, 1, sz);
        self.setf(CF, cf);
        r
    }

    /// Shifts and rotates: rol ror rcl rcr shl shr sal sar.
    fn shift(&mut self, op: usize, v: u32, cnt: u32, sz: u8) -> u32 {
        let bits = sz as u32 * 8;
        let m = mask(sz);
        let cnt = cnt & 0x1f;
        if cnt == 0 {
            return v & m;
        }
        let mut v = v & m;
        let sb = sign(sz);
        match op {
            0 => {
                for _ in 0..cnt {
                    let c = v & sb != 0;
                    v = ((v << 1) | c as u32) & m;
                    self.setf(CF, c);
                }
                self.setf(OF, ((v & sb != 0) as u32 ^ (v & 1)) != 0);
            }
            1 => {
                for _ in 0..cnt {
                    let c = v & 1 != 0;
                    v = (v >> 1) | if c { sb } else { 0 };
                    self.setf(CF, c);
                }
                self.setf(OF, ((v ^ (v << 1)) & sb) != 0);
            }
            2 => {
                for _ in 0..cnt {
                    let c = v & sb != 0;
                    v = ((v << 1) | self.cf() as u32) & m;
                    self.setf(CF, c);
                }
                self.setf(OF, ((v & sb != 0) as u32 ^ self.cf() as u32) != 0);
            }
            3 => {
                for _ in 0..cnt {
                    let c = v & 1 != 0;
                    v = (v >> 1) | if self.cf() { sb } else { 0 };
                    self.setf(CF, c);
                }
                self.setf(OF, ((v ^ (v << 1)) & sb) != 0);
            }
            4 | 6 => {
                let c = if cnt <= bits { (v >> (bits - cnt)) & 1 != 0 } else { false };
                v = if cnt >= bits { 0 } else { (v << cnt) & m };
                self.setf(CF, c);
                self.setf(OF, ((v & sb != 0) as u32 ^ c as u32) != 0);
                self.set_szp(v, sz);
            }
            5 => {
                let c = (v >> (cnt - 1)) & 1 != 0;
                self.setf(OF, v & sb != 0);
                v = if cnt >= bits { 0 } else { v >> cnt };
                self.setf(CF, c);
                self.set_szp(v, sz);
            }
            _ => {
                let sv = if sz == 1 { v as u8 as i8 as i32 } else if sz == 2 { v as u16 as i16 as i32 } else { v as i32 };
                let c = (sv >> (cnt - 1).min(31)) & 1 != 0;
                v = (sv >> cnt.min(31)) as u32 & m;
                self.setf(CF, c);
                self.setf(OF, false);
                self.set_szp(v, sz);
            }
        }
        v
    }

    fn cond(&self, c: u8) -> bool {
        let f = self.flags;
        let r = match c >> 1 {
            0 => f & OF != 0,
            1 => f & CF != 0,
            2 => f & ZF != 0,
            3 => f & (CF | ZF) != 0,
            4 => f & SF != 0,
            5 => f & PF != 0,
            6 => (f & SF != 0) != (f & OF != 0),
            _ => f & ZF != 0 || (f & SF != 0) != (f & OF != 0),
        };
        if c & 1 != 0 {
            !r
        } else {
            r
        }
    }

    // ------------------------------------------------------------------ string ops
    fn str_seg(&self, d: &Decoded) -> usize {
        d.seg_override.unwrap_or(DS)
    }
    fn step_si_di(&mut self, which: u8, sz: u8) {
        let delta = if self.flags & DF != 0 { (sz as u16).wrapping_neg() } else { sz as u16 };
        if which & 1 != 0 {
            let v = (self.r[SI] as u16).wrapping_add(delta);
            self.set16(SI, v);
        }
        if which & 2 != 0 {
            let v = (self.r[DI] as u16).wrapping_add(delta);
            self.set16(DI, v);
        }
    }

    fn string_op(&mut self, mem: &mut Mem, d: &Decoded, op: u8, sz: u8) {
        let rep = d.rep;
        loop {
            if rep != 0 && self.r[CX] as u16 == 0 {
                break;
            }
            let src = mem.lin(self.seg[self.str_seg(d)], self.r[SI] as u16);
            let dst = mem.lin(self.seg[ES], self.r[DI] as u16);
            let mut cmp_stop = false;
            match op {
                // movs
                0 => {
                    let v = self.rd(mem, Loc::Mem(src), sz);
                    self.wr(mem, Loc::Mem(dst), sz, v);
                    self.step_si_di(3, sz);
                }
                // cmps
                1 => {
                    let a = self.rd(mem, Loc::Mem(src), sz);
                    let b = self.rd(mem, Loc::Mem(dst), sz);
                    self.alu(7, a, b, sz);
                    self.step_si_di(3, sz);
                    cmp_stop = true;
                }
                // stos
                2 => {
                    let v = self.get(AX, sz);
                    self.wr(mem, Loc::Mem(dst), sz, v);
                    self.step_si_di(2, sz);
                }
                // lods
                3 => {
                    let v = self.rd(mem, Loc::Mem(src), sz);
                    self.set(AX, sz, v);
                    self.step_si_di(1, sz);
                }
                // scas
                _ => {
                    let a = self.get(AX, sz);
                    let b = self.rd(mem, Loc::Mem(dst), sz);
                    self.alu(7, a, b, sz);
                    self.step_si_di(2, sz);
                    cmp_stop = true;
                }
            }
            if rep == 0 {
                break;
            }
            let c = (self.r[CX] as u16).wrapping_sub(1);
            self.set16(CX, c);
            if cmp_stop {
                let z = self.flags & ZF != 0;
                if (rep == 0xf3 && !z) || (rep == 0xf2 && z) {
                    break;
                }
            }
        }
    }

    // ------------------------------------------------------------------ far transfers
    pub fn far_jump(&mut self, mem: &Mem, sel: u16, off: u16) -> Result<(), Fault> {
        self.load_seg(mem, CS, sel)?;
        self.ip = off;
        Ok(())
    }

    // ------------------------------------------------------------------ the interpreter
    pub fn step(&mut self, mem: &mut Mem) -> Result<(), Fault> {
        let start_ip = self.ip;
        let mut d = Decoded { seg_override: None, op32: false, rep: 0 };
        let mut op;
        loop {
            op = self.fetch8(mem);
            match op {
                0x26 => d.seg_override = Some(ES),
                0x2e => d.seg_override = Some(CS),
                0x36 => d.seg_override = Some(SS),
                0x3e => d.seg_override = Some(DS),
                0x64 => d.seg_override = Some(FS),
                0x65 => d.seg_override = Some(GS),
                0x66 => d.op32 = true,
                0x67 => {}
                0xf0 => {}
                0xf2 | 0xf3 => d.rep = op,
                _ => break,
            }
        }
        self.insns += 1;
        let osz: u8 = if d.op32 { 4 } else { 2 };
        let invalid = |cpu: &Cpu, mem: &Mem| {
            let a = mem.lin(cpu.seg[CS], start_ip);
            Fault::Invalid(cpu.seg[CS], start_ip, mem.read_bytes(a, 8))
        };
        match op {
            // ALU r/m, reg / reg, r/m / acc, imm
            0x00..=0x3f if op & 7 < 6 => {
                let alu_op = (op >> 3) as usize;
                let sz = if op & 1 == 0 { 1 } else { osz };
                match op & 7 {
                    0 | 1 => {
                        let (reg, l, ..) = self.modrm(mem, &d);
                        let a = self.rd(mem, l, sz);
                        let b = self.get(reg, sz);
                        let r = self.alu(alu_op, a, b, sz);
                        if alu_op != 7 {
                            self.wr(mem, l, sz, r);
                        }
                    }
                    2 | 3 => {
                        let (reg, l, ..) = self.modrm(mem, &d);
                        let a = self.get(reg, sz);
                        let b = self.rd(mem, l, sz);
                        let r = self.alu(alu_op, a, b, sz);
                        if alu_op != 7 {
                            self.set(reg, sz, r);
                        }
                    }
                    _ => {
                        let sz = if op & 1 == 0 { 1 } else { osz };
                        let b = self.fetch(mem, sz);
                        let a = self.get(AX, sz);
                        let r = self.alu(alu_op, a, b, sz);
                        if alu_op != 7 {
                            self.set(AX, sz, r);
                        }
                    }
                }
            }
            0x06 | 0x0e | 0x16 | 0x1e => {
                let s = (op >> 3) as usize;
                let v = self.seg[s];
                self.push(mem, v as u32, d.op32);
            }
            0x07 | 0x17 | 0x1f => {
                let s = (op >> 3) as usize;
                let v = self.pop(mem, d.op32) as u16;
                self.load_seg(mem, s, v)?;
            }
            0x27 => {
                // daa
                let al = self.get(AX, 1);
                let mut v = al;
                let cf = self.cf();
                if (al & 0xf) > 9 || self.flags & AF != 0 {
                    v = v.wrapping_add(6);
                    self.flags |= AF;
                }
                if al > 0x99 || cf {
                    v = v.wrapping_add(0x60);
                    self.flags |= CF;
                }
                self.set(AX, 1, v);
                self.set_szp(v, 1);
            }
            0x2f => {
                let al = self.get(AX, 1);
                let mut v = al;
                let cf = self.cf();
                if (al & 0xf) > 9 || self.flags & AF != 0 {
                    v = v.wrapping_sub(6);
                    self.flags |= AF;
                }
                if al > 0x99 || cf {
                    v = v.wrapping_sub(0x60);
                    self.flags |= CF;
                }
                self.set(AX, 1, v);
                self.set_szp(v, 1);
            }
            0x37 | 0x3f => {
                // aaa / aas
                let al = self.get(AX, 1);
                if (al & 0xf) > 9 || self.flags & AF != 0 {
                    let ax = self.r[AX] as u16;
                    let ax = if op == 0x37 { ax.wrapping_add(0x106) } else { ax.wrapping_sub(6).wrapping_sub(0x100) };
                    self.set16(AX, ax);
                    self.flags |= AF | CF;
                } else {
                    self.flags &= !(AF | CF);
                }
                let v = self.get(AX, 1) & 0xf;
                self.set(AX, 1, v);
            }
            0x40..=0x47 => {
                let r = (op & 7) as usize;
                let v = self.get(r, osz);
                let v = self.inc_dec(v, osz, false);
                self.set(r, osz, v);
            }
            0x48..=0x4f => {
                let r = (op & 7) as usize;
                let v = self.get(r, osz);
                let v = self.inc_dec(v, osz, true);
                self.set(r, osz, v);
            }
            0x50..=0x57 => {
                let v = self.get((op & 7) as usize, osz);
                self.push(mem, v, d.op32);
            }
            0x58..=0x5f => {
                let v = self.pop(mem, d.op32);
                self.set((op & 7) as usize, osz, v);
            }
            0x60 => {
                let sp = self.get(SP, osz);
                for r in 0..8 {
                    let v = if r == SP { sp } else { self.get(r, osz) };
                    self.push(mem, v, d.op32);
                }
            }
            0x61 => {
                for r in (0..8).rev() {
                    let v = self.pop(mem, d.op32);
                    if r != SP {
                        self.set(r, osz, v);
                    }
                }
            }
            0x62 => {
                // bound: never out of range for these programs
                let _ = self.modrm(mem, &d);
            }
            0x68 => {
                let v = self.fetch(mem, osz);
                self.push(mem, v, d.op32);
            }
            0x6a => {
                let v = self.fetch8(mem) as i8 as i32 as u32;
                self.push(mem, v, d.op32);
            }
            0x69 | 0x6b => {
                let (reg, l, ..) = self.modrm(mem, &d);
                let a = self.rd(mem, l, osz);
                let b = if op == 0x6b { self.fetch8(mem) as i8 as i32 as u32 } else { self.fetch(mem, osz) };
                self.imul3(reg, a, b, osz);
            }
            0x6c..=0x6f => {
                // ins / outs: no ports here
                if d.rep != 0 {
                    self.set16(CX, 0);
                }
            }
            0x70..=0x7f => {
                let disp = self.fetch8(mem) as i8 as i16 as u16;
                if self.cond(op & 15) {
                    self.ip = self.ip.wrapping_add(disp);
                }
            }
            0x80..=0x83 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                let b = match op {
                    0x81 => self.fetch(mem, sz),
                    0x83 => self.fetch8(mem) as i8 as i32 as u32,
                    _ => self.fetch8(mem) as u32,
                };
                let a = self.rd(mem, l, sz);
                let r = self.alu(reg, a, b, sz);
                if reg != 7 {
                    self.wr(mem, l, sz, r);
                }
            }
            0x84 | 0x85 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                let a = self.rd(mem, l, sz);
                let b = self.get(reg, sz);
                self.alu(4, a, b, sz);
            }
            0x86 | 0x87 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                let a = self.rd(mem, l, sz);
                let b = self.get(reg, sz);
                self.wr(mem, l, sz, b);
                self.set(reg, sz, a);
            }
            0x88..=0x8b => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                if op & 2 == 0 {
                    let v = self.get(reg, sz);
                    self.wr(mem, l, sz, v);
                } else {
                    let v = self.rd(mem, l, sz);
                    self.set(reg, sz, v);
                }
            }
            0x8c => {
                let (reg, l, ..) = self.modrm(mem, &d);
                let v = self.seg[reg.min(5)] as u32;
                let sz = if matches!(l, Loc::Reg(_)) { osz } else { 2 };
                self.wr(mem, l, sz, v);
            }
            0x8d => {
                let (reg, _, off, _) = self.modrm(mem, &d);
                self.set(reg, osz, off as u32);
            }
            0x8e => {
                let (reg, l, ..) = self.modrm(mem, &d);
                let v = self.rd(mem, l, 2) as u16;
                self.load_seg(mem, reg.min(5), v)?;
            }
            0x8f => {
                let (_, l, ..) = self.modrm(mem, &d);
                let v = self.pop(mem, d.op32);
                self.wr(mem, l, osz, v);
            }
            0x90 => {}
            0x91..=0x97 => {
                let r = (op & 7) as usize;
                let a = self.get(AX, osz);
                let b = self.get(r, osz);
                self.set(AX, osz, b);
                self.set(r, osz, a);
            }
            0x98 => {
                if d.op32 {
                    let v = self.r[AX] as u16 as i16 as i32 as u32;
                    self.r[AX] = v;
                } else {
                    let v = self.r[AX] as u8 as i8 as i16 as u16;
                    self.set16(AX, v);
                }
            }
            0x99 => {
                if d.op32 {
                    self.r[DX] = if self.r[AX] & 0x8000_0000 != 0 { 0xffff_ffff } else { 0 };
                } else {
                    let v = if self.r[AX] & 0x8000 != 0 { 0xffff } else { 0 };
                    self.set16(DX, v);
                }
            }
            0x9a => {
                let off = self.fetch16(mem);
                let sel = self.fetch16(mem);
                let (cs, ip) = (self.seg[CS], self.ip);
                self.push16(mem, cs);
                self.push16(mem, ip);
                self.far_jump(mem, sel, off)?;
            }
            0x9b => {}
            0x9c => {
                let f = self.flags | 2;
                self.push(mem, f, d.op32);
            }
            0x9d => {
                let v = self.pop(mem, d.op32);
                self.flags = (self.flags & !0xffff) | (v & 0x0fd5) | 2;
            }
            0x9e => {
                let ah = self.get(4, 1);
                self.flags = (self.flags & !0xd5) | (ah & 0xd5);
            }
            0x9f => {
                let f = self.flags & 0xff | 2;
                self.set(4, 1, f);
            }
            0xa0..=0xa3 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let off = self.fetch16(mem);
                let a = mem.lin(self.seg[d.seg_override.unwrap_or(DS)], off);
                if op < 0xa2 {
                    let v = self.rd(mem, Loc::Mem(a), sz);
                    self.set(AX, sz, v);
                } else {
                    let v = self.get(AX, sz);
                    self.wr(mem, Loc::Mem(a), sz, v);
                }
            }
            0xa4..=0xa7 | 0xaa..=0xaf => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let kind = match op {
                    0xa4 | 0xa5 => 0,
                    0xa6 | 0xa7 => 1,
                    0xaa | 0xab => 2,
                    0xac | 0xad => 3,
                    _ => 4,
                };
                self.string_op(mem, &d, kind, sz);
            }
            0xa8 | 0xa9 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let b = self.fetch(mem, sz);
                let a = self.get(AX, sz);
                self.alu(4, a, b, sz);
            }
            0xb0..=0xb7 => {
                let v = self.fetch8(mem) as u32;
                self.set((op & 7) as usize, 1, v);
            }
            0xb8..=0xbf => {
                let v = self.fetch(mem, osz);
                self.set((op & 7) as usize, osz, v);
            }
            0xc0 | 0xc1 | 0xd0..=0xd3 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                let cnt = match op {
                    0xc0 | 0xc1 => self.fetch8(mem) as u32,
                    0xd0 | 0xd1 => 1,
                    _ => self.get(CX, 1),
                };
                let v = self.rd(mem, l, sz);
                let r = self.shift(reg, v, cnt, sz);
                self.wr(mem, l, sz, r);
            }
            0xc2 => {
                let n = self.fetch16(mem);
                self.ip = self.pop16(mem);
                let sp = self.sp().wrapping_add(n);
                self.set16(SP, sp);
            }
            0xc3 => self.ip = self.pop16(mem),
            0xc4 | 0xc5 => {
                let (reg, l, ..) = self.modrm(mem, &d);
                let Loc::Mem(a) = l else { return Err(invalid(self, mem)) };
                let off = self.rd(mem, Loc::Mem(a), osz);
                let sel = mem.rw(a + osz as u32);
                self.load_seg(mem, if op == 0xc4 { ES } else { DS }, sel)?;
                self.set(reg, osz, off);
            }
            0xc6 | 0xc7 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (_, l, ..) = self.modrm(mem, &d);
                let v = self.fetch(mem, sz);
                self.wr(mem, l, sz, v);
            }
            0xc8 => {
                let size = self.fetch16(mem);
                let level = self.fetch8(mem) & 31;
                let bp = self.r[BP] as u16;
                self.push16(mem, bp);
                let frame = self.sp();
                for i in 1..level {
                    let a = mem.lin(self.seg[SS], bp.wrapping_sub(2 * i as u16));
                    let v = mem.rw(a);
                    self.push16(mem, v);
                }
                if level > 0 {
                    self.push16(mem, frame);
                }
                self.set16(BP, frame);
                let sp = self.sp().wrapping_sub(size);
                self.set16(SP, sp);
            }
            0xc9 => {
                let bp = self.r[BP] as u16;
                self.set16(SP, bp);
                let v = self.pop16(mem);
                self.set16(BP, v);
            }
            0xca | 0xcb => {
                let n = if op == 0xca { self.fetch16(mem) } else { 0 };
                let ip = self.pop16(mem);
                let cs = self.pop16(mem);
                let sp = self.sp().wrapping_add(n);
                self.set16(SP, sp);
                self.far_jump(mem, cs, ip)?;
            }
            0xcc => return Err(Fault::Int(3)),
            0xcd => {
                let n = self.fetch8(mem);
                return Err(Fault::Int(n));
            }
            0xce => {
                if self.flags & OF != 0 {
                    return Err(Fault::Int(4));
                }
            }
            0xcf => {
                self.ip = self.pop16(mem);
                let cs = self.pop16(mem);
                self.load_seg(mem, CS, cs)?;
                let f = self.pop16(mem) as u32;
                self.flags = (self.flags & !0xffff) | (f & 0x0fd5) | 2;
            }
            0xd4 => {
                let base = self.fetch8(mem) as u32;
                if base == 0 {
                    return Err(Fault::DivideError);
                }
                let al = self.get(AX, 1);
                self.set(4, 1, al / base);
                self.set(AX, 1, al % base);
                let v = self.get(AX, 1);
                self.set_szp(v, 1);
            }
            0xd5 => {
                let base = self.fetch8(mem) as u32;
                let v = (self.get(AX, 1) + self.get(4, 1) * base) & 0xff;
                self.set16(AX, v as u16);
                self.set_szp(v, 1);
            }
            0xd6 => {
                let v = if self.cf() { 0xff } else { 0 };
                self.set(AX, 1, v);
            }
            0xd7 => {
                let off = (self.r[BX] as u16).wrapping_add(self.get(AX, 1) as u16);
                let v = mem.rb(mem.lin(self.seg[d.seg_override.unwrap_or(DS)], off)) as u32;
                self.set(AX, 1, v);
            }
            0xd8..=0xdf => {
                let m = mem.rb(mem.lin(self.seg[CS], self.ip));
                if m >= 0xc0 {
                    self.ip = self.ip.wrapping_add(1);
                    let ax = self.fpu.reg_op(op, m)?;
                    if let Some(v) = ax {
                        self.set16(AX, v);
                    }
                } else {
                    let (_, l, ..) = self.modrm(mem, &d);
                    let Loc::Mem(a) = l else { return Err(invalid(self, mem)) };
                    self.fpu.mem_op(op, (m >> 3) & 7, a, mem)?;
                }
            }
            0xe0..=0xe3 => {
                let disp = self.fetch8(mem) as i8 as i16 as u16;
                let take = if op == 0xe3 {
                    self.r[CX] as u16 == 0
                } else {
                    let c = (self.r[CX] as u16).wrapping_sub(1);
                    self.set16(CX, c);
                    let z = self.flags & ZF != 0;
                    c != 0 && match op {
                        0xe0 => !z,
                        0xe1 => z,
                        _ => true,
                    }
                };
                if take {
                    self.ip = self.ip.wrapping_add(disp);
                }
            }
            0xe4 | 0xe5 | 0xec | 0xed => {
                if op < 0xe8 {
                    self.fetch8(mem);
                }
                let sz = if op & 1 == 0 { 1 } else { osz };
                self.set(AX, sz, mask(sz));
            }
            0xe6 | 0xe7 | 0xee | 0xef => {
                if op < 0xe8 {
                    self.fetch8(mem);
                }
            }
            0xe8 => {
                let disp = self.fetch16(mem);
                let ip = self.ip;
                self.push16(mem, ip);
                self.ip = ip.wrapping_add(disp);
            }
            0xe9 => {
                let disp = self.fetch16(mem);
                self.ip = self.ip.wrapping_add(disp);
            }
            0xea => {
                let off = self.fetch16(mem);
                let sel = self.fetch16(mem);
                self.far_jump(mem, sel, off)?;
            }
            0xeb => {
                let disp = self.fetch8(mem) as i8 as i16 as u16;
                self.ip = self.ip.wrapping_add(disp);
            }
            0xf4 => return Err(Fault::Halt),
            0xf5 => self.flags ^= CF,
            0xf6 | 0xf7 => {
                let sz = if op & 1 == 0 { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                let v = self.rd(mem, l, sz);
                match reg {
                    0 | 1 => {
                        let b = self.fetch(mem, sz);
                        self.alu(4, v, b, sz);
                    }
                    2 => self.wr(mem, l, sz, !v & mask(sz)),
                    3 => {
                        let r = self.alu(5, 0, v, sz);
                        self.setf(CF, v & mask(sz) != 0);
                        self.wr(mem, l, sz, r);
                    }
                    4 | 5 => self.mul(v, sz, reg == 5),
                    _ => self.div(v, sz, reg == 7)?,
                }
            }
            0xf8 => self.flags &= !CF,
            0xf9 => self.flags |= CF,
            0xfa => self.flags &= !IF,
            0xfb => self.flags |= IF,
            0xfc => self.flags &= !DF,
            0xfd => self.flags |= DF,
            0xfe | 0xff => {
                let sz = if op == 0xfe { 1 } else { osz };
                let (reg, l, ..) = self.modrm(mem, &d);
                match reg {
                    0 | 1 => {
                        let v = self.rd(mem, l, sz);
                        let r = self.inc_dec(v, sz, reg == 1);
                        self.wr(mem, l, sz, r);
                    }
                    2 => {
                        let t = self.rd(mem, l, 2) as u16;
                        let ip = self.ip;
                        self.push16(mem, ip);
                        self.ip = t;
                    }
                    3 | 5 => {
                        let Loc::Mem(a) = l else { return Err(invalid(self, mem)) };
                        let off = mem.rw(a);
                        let sel = mem.rw(a + 2);
                        if reg == 3 {
                            let (cs, ip) = (self.seg[CS], self.ip);
                            self.push16(mem, cs);
                            self.push16(mem, ip);
                        }
                        self.far_jump(mem, sel, off)?;
                    }
                    4 => self.ip = self.rd(mem, l, 2) as u16,
                    6 => {
                        let v = self.rd(mem, l, osz);
                        self.push(mem, v, d.op32);
                    }
                    _ => return Err(invalid(self, mem)),
                }
            }
            0x0f => {
                let op2 = self.fetch8(mem);
                match op2 {
                    0x80..=0x8f => {
                        let disp = self.fetch16(mem);
                        if self.cond(op2 & 15) {
                            self.ip = self.ip.wrapping_add(disp);
                        }
                    }
                    0x90..=0x9f => {
                        let (_, l, ..) = self.modrm(mem, &d);
                        let v = self.cond(op2 & 15) as u32;
                        self.wr(mem, l, 1, v);
                    }
                    0xa0 | 0xa8 => {
                        let s = if op2 == 0xa0 { FS } else { GS };
                        let v = self.seg[s];
                        self.push(mem, v as u32, d.op32);
                    }
                    0xa1 | 0xa9 => {
                        let s = if op2 == 0xa1 { FS } else { GS };
                        let v = self.pop(mem, d.op32) as u16;
                        self.load_seg(mem, s, v)?;
                    }
                    0xaf => {
                        let (reg, l, ..) = self.modrm(mem, &d);
                        let a = self.get(reg, osz);
                        let b = self.rd(mem, l, osz);
                        self.imul3(reg, a, b, osz);
                    }
                    0xb6 | 0xb7 | 0xbe | 0xbf => {
                        let (reg, l, ..) = self.modrm(mem, &d);
                        let ssz = if op2 & 1 == 0 { 1 } else { 2 };
                        let v = self.rd(mem, l, ssz);
                        let v = if op2 >= 0xbe {
                            if ssz == 1 { v as u8 as i8 as i32 as u32 } else { v as u16 as i16 as i32 as u32 }
                        } else {
                            v
                        };
                        self.set(reg, osz, v);
                    }
                    0xa4 | 0xa5 | 0xac | 0xad => {
                        let (reg, l, ..) = self.modrm(mem, &d);
                        let cnt = if op2 & 1 == 0 { self.fetch8(mem) as u32 } else { self.get(CX, 1) } & 31;
                        let a = self.rd(mem, l, osz);
                        let b = self.get(reg, osz);
                        if cnt != 0 {
                            let bits = osz as u32 * 8;
                            let r = if op2 < 0xac {
                                ((a as u64) << cnt | (b as u64) >> (bits - cnt)) as u32
                            } else {
                                ((a as u64) >> cnt | (b as u64) << (bits - cnt)) as u32
                            } & mask(osz);
                            self.wr(mem, l, osz, r);
                            self.set_szp(r, osz);
                        }
                    }
                    _ => return Err(invalid(self, mem)),
                }
            }
            _ => return Err(invalid(self, mem)),
        }
        Ok(())
    }

    fn imul3(&mut self, reg: usize, a: u32, b: u32, sz: u8) {
        let (a, b) = if sz == 2 { (a as u16 as i16 as i64, b as u16 as i16 as i64) } else { (a as i32 as i64, b as i32 as i64) };
        let r = a * b;
        self.set(reg, sz, r as u32);
        let fits = if sz == 2 { r == r as i16 as i64 } else { r == r as i32 as i64 };
        self.setf(CF, !fits);
        self.setf(OF, !fits);
    }

    fn mul(&mut self, v: u32, sz: u8, signed: bool) {
        match sz {
            1 => {
                let a = self.get(AX, 1);
                let r = if signed { ((a as u8 as i8 as i16) * (v as u8 as i8 as i16)) as u16 } else { (a * v) as u16 };
                self.set16(AX, r);
                let over = if signed { r as i16 != r as u8 as i8 as i16 } else { r >> 8 != 0 };
                self.setf(CF, over);
                self.setf(OF, over);
            }
            2 => {
                let a = self.get(AX, 2);
                let r = if signed { ((a as u16 as i16 as i32) * (v as u16 as i16 as i32)) as u32 } else { a * v };
                self.set16(AX, r as u16);
                self.set16(DX, (r >> 16) as u16);
                let over = if signed { r as i32 != r as u16 as i16 as i32 } else { r >> 16 != 0 };
                self.setf(CF, over);
                self.setf(OF, over);
            }
            _ => {
                let a = self.r[AX];
                let r = if signed { ((a as i32 as i64) * (v as i32 as i64)) as u64 } else { a as u64 * v as u64 };
                self.r[AX] = r as u32;
                self.r[DX] = (r >> 32) as u32;
                let over = if signed { r as i64 != r as i32 as i64 } else { r >> 32 != 0 };
                self.setf(CF, over);
                self.setf(OF, over);
            }
        }
    }

    fn div(&mut self, v: u32, sz: u8, signed: bool) -> Result<(), Fault> {
        if v & mask(sz) == 0 {
            return Err(Fault::DivideError);
        }
        match sz {
            1 => {
                let a = self.get(AX, 2);
                if signed {
                    let (n, dv) = (a as u16 as i16 as i32, v as u8 as i8 as i32);
                    let (q, r) = (n / dv, n % dv);
                    if q != q as i8 as i32 {
                        return Err(Fault::DivideError);
                    }
                    self.set(AX, 1, q as u32);
                    self.set(4, 1, r as u32);
                } else {
                    let q = a / v;
                    if q > 0xff {
                        return Err(Fault::DivideError);
                    }
                    self.set(AX, 1, q);
                    self.set(4, 1, a % v);
                }
            }
            2 => {
                let n = (self.get(DX, 2) << 16) | self.get(AX, 2);
                if signed {
                    let (n, dv) = (n as i32 as i64, v as u16 as i16 as i64);
                    let (q, r) = (n / dv, n % dv);
                    if q != q as i16 as i64 {
                        return Err(Fault::DivideError);
                    }
                    self.set16(AX, q as u16);
                    self.set16(DX, r as u16);
                } else {
                    let q = n / v;
                    if q > 0xffff {
                        return Err(Fault::DivideError);
                    }
                    self.set16(AX, q as u16);
                    self.set16(DX, (n % v) as u16);
                }
            }
            _ => {
                let n = ((self.r[DX] as u64) << 32) | self.r[AX] as u64;
                if signed {
                    let (n, dv) = (n as i64 as i128, v as i32 as i128);
                    let (q, r) = (n / dv, n % dv);
                    if q != q as i32 as i128 {
                        return Err(Fault::DivideError);
                    }
                    self.r[AX] = q as u32;
                    self.r[DX] = r as u32;
                } else {
                    let q = n / v as u64;
                    if q > 0xffff_ffff {
                        return Err(Fault::DivideError);
                    }
                    self.r[AX] = q as u32;
                    self.r[DX] = (n % v as u64) as u32;
                }
            }
        }
        Ok(())
    }
}
