//! The x87 FPU the filters' inline floating-point code runs on (they were compiled for a
//! coprocessor, with no emulator library). Values are kept as f64; 80-bit memory operands are
//! converted on load and store.
use crate::cpu::Fault;
use crate::mem::Mem;

const C0: u16 = 0x100;
const C1: u16 = 0x200;
const C2: u16 = 0x400;
const C3: u16 = 0x4000;

fn scale2(mut v: f64, mut n: i64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    n = n.clamp(-4096, 4096);
    while n > 0 {
        let step = n.min(1023);
        v *= f64::from_bits(((step + 1023) as u64) << 52);
        n -= step;
    }
    while n < 0 {
        let step = (-n).min(1022);
        v *= f64::from_bits(((1023 - step) as u64) << 52);
        n += step;
    }
    v
}

#[derive(Clone)]
pub struct Fpu {
    regs: [f64; 8],
    /// physical register empty
    empty: [bool; 8],
    top: usize,
    /// condition codes and exception flags (TOP is merged in when read)
    sw: u16,
    pub cw: u16,
}

impl Default for Fpu {
    fn default() -> Self {
        Fpu { regs: [0.0; 8], empty: [true; 8], top: 0, sw: 0, cw: 0x37f }
    }
}

fn f80_to_f64(b: &[u8]) -> f64 {
    let mant = u64::from_le_bytes(b[0..8].try_into().unwrap());
    let se = u16::from_le_bytes([b[8], b[9]]);
    let neg = se & 0x8000 != 0;
    let exp = (se & 0x7fff) as i32;
    let v = if exp == 0 && mant == 0 {
        0.0
    } else if exp == 0x7fff {
        if mant << 1 == 0 { f64::INFINITY } else { f64::NAN }
    } else {
        scale2(mant as f64, (exp - 16383 - 63) as i64)
    };
    if neg {
        -v
    } else {
        v
    }
}

fn f64_to_f80(v: f64) -> [u8; 10] {
    let mut out = [0u8; 10];
    let neg = v.is_sign_negative();
    let (mant, exp): (u64, u16) = if v == 0.0 {
        (0, 0)
    } else if v.is_infinite() {
        (1 << 63, 0x7fff)
    } else if v.is_nan() {
        (0xc000_0000_0000_0000, 0x7fff)
    } else {
        let bits = v.abs().to_bits();
        let e = ((bits >> 52) & 0x7ff) as i32;
        let f = bits & ((1 << 52) - 1);
        if e == 0 {
            // subnormal double: normalise
            let lz = f.leading_zeros() as i32 - 11;
            let m = f << (lz + 11);
            (m, (1 - 1023 - lz + 16383) as u16)
        } else {
            ((1 << 63) | (f << 11), (e - 1023 + 16383) as u16)
        }
    };
    out[0..8].copy_from_slice(&mant.to_le_bytes());
    let se = exp | if neg { 0x8000 } else { 0 };
    out[8..10].copy_from_slice(&se.to_le_bytes());
    out
}

impl Fpu {
    pub fn sw(&self) -> u16 {
        (self.sw & !0x3800) | ((self.top as u16) << 11)
    }
    fn phys(&self, i: usize) -> usize {
        (self.top + i) & 7
    }
    pub fn st(&self, i: usize) -> f64 {
        self.regs[self.phys(i)]
    }
    fn set_st(&mut self, i: usize, v: f64) {
        let p = self.phys(i);
        self.regs[p] = v;
        self.empty[p] = false;
    }
    pub fn push(&mut self, v: f64) {
        self.top = (self.top + 7) & 7;
        self.regs[self.top] = v;
        self.empty[self.top] = false;
    }
    pub fn pop(&mut self) -> f64 {
        let v = self.regs[self.top];
        self.empty[self.top] = true;
        self.top = (self.top + 1) & 7;
        v
    }

    fn round(&self, v: f64) -> f64 {
        match (self.cw >> 10) & 3 {
            0 => {
                let r = v.round();
                // round half to even
                if (v - v.trunc()).abs() == 0.5 && r % 2.0 != 0.0 {
                    r - v.signum()
                } else {
                    r
                }
            }
            1 => v.floor(),
            2 => v.ceil(),
            _ => v.trunc(),
        }
    }

    fn compare(&mut self, a: f64, b: f64) {
        self.sw &= !(C0 | C2 | C3);
        if a.is_nan() || b.is_nan() {
            self.sw |= C0 | C2 | C3;
        } else if a < b {
            self.sw |= C0;
        } else if a == b {
            self.sw |= C3;
        }
    }

