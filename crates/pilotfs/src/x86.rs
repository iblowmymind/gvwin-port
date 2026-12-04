//! A small x86-32 (flat, protected mode) interpreter for running Setup's own installer code
//! (NATIVINS.DLL, a Watcom Win386 32-bit image) from the GVWin CD. It implements the integer
//! subset that NATIVINS uses; anything else stops with `Fault::Unimplemented`.

pub const EAX: usize = 0;
pub const ECX: usize = 1;
pub const EDX: usize = 2;
pub const EBX: usize = 3;
pub const ESP: usize = 4;
pub const EBP: usize = 5;
pub const ESI: usize = 6;
pub const EDI: usize = 7;

const PAGE_BITS: u32 = 16;

#[derive(Debug)]
pub enum Fault {
    Unimplemented(u32, u8),
    Unmapped(u32),
    DivideError(u32),
    /// raised by a host stub (e.g. longjmp)
    Stop(u32),
}

/// Flat memory made of lazily allocated 64 KB blocks inside the mapped ranges.
pub struct Mem {
    blocks: Vec<Option<Box<[u8]>>>,
    ranges: Vec<(u32, u32)>,
}

impl Mem {
    pub fn new() -> Mem {
        Mem { blocks: (0..1usize << (32 - PAGE_BITS)).map(|_| None).collect(), ranges: Vec::new() }
    }
    pub fn map(&mut self, start: u32, len: u32) {
        self.ranges.push((start, start.wrapping_add(len)));
    }
    #[inline]
    fn block(&mut self, a: u32) -> Result<&mut [u8], Fault> {
        let k = (a >> PAGE_BITS) as usize;
        if self.blocks[k].is_none() {
            if !self.ranges.iter().any(|&(s, e)| a >= s && a < e) {
                return Err(Fault::Unmapped(a));
            }
            self.blocks[k] = Some(vec![0u8; 1 << PAGE_BITS].into_boxed_slice());
        }
        Ok(self.blocks[k].as_mut().unwrap())
    }
    #[inline]
    pub fn r8(&mut self, a: u32) -> Result<u8, Fault> {
        Ok(self.block(a)?[(a & 0xffff) as usize])
    }
    #[inline]
    pub fn w8(&mut self, a: u32, v: u8) -> Result<(), Fault> {
        self.block(a)?[(a & 0xffff) as usize] = v;
        Ok(())
    }
    pub fn r16(&mut self, a: u32) -> Result<u16, Fault> {
        if a & 0xffff <= 0xfffe {
            let b = self.block(a)?;
            let o = (a & 0xffff) as usize;
            return Ok(u16::from_le_bytes([b[o], b[o + 1]]));
        }
        Ok(self.r8(a)? as u16 | (self.r8(a.wrapping_add(1))? as u16) << 8)
    }
    pub fn r32(&mut self, a: u32) -> Result<u32, Fault> {
        if a & 0xffff <= 0xfffc {
            let b = self.block(a)?;
            let o = (a & 0xffff) as usize;
            return Ok(u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]));
        }
        Ok(self.r16(a)? as u32 | (self.r16(a.wrapping_add(2))? as u32) << 16)
    }
    pub fn w16(&mut self, a: u32, v: u16) -> Result<(), Fault> {
        self.w8(a, v as u8)?;
        self.w8(a.wrapping_add(1), (v >> 8) as u8)
    }
    pub fn w32(&mut self, a: u32, v: u32) -> Result<(), Fault> {
        if a & 0xffff <= 0xfffc {
            let b = self.block(a)?;
            let o = (a & 0xffff) as usize;
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
            return Ok(());
        }
        self.w16(a, v as u16)?;
        self.w16(a.wrapping_add(2), (v >> 16) as u16)
    }
    pub fn read(&mut self, a: u32, out: &mut [u8]) -> Result<(), Fault> {
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.r8(a.wrapping_add(i as u32))?;
        }
        Ok(())
    }
    pub fn write(&mut self, a: u32, data: &[u8]) -> Result<(), Fault> {
        for (i, &b) in data.iter().enumerate() {
            self.w8(a.wrapping_add(i as u32), b)?;
        }
        Ok(())
    }
}

impl Default for Mem {
    fn default() -> Self {
        Mem::new()
    }
}

pub struct Cpu {
    pub r: [u32; 8],
    pub eip: u32,
    cf: bool,
    zf: bool,
    sf: bool,
    of: bool,
    df: bool,
    pub mem: Mem,
    pub insns: u64,
}

#[derive(Clone, Copy)]
enum Loc {
    Reg(usize),
    Mem(u32),
}

impl Cpu {
    pub fn new(mem: Mem) -> Cpu {
        Cpu { r: [0; 8], eip: 0, cf: false, zf: false, sf: false, of: false, df: false, mem, insns: 0 }
    }

    // ---- register access by operand size (8-bit registers: al cl dl bl ah ch dh bh)
    fn get(&mut self, l: Loc, sz: u8) -> Result<u32, Fault> {
        match l {
            Loc::Reg(i) => Ok(match sz {
                1 => {
                    if i < 4 {
                        self.r[i] & 0xff
                    } else {
                        (self.r[i - 4] >> 8) & 0xff
                    }
                }
                2 => self.r[i] & 0xffff,
                _ => self.r[i],
            }),
            Loc::Mem(a) => match sz {
                1 => Ok(self.mem.r8(a)? as u32),
                2 => Ok(self.mem.r16(a)? as u32),
                _ => self.mem.r32(a),
            },
        }
    }
    fn set(&mut self, l: Loc, sz: u8, v: u32) -> Result<(), Fault> {
        match l {
            Loc::Reg(i) => {
                match sz {
                    1 => {
                        if i < 4 {
                            self.r[i] = (self.r[i] & !0xff) | (v & 0xff);
                        } else {
                            self.r[i - 4] = (self.r[i - 4] & !0xff00) | ((v & 0xff) << 8);
                        }
                    }
                    2 => self.r[i] = (self.r[i] & !0xffff) | (v & 0xffff),
                    _ => self.r[i] = v,
                }
                Ok(())
            }
            Loc::Mem(a) => match sz {
                1 => self.mem.w8(a, v as u8),
                2 => self.mem.w16(a, v as u16),
                _ => self.mem.w32(a, v),
            },
        }
    }

    // ---- instruction stream
    fn fetch8(&mut self) -> Result<u8, Fault> {
        let b = self.mem.r8(self.eip)?;
        self.eip = self.eip.wrapping_add(1);
        Ok(b)
    }
    fn fetch16(&mut self) -> Result<u16, Fault> {
        let v = self.mem.r16(self.eip)?;
        self.eip = self.eip.wrapping_add(2);
        Ok(v)
    }
    fn fetch32(&mut self) -> Result<u32, Fault> {
        let v = self.mem.r32(self.eip)?;
        self.eip = self.eip.wrapping_add(4);
        Ok(v)
    }
    fn imm(&mut self, sz: u8) -> Result<u32, Fault> {
        Ok(match sz {
            1 => self.fetch8()? as u32,
            2 => self.fetch16()? as u32,
            _ => self.fetch32()?,
        })
    }

    /// Decode a ModRM byte: (reg field, r/m location).
    fn modrm(&mut self) -> Result<(usize, Loc), Fault> {
        let m = self.fetch8()?;
        let md = m >> 6;
        let reg = ((m >> 3) & 7) as usize;
        let rm = (m & 7) as usize;
        if md == 3 {
            return Ok((reg, Loc::Reg(rm)));
        }
        let mut addr: u32;
        if rm == 4 {
            let sib = self.fetch8()?;
            let scale = sib >> 6;
            let idx = ((sib >> 3) & 7) as usize;
            let base = (sib & 7) as usize;
            addr = if base == 5 && md == 0 { self.fetch32()? } else { self.r[base] };
            if idx != 4 {
                addr = addr.wrapping_add(self.r[idx] << scale);
            }
        } else if rm == 5 && md == 0 {
            addr = self.fetch32()?;
        } else {
            addr = self.r[rm];
        }
        match md {
            1 => addr = addr.wrapping_add(self.fetch8()? as i8 as i32 as u32),
            2 => addr = addr.wrapping_add(self.fetch32()?),
            _ => {}
        }
        Ok((reg, Loc::Mem(addr)))
    }