    fn arith(&mut self, op: u8, a: f64, b: f64) -> f64 {
        match op {
            0 => a + b,
            1 => a * b,
            4 => a - b,
            5 => b - a,
            6 => a / b,
            _ => b / a,
        }
    }

    fn to_int(&self, v: f64, bits: u32) -> i64 {
        let r = self.round(v);
        let (lo, hi) = (-scale2(1.0, bits as i64 - 1), scale2(1.0, bits as i64 - 1));
        if r.is_nan() || r < lo || r >= hi {
            i64::MIN >> (64 - bits)
        } else {
            r as i64
        }
    }

    /// Register forms (mod = 3). Returns AX for FNSTSW AX.
    pub fn reg_op(&mut self, op: u8, m: u8) -> Result<Option<u16>, Fault> {
        let i = (m & 7) as usize;
        let r = (m >> 3) & 7;
        match op {
            0xd8 => {
                let (a, b) = (self.st(0), self.st(i));
                match r {
                    2 => self.compare(a, b),
                    3 => {
                        self.compare(a, b);
                        self.pop();
                    }
                    _ => {
                        let v = self.arith(r, a, b);
                        self.set_st(0, v);
                    }
                }
            }
            0xd9 => match m {
                0xc0..=0xc7 => {
                    let v = self.st(i);
                    self.push(v);
                }
                0xc8..=0xcf => {
                    let (a, b) = (self.st(0), self.st(i));
                    self.set_st(0, b);
                    self.set_st(i, a);
                }
                0xd0 => {}
                0xe0 => {
                    let v = -self.st(0);
                    self.set_st(0, v);
                }
                0xe1 => {
                    let v = self.st(0).abs();
                    self.set_st(0, v);
                }
                0xe4 => {
                    let v = self.st(0);
                    self.compare(v, 0.0);
                }
                0xe5 => {
                    let v = self.st(0);
                    self.sw &= !(C0 | C1 | C2 | C3);
                    if v.is_sign_negative() {
                        self.sw |= C1;
                    }
                    self.sw |= if self.empty[self.top] {
                        C3 | C0
                    } else if v.is_nan() {
                        C0
                    } else if v.is_infinite() {
                        C2 | C0
                    } else if v == 0.0 {
                        C3
                    } else if v.is_subnormal() {
                        C3 | C2
                    } else {
                        C2
                    };
                }
                0xe8 => self.push(1.0),
                0xe9 => self.push(std::f64::consts::LOG2_10),
                0xea => self.push(std::f64::consts::LOG2_E),
                0xeb => self.push(std::f64::consts::PI),
                0xec => self.push(std::f64::consts::LOG10_2),
                0xed => self.push(std::f64::consts::LN_2),
                0xee => self.push(0.0),
                0xf0 => {
                    let v = self.st(0).exp2() - 1.0;
                    self.set_st(0, v);
                }
                0xf1 => {
                    let (x, y) = (self.st(0), self.st(1));
                    self.pop();
                    self.set_st(0, y * x.log2());
                }
                0xf2 => {
                    let v = self.st(0).tan();
                    self.set_st(0, v);
                    self.push(1.0);
                    self.sw &= !C2;
                }
                0xf3 => {
                    let (x, y) = (self.st(0), self.st(1));
                    self.pop();
                    self.set_st(0, y.atan2(x));
                }
                0xf4 => {
                    let v = self.st(0);
                    let (e, m) = if v == 0.0 { (f64::NEG_INFINITY, v) } else {
                        let e = v.abs().log2().floor();
                        (e, scale2(v, -(e as i64)))
                    };
                    self.set_st(0, e);
                    self.push(m);
                }
                0xf5 | 0xf8 => {
                    let (a, b) = (self.st(0), self.st(1));
                    let q = if m == 0xf8 { (a / b).trunc() } else { (a / b).round() };
                    self.set_st(0, a - q * b);
                    self.sw &= !(C0 | C1 | C2 | C3);
                    let q = q.abs() as u64;
                    if q & 1 != 0 {
                        self.sw |= C1;
                    }
                    if q & 2 != 0 {
                        self.sw |= C3;
                    }
                    if q & 4 != 0 {
                        self.sw |= C0;
                    }
                }
                0xf6 => self.top = (self.top + 7) & 7,
                0xf7 => self.top = (self.top + 1) & 7,
                0xf9 => {
                    let (x, y) = (self.st(0), self.st(1));
                    self.pop();
                    self.set_st(0, y * x.ln_1p() / std::f64::consts::LN_2);
                }
                0xfa => {
                    let v = self.st(0).sqrt();
                    self.set_st(0, v);
                }
                0xfb => {
                    let v = self.st(0);
                    self.set_st(0, v.sin());
                    self.push(v.cos());
                    self.sw &= !C2;
                }
                0xfc => {
                    let v = self.round(self.st(0));
                    self.set_st(0, v);
                }
                0xfd => {
                    let scale = self.st(1).trunc();
                    let v = if scale.is_nan() {
                        f64::NAN
                    } else {
                        scale2(self.st(0), scale.clamp(i32::MIN as f64, i32::MAX as f64) as i64)
                    };
                    self.set_st(0, v);
                }
                0xfe => {
                    let v = self.st(0).sin();
                    self.set_st(0, v);
                    self.sw &= !C2;
                }
                0xff => {
                    let v = self.st(0).cos();
                    self.set_st(0, v);
                    self.sw &= !C2;
                }
                _ => return Err(Fault::Invalid(0, 0, vec![op, m])),
            },
            0xda => {
                if m == 0xe9 {
                    let (a, b) = (self.st(0), self.st(1));
                    self.compare(a, b);
                    self.pop();
                    self.pop();
                } else {
                    return Err(Fault::Invalid(0, 0, vec![op, m]));
                }
            }
            0xdb => match m {
                0xe0 | 0xe1 | 0xe4 => {}
                0xe2 => self.sw &= !0x80ff,
                0xe3 => *self = Fpu::default(),
                _ => return Err(Fault::Invalid(0, 0, vec![op, m])),
            },
            0xdc | 0xde => {
                let (a, b) = (self.st(i), self.st(0));
                match r {
                    2 | 3 => {
                        self.compare(b, a);
                        if r == 3 || op == 0xde {
                            self.pop();
                        }
                    }
                    _ => {
                        // destination st(i): add, mul, subr (st0 - st(i)), sub (st(i) - st0), divr, div
                        let v = match r {
                            0 => a + b,
                            1 => a * b,
                            4 => b - a,
                            5 => a - b,
                            6 => b / a,
                            _ => a / b,
                        };
                        self.set_st(i, v);
                        if op == 0xde {
                            self.pop();
                        }
                    }
                }
                if op == 0xde && m == 0xd9 {
                    // fcompp already popped once above
                    self.pop();
                }
            }
            0xdd => match r {
                0 => self.empty[self.phys(i)] = true,
                2 => {
                    let v = self.st(0);
                    self.set_st(i, v);
                }
                3 => {
                    let v = self.st(0);
                    self.set_st(i, v);
                    self.pop();
                }
                4 | 5 => {
                    let (a, b) = (self.st(0), self.st(i));
                    self.compare(a, b);
                    if r == 5 {
                        self.pop();
                    }
                }
                _ => return Err(Fault::Invalid(0, 0, vec![op, m])),
            },
            0xdf => {
                if m == 0xe0 {
                    return Ok(Some(self.sw()));
                }
                return Err(Fault::Invalid(0, 0, vec![op, m]));
            }
            _ => return Err(Fault::Invalid(0, 0, vec![op, m])),
        }
        Ok(None)
    }