    pub fn push(&mut self, v: u32) -> Result<(), Fault> {
        self.r[ESP] = self.r[ESP].wrapping_sub(4);
        self.mem.w32(self.r[ESP], v)
    }
    pub fn pop(&mut self) -> Result<u32, Fault> {
        let v = self.mem.r32(self.r[ESP])?;
        self.r[ESP] = self.r[ESP].wrapping_add(4);
        Ok(v)
    }

    // ---- flags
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
    fn szf(&mut self, v: u32, sz: u8) {
        let v = v & Self::mask(sz);
        self.zf = v == 0;
        self.sf = v & Self::sign(sz) != 0;
    }
    fn alu(&mut self, op: u8, a: u32, b: u32, sz: u8) -> u32 {
        let m = Self::mask(sz);
        let s = Self::sign(sz);
        let (a, b) = (a & m, b & m);
        let r;
        match op {
            0 | 2 => {
                let c = if op == 2 && self.cf { 1u64 } else { 0 };
                let full = a as u64 + b as u64 + c;
                r = (full as u32) & m;
                self.cf = full > m as u64;
                self.of = (!(a ^ b) & (a ^ r) & s) != 0;
            }
            5 | 7 | 3 => {
                let c = if op == 3 && self.cf { 1u64 } else { 0 };
                let full = (a as u64).wrapping_sub(b as u64).wrapping_sub(c);
                r = (full as u32) & m;
                self.cf = (b as u64 + c) > a as u64;
                self.of = ((a ^ b) & (a ^ r) & s) != 0;
            }
            1 => {
                r = a | b;
                self.cf = false;
                self.of = false;
            }
            4 => {
                r = a & b;
                self.cf = false;
                self.of = false;
            }
            _ => {
                r = a ^ b;
                self.cf = false;
                self.of = false;
            }
        }
        self.szf(r, sz);
        r
    }
    fn cond(&self, c: u8) -> bool {
        let v = match c >> 1 {
            0 => self.of,
            1 => self.cf,
            2 => self.zf,
            3 => self.cf || self.zf,
            4 => self.sf,
            5 => false, // parity: not used by NATIVINS
            6 => self.sf != self.of,
            _ => self.zf || (self.sf != self.of),
        };
        if c & 1 != 0 {
            !v
        } else {
            v
        }
    }

    fn shift(&mut self, op: u8, v: u32, count: u32, sz: u8) -> u32 {
        let bits = sz as u32 * 8;
        let m = Self::mask(sz);
        let n = count & 31;
        if n == 0 {
            return v & m;
        }
        let v = v & m;
        let r = match op {
            0 => {
                let n = n % bits;
                let r = ((v << n) | (v >> ((bits - n) % bits))) & m;
                self.cf = r & 1 != 0;
                r
            }
            1 => {
                let n = n % bits;
                let r = ((v >> n) | (v << ((bits - n) % bits))) & m;
                self.cf = r & Self::sign(sz) != 0;
                r
            }
            4 | 6 => {
                let r = if n >= bits { 0 } else { (v << n) & m };
                self.cf = n <= bits && (v >> (bits - n)) & 1 != 0;
                self.szf(r, sz);
                r
            }
            5 => {
                let r = if n >= bits { 0 } else { v >> n };
                self.cf = n <= bits && (v >> (n - 1)) & 1 != 0;
                self.szf(r, sz);
                r
            }
            7 => {
                let sv = match sz {
                    1 => v as u8 as i8 as i32,
                    2 => v as u16 as i16 as i32,
                    _ => v as i32,
                };
                let r = (sv >> n.min(31)) as u32 & m;
                self.cf = (sv >> (n - 1).min(31)) & 1 != 0;
                self.szf(r, sz);
                r
            }
            _ => v,
        };
        r
    }

    /// Execute one instruction.
    pub fn step(&mut self) -> Result<(), Fault> {
        self.insns += 1;
        let start = self.eip;
        let mut sz: u8 = 4;
        let mut rep: u8 = 0;
        let mut op;
        loop {
            op = self.fetch8()?;
            match op {
                0x66 => sz = 2,
                0xf2 | 0xf3 => rep = op,
                0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 => {}
                _ => break,
            }
        }
        match op {
            // ALU r/m, r and r, r/m and acc, imm
            0x00..=0x3d if op & 7 < 6 && op != 0x0f => {
                let alu = op >> 3;
                let s = if op & 1 == 0 { 1 } else { sz };
                match op & 7 {
                    0 | 1 => {
                        let (reg, l) = self.modrm()?;
                        let a = self.get(l, s)?;
                        let b = self.get(Loc::Reg(reg), s)?;
                        let r = self.alu(alu, a, b, s);
                        if alu != 7 {
                            self.set(l, s, r)?;
                        }
                    }
                    2 | 3 => {
                        let (reg, l) = self.modrm()?;
                        let a = self.get(Loc::Reg(reg), s)?;
                        let b = self.get(l, s)?;
                        let r = self.alu(alu, a, b, s);
                        if alu != 7 {
                            self.set(Loc::Reg(reg), s, r)?;
                        }
                    }
                    _ => {
                        let b = self.imm(s)?;
                        let a = self.get(Loc::Reg(EAX), s)?;
                        let r = self.alu(alu, a, b, s);
                        if alu != 7 {
                            self.set(Loc::Reg(EAX), s, r)?;
                        }
                    }
                }
            }
            0x0f => return self.step_0f(sz, start),
            0x40..=0x47 => {
                let i = (op & 7) as usize;
                let v = self.get(Loc::Reg(i), sz)?;
                let cf = self.cf;
                let r = self.alu(0, v, 1, sz);
                self.cf = cf;
                self.set(Loc::Reg(i), sz, r)?;
            }
            0x48..=0x4f => {
                let i = (op & 7) as usize;
                let v = self.get(Loc::Reg(i), sz)?;
                let cf = self.cf;
                let r = self.alu(5, v, 1, sz);
                self.cf = cf;
                self.set(Loc::Reg(i), sz, r)?;
            }
            0x50..=0x57 => {
                let v = self.r[(op & 7) as usize];
                self.push(v)?;
            }
            0x58..=0x5f => {
                let v = self.pop()?;
                self.r[(op & 7) as usize] = v;
            }
            0x68 => {
                let v = self.fetch32()?;
                self.push(v)?;
            }
            0x6a => {
                let v = self.fetch8()? as i8 as i32 as u32;
                self.push(v)?;
            }
            0x69 | 0x6b => {
                let (reg, l) = self.modrm()?;
                let a = self.get(l, sz)?;
                let b = if op == 0x6b { self.fetch8()? as i8 as i32 as u32 } else { self.imm(sz)? };
                let r = self.imul(a, b, sz);
                self.set(Loc::Reg(reg), sz, r)?;
            }
            0x70..=0x7f => {
                let d = self.fetch8()? as i8 as i32 as u32;
                if self.cond(op & 15) {
                    self.eip = self.eip.wrapping_add(d);
                }
            }
            0x80 | 0x81 | 0x83 => {
                let s = if op == 0x80 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                let b = if op == 0x83 { self.fetch8()? as i8 as i32 as u32 } else { self.imm(s)? };
                let a = self.get(l, s)?;
                let r = self.alu(reg as u8, a, b, s);
                if reg != 7 {
                    self.set(l, s, r)?;
                }
            }
            0x84 | 0x85 => {
                let s = if op == 0x84 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                let a = self.get(l, s)?;
                let b = self.get(Loc::Reg(reg), s)?;
                self.alu(4, a, b, s);
            }
            0x86 | 0x87 => {
                let s = if op == 0x86 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                let a = self.get(l, s)?;
                let b = self.get(Loc::Reg(reg), s)?;
                self.set(l, s, b)?;
                self.set(Loc::Reg(reg), s, a)?;
            }
            0x88..=0x8b => {
                let s = if op & 1 == 0 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                if op & 2 == 0 {
                    let v = self.get(Loc::Reg(reg), s)?;
                    self.set(l, s, v)?;
                } else {
                    let v = self.get(l, s)?;
                    self.set(Loc::Reg(reg), s, v)?;
                }
            }
            0x8d => {
                let (reg, l) = self.modrm()?;
                if let Loc::Mem(a) = l {
                    self.set(Loc::Reg(reg), sz, a)?;
                }
            }
            0x90 => {}
            0x98 => {
                if sz == 2 {
                    let v = self.r[EAX] as u8 as i8 as i16 as u16;
                    self.set(Loc::Reg(EAX), 2, v as u32)?;
                } else {
                    self.r[EAX] = self.r[EAX] as u16 as i16 as i32 as u32;
                }
            }
            0x99 => {
                self.r[EDX] = if self.r[EAX] & 0x8000_0000 != 0 { !0 } else { 0 };
            }
            0xa0..=0xa3 => {
                let s = if op & 1 == 0 { 1 } else { sz };
                let a = self.fetch32()?;
                if op < 0xa2 {
                    let v = self.get(Loc::Mem(a), s)?;
                    self.set(Loc::Reg(EAX), s, v)?;
                } else {
                    let v = self.get(Loc::Reg(EAX), s)?;
                    self.set(Loc::Mem(a), s, v)?;
                }
            }
            0xa4..=0xa7 | 0xaa..=0xaf => return self.string_op(op, sz, rep),
            0xa8 | 0xa9 => {
                let s = if op == 0xa8 { 1 } else { sz };
                let b = self.imm(s)?;
                let a = self.get(Loc::Reg(EAX), s)?;
                self.alu(4, a, b, s);
            }
            0xb0..=0xb7 => {
                let v = self.fetch8()? as u32;
                self.set(Loc::Reg((op & 7) as usize), 1, v)?;
            }
            0xb8..=0xbf => {
                let v = self.imm(sz)?;
                self.set(Loc::Reg((op & 7) as usize), sz, v)?;
            }
            0xc0 | 0xc1 | 0xd0..=0xd3 => {
                let s = if op & 1 == 0 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                let n = match op {
                    0xc0 | 0xc1 => self.fetch8()? as u32,
                    0xd0 | 0xd1 => 1,
                    _ => self.r[ECX] & 0xff,
                };
                let v = self.get(l, s)?;
                let r = self.shift(reg as u8, v, n, s);
                self.set(l, s, r)?;
            }
            0xc2 => {
                let n = self.fetch16()? as u32;
                self.eip = self.pop()?;
                self.r[ESP] = self.r[ESP].wrapping_add(n);
            }
            0xc3 => self.eip = self.pop()?,
            0xc6 | 0xc7 => {
                let s = if op == 0xc6 { 1 } else { sz };
                let (_, l) = self.modrm()?;
                let v = self.imm(s)?;
                self.set(l, s, v)?;
            }
            0xc9 => {
                self.r[ESP] = self.r[EBP];
                self.r[EBP] = self.pop()?;
            }
            0xe8 => {
                let d = self.fetch32()?;
                let ret = self.eip;
                self.push(ret)?;
                self.eip = self.eip.wrapping_add(d);
            }
            0xe9 => {
                let d = self.fetch32()?;
                self.eip = self.eip.wrapping_add(d);
            }
            0xeb => {
                let d = self.fetch8()? as i8 as i32 as u32;
                self.eip = self.eip.wrapping_add(d);
            }
            0xf5 => self.cf = !self.cf,
            0xf8 => self.cf = false,
            0xf9 => self.cf = true,
            0xfc => self.df = false,
            0xfd => self.df = true,
            0xf6 | 0xf7 => {
                let s = if op == 0xf6 { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                let v = self.get(l, s)?;
                match reg {
                    0 | 1 => {
                        let b = self.imm(s)?;
                        self.alu(4, v, b, s);
                    }
                    2 => self.set(l, s, !v)?,
                    3 => {
                        let r = self.alu(5, 0, v, s);
                        self.cf = v & Self::mask(s) != 0;
                        self.set(l, s, r)?;
                    }
                    4 | 5 => self.mul(reg == 5, v, s),
                    _ => self.div(reg == 7, v, s, start)?,
                }
            }
            0xfe | 0xff => {
                let s = if op == 0xfe { 1 } else { sz };
                let (reg, l) = self.modrm()?;
                match reg {
                    0 | 1 => {
                        let v = self.get(l, s)?;
                        let cf = self.cf;
                        let r = self.alu(if reg == 0 { 0 } else { 5 }, v, 1, s);
                        self.cf = cf;
                        self.set(l, s, r)?;
                    }
                    2 => {
                        let t = self.get(l, 4)?;
                        let ret = self.eip;
                        self.push(ret)?;
                        self.eip = t;
                    }
                    4 => self.eip = self.get(l, 4)?,
                    6 => {
                        let v = self.get(l, 4)?;
                        self.push(v)?;
                    }
                    _ => return Err(Fault::Unimplemented(start, op)),
                }
            }
            _ => return Err(Fault::Unimplemented(start, op)),
        }
        Ok(())
    }

    fn imul(&mut self, a: u32, b: u32, sz: u8) -> u32 {
        let (a, b) = match sz {
            2 => (a as u16 as i16 as i64, b as u16 as i16 as i64),
            _ => (a as i32 as i64, b as i32 as i64),
        };
        let p = a * b;
        let r = p as u32 & Self::mask(sz);
        let fits = match sz {
            2 => p == p as i16 as i64,
            _ => p == p as i32 as i64,
        };
        self.cf = !fits;
        self.of = !fits;
        r
    }
    fn mul(&mut self, signed: bool, v: u32, sz: u8) {
        match sz {
            1 => {
                let a = self.r[EAX] & 0xff;
                let p = if signed { (a as u8 as i8 as i32 * v as u8 as i8 as i32) as u32 } else { a * (v & 0xff) };
                self.r[EAX] = (self.r[EAX] & !0xffff) | (p & 0xffff);
                self.cf = p & 0xff00 != 0;
            }
            2 => {
                let a = self.r[EAX] & 0xffff;
                let p = if signed { (a as u16 as i16 as i32 * v as u16 as i16 as i32) as u32 } else { a * (v & 0xffff) };
                self.r[EAX] = (self.r[EAX] & !0xffff) | (p & 0xffff);
                self.r[EDX] = (self.r[EDX] & !0xffff) | (p >> 16);
                self.cf = p >> 16 != 0;
            }
            _ => {
                let p = if signed {
                    (self.r[EAX] as i32 as i64 * v as i32 as i64) as u64
                } else {
                    self.r[EAX] as u64 * v as u64
                };
                self.r[EAX] = p as u32;
                self.r[EDX] = (p >> 32) as u32;
                self.cf = self.r[EDX] != 0;
            }
        }
        self.of = self.cf;
    }
    fn div(&mut self, signed: bool, v: u32, sz: u8, at: u32) -> Result<(), Fault> {
        match sz {
            1 => {
                let a = self.r[EAX] & 0xffff;
                let d = v & 0xff;
                if d == 0 {
                    return Err(Fault::DivideError(at));
                }
                let (q, r) = if signed {
                    let (a, d) = (a as u16 as i16 as i32, d as u8 as i8 as i32);
                    ((a / d) as u32, (a % d) as u32)
                } else {
                    (a / d, a % d)
                };
                self.r[EAX] = (self.r[EAX] & !0xffff) | (q & 0xff) | ((r & 0xff) << 8);
            }
            2 => {
                let a = (self.r[EDX] & 0xffff) << 16 | (self.r[EAX] & 0xffff);
                let d = v & 0xffff;
                if d == 0 {
                    return Err(Fault::DivideError(at));
                }
                let (q, r) = if signed {
                    let (a, d) = (a as i32, d as u16 as i16 as i32);
                    ((a / d) as u32, (a % d) as u32)
                } else {
                    (a / d, a % d)
                };
                self.r[EAX] = (self.r[EAX] & !0xffff) | (q & 0xffff);
                self.r[EDX] = (self.r[EDX] & !0xffff) | (r & 0xffff);
            }
            _ => {
                let a = (self.r[EDX] as u64) << 32 | self.r[EAX] as u64;
                if v == 0 {
                    return Err(Fault::DivideError(at));
                }
                let (q, r) = if signed {
                    let (a, d) = (a as i64, v as i32 as i64);
                    ((a / d) as u32, (a % d) as u32)
                } else {
                    ((a / v as u64) as u32, (a % v as u64) as u32)
                };
                self.r[EAX] = q;
                self.r[EDX] = r;
            }
        }
        Ok(())
    }

    fn string_op(&mut self, op: u8, sz: u8, rep: u8) -> Result<(), Fault> {
        let s = if op & 1 == 0 { 1 } else { sz };
        let step = if self.df { (s as u32).wrapping_neg() } else { s as u32 };
        loop {
            if rep != 0 && self.r[ECX] == 0 {
                break;
            }
            match op {
                0xa4 | 0xa5 => {
                    let v = self.get(Loc::Mem(self.r[ESI]), s)?;
                    self.set(Loc::Mem(self.r[EDI]), s, v)?;
                    self.r[ESI] = self.r[ESI].wrapping_add(step);
                    self.r[EDI] = self.r[EDI].wrapping_add(step);
                }
                0xa6 | 0xa7 => {
                    let a = self.get(Loc::Mem(self.r[ESI]), s)?;
                    let b = self.get(Loc::Mem(self.r[EDI]), s)?;
                    self.alu(7, a, b, s);
                    self.r[ESI] = self.r[ESI].wrapping_add(step);
                    self.r[EDI] = self.r[EDI].wrapping_add(step);
                }
                0xaa | 0xab => {
                    let v = self.get(Loc::Reg(EAX), s)?;
                    self.set(Loc::Mem(self.r[EDI]), s, v)?;
                    self.r[EDI] = self.r[EDI].wrapping_add(step);
                }
                0xac | 0xad => {
                    let v = self.get(Loc::Mem(self.r[ESI]), s)?;
                    self.set(Loc::Reg(EAX), s, v)?;
                    self.r[ESI] = self.r[ESI].wrapping_add(step);
                }
                _ => {
                    let a = self.get(Loc::Reg(EAX), s)?;
                    let b = self.get(Loc::Mem(self.r[EDI]), s)?;
                    self.alu(7, a, b, s);
                    self.r[EDI] = self.r[EDI].wrapping_add(step);
                }
            }
            if rep == 0 {
                break;
            }
            self.r[ECX] = self.r[ECX].wrapping_sub(1);
            let cmp = matches!(op, 0xa6 | 0xa7 | 0xae | 0xaf);
            if cmp && ((rep == 0xf3 && !self.zf) || (rep == 0xf2 && self.zf)) {
                break;
            }
        }
        Ok(())
    }

    fn step_0f(&mut self, sz: u8, start: u32) -> Result<(), Fault> {
        let op = self.fetch8()?;
        match op {
            0x80..=0x8f => {
                let d = self.fetch32()?;
                if self.cond(op & 15) {
                    self.eip = self.eip.wrapping_add(d);
                }
            }
            0x90..=0x9f => {
                let (_, l) = self.modrm()?;
                let v = self.cond(op & 15) as u32;
                self.set(l, 1, v)?;
            }
            0xa3 => {
                let (reg, l) = self.modrm()?;
                let bit = self.r[reg];
                let v = match l {
                    Loc::Reg(_) => self.get(l, 4)? >> (bit & 31),
                    Loc::Mem(a) => {
                        let a = a.wrapping_add(((bit as i32) >> 3) as u32);
                        (self.mem.r8(a)? as u32) >> (bit & 7)
                    }
                };
                self.cf = v & 1 != 0;
            }
            0xa4 | 0xa5 | 0xac | 0xad => {
                let (reg, l) = self.modrm()?;
                let n = if op & 1 == 0 { self.fetch8()? as u32 } else { self.r[ECX] & 0xff } & 31;
                let dst = self.get(l, sz)?;
                let src = self.get(Loc::Reg(reg), sz)?;
                if n != 0 {
                    let bits = sz as u32 * 8;
                    let r = if op <= 0xa5 {
                        self.cf = (dst >> (bits - n)) & 1 != 0;
                        ((dst << n) | (src >> (bits - n))) & Self::mask(sz)
                    } else {
                        self.cf = (dst >> (n - 1)) & 1 != 0;
                        ((dst >> n) | (src << (bits - n))) & Self::mask(sz)
                    };
                    self.szf(r, sz);
                    self.set(l, sz, r)?;
                }
            }
            0xaf => {
                let (reg, l) = self.modrm()?;
                let a = self.get(Loc::Reg(reg), sz)?;
                let b = self.get(l, sz)?;
                let r = self.imul(a, b, sz);
                self.set(Loc::Reg(reg), sz, r)?;
            }
            0xb6 | 0xb7 | 0xbe | 0xbf => {
                let (reg, l) = self.modrm()?;
                let s = if op & 1 == 0 { 1 } else { 2 };
                let v = self.get(l, s)?;
                let v = match (op, s) {
                    (0xbe, _) => v as u8 as i8 as i32 as u32,
                    (0xbf, _) => v as u16 as i16 as i32 as u32,
                    _ => v,
                };
                self.set(Loc::Reg(reg), sz, v)?;
            }
            _ => return Err(Fault::Unimplemented(start, op)),
        }
        Ok(())
    }
}