    fn store_env(&self, a: u32, mem: &mut Mem) {
        mem.ww(a, self.cw);
        mem.ww(a + 2, self.sw());
        let mut tag = 0u16;
        for p in 0..8 {
            if self.empty[p] {
                tag |= 3 << (2 * p);
            }
        }
        mem.ww(a + 4, tag);
        for k in 3..7 {
            mem.ww(a + 2 * k, 0);
        }
    }

    fn load_env(&mut self, a: u32, mem: &Mem) {
        self.cw = mem.rw(a);
        let sw = mem.rw(a + 2);
        self.sw = sw & !0x3800;
        self.top = ((sw >> 11) & 7) as usize;
        let tag = mem.rw(a + 4);
        for p in 0..8 {
            self.empty[p] = (tag >> (2 * p)) & 3 == 3;
        }
    }

    /// Memory forms: `r` is the modrm reg field.
    pub fn mem_op(&mut self, op: u8, r: u8, a: u32, mem: &mut Mem) -> Result<(), Fault> {
        match op {
            0xd8 | 0xda | 0xdc | 0xde => {
                let v = match op {
                    0xd8 => f32::from_bits(mem.rd(a)) as f64,
                    0xdc => f64::from_bits(mem.rq(a)),
                    0xda => mem.rd(a) as i32 as f64,
                    _ => mem.rw(a) as i16 as f64,
                };
                let s = self.st(0);
                match r {
                    2 => self.compare(s, v),
                    3 => {
                        self.compare(s, v);
                        self.pop();
                    }
                    _ => {
                        let x = self.arith(r, s, v);
                        self.set_st(0, x);
                    }
                }
            }
            0xd9 => match r {
                0 => {
                    let v = f32::from_bits(mem.rd(a)) as f64;
                    self.push(v);
                }
                2 | 3 => {
                    mem.wd(a, (self.st(0) as f32).to_bits());
                    if r == 3 {
                        self.pop();
                    }
                }
                4 => self.load_env(a, mem),
                5 => self.cw = mem.rw(a),
                6 => self.store_env(a, mem),
                7 => mem.ww(a, self.cw),
                _ => return Err(Fault::Invalid(0, 0, vec![op, r])),
            },
            0xdb => match r {
                0 => {
                    let v = mem.rd(a) as i32 as f64;
                    self.push(v);
                }
                2 | 3 => {
                    let v = self.to_int(self.st(0), 32);
                    mem.wd(a, v as u32);
                    if r == 3 {
                        self.pop();
                    }
                }
                5 => {
                    let b = mem.read_bytes(a, 10);
                    self.push(f80_to_f64(&b));
                }
                7 => {
                    let b = f64_to_f80(self.st(0));
                    mem.write_bytes(a, &b);
                    self.pop();
                }
                _ => return Err(Fault::Invalid(0, 0, vec![op, r])),
            },
            0xdd => match r {
                0 => {
                    let v = f64::from_bits(mem.rq(a));
                    self.push(v);
                }
                2 | 3 => {
                    mem.wq(a, self.st(0).to_bits());
                    if r == 3 {
                        self.pop();
                    }
                }
                4 => {
                    self.load_env(a, mem);
                    for i in 0..8 {
                        let b = mem.read_bytes(a + 14 + 10 * i as u32, 10);
                        let p = self.phys(i);
                        self.regs[p] = f80_to_f64(&b);
                    }
                }
                6 => {
                    self.store_env(a, mem);
                    for i in 0..8 {
                        let b = f64_to_f80(self.st(i));
                        mem.write_bytes(a + 14 + 10 * i as u32, &b);
                    }
                    *self = Fpu::default();
                }
                7 => mem.ww(a, self.sw()),
                _ => return Err(Fault::Invalid(0, 0, vec![op, r])),
            },
            0xdf => match r {
                0 => {
                    let v = mem.rw(a) as i16 as f64;
                    self.push(v);
                }
                2 | 3 => {
                    let v = self.to_int(self.st(0), 16);
                    mem.ww(a, v as u16);
                    if r == 3 {
                        self.pop();
                    }
                }
                4 => {
                    // packed BCD: 9 bytes of digit pairs, sign in byte 9
                    let b = mem.read_bytes(a, 10);
                    let mut v = 0f64;
                    for k in (0..9).rev() {
                        v = v * 100.0 + ((b[k] >> 4) * 10 + (b[k] & 15)) as f64;
                    }
                    self.push(if b[9] & 0x80 != 0 { -v } else { v });
                }
                5 => {
                    let v = mem.rq(a) as i64 as f64;
                    self.push(v);
                }
                6 => {
                    let v = self.round(self.st(0));
                    let mut n = v.abs() as u64;
                    let mut b = [0u8; 10];
                    for byte in b.iter_mut().take(9) {
                        let lo = (n % 10) as u8;
                        n /= 10;
                        let hi = (n % 10) as u8;
                        n /= 10;
                        *byte = hi << 4 | lo;
                    }
                    if v < 0.0 {
                        b[9] = 0x80;
                    }
                    mem.write_bytes(a, &b);
                    self.pop();
                }
                7 => {
                    let v = self.to_int(self.st(0), 64);
                    mem.wq(a, v as u64);
                    self.pop();
                }
                _ => return Err(Fault::Invalid(0, 0, vec![op, r])),
            },
            _ => return Err(Fault::Invalid(0, 0, vec![op, r])),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_roundtrip() {
        for v in [0.0, 1.0, -2.5, 3.141592653589793, 1e-300, 6.02e23] {
            assert_eq!(f80_to_f64(&f64_to_f80(v)), v);
        }
    }

    #[test]
    fn stack_and_compare() {
        let mut f = Fpu::default();
        f.push(2.0);
        f.push(3.0);
        // fsubp st(1), st: st1 = st1 - st0 -> 2 - 3 (DE E9)
        f.reg_op(0xde, 0xe9).unwrap();
        assert_eq!(f.st(0), -1.0);
        f.push(-1.0);
        // fcompp (DE D9)
        f.reg_op(0xde, 0xd9).unwrap();
        assert_eq!(f.sw() & C3, C3);
        assert_eq!((f.sw() >> 11) & 7, 0);
    }
}
