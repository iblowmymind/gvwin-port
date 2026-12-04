//! BitBlt as implemented by GVWMAIN.EXE (docs/gvwmain-re.md "BitBlt").
//!
//! The argument record lives on the evaluation stack while the core runs (GVWMAIN keeps it at
//! gs:0..0x1b) and is rewritten after every scan line, so an interrupted BitBlt restarts at the
//! next line.  Record words: 0-1 dst.word, 2 dst.bit, 3 dstBpl, 4-5 src.word, 6 src.bit,
//! 7 srcBpl / GrayParm, 8 width, 9 height (lines left), 10 flags, 11..13 scratch.
//!
//! The core (GVWMAIN 0x1cddf) works on 32-bit host dwords, i.e. pairs of Mesa words starting at
//! an even word address with the lower-addressed word in the low half.  This port keeps that
//! structure because several GVWin-specific flag bits only act on the edge dwords:
//!
//! * 0x8000 backward, 0x1000 gray, 0x0800 source complement, 0x0600 destination function
//! * 0x4000 / 0x2000: source / destination is in "display format": the words hold a plain
//!   MSB-first byte stream (a Windows DIB row), i.e. each word is byte-swapped
//! * 0x00c0: constant source (all ones before complementing)
//! * 0x0020 / 0x0010: checkerboard masks (0xaaaaaaaa, inverted when bit 0x0001 is set) XORed
//!   into source-one / source-zero pixels; bit 0x0001 toggles after every line.  They act on
//!   the first and last dword of a line, and on every dword of gray blits and of forward
//!   memory-to-display blits.

use crate::consts::*;
use crate::machine::{Machine, R};

const F_BACKWARD: u16 = 0x8000;
const F_SRC_DISPLAY: u16 = 0x4000;
const F_DST_DISPLAY: u16 = 0x2000;
const F_GRAY: u16 = 0x1000;
const F_COMPLEMENT: u16 = 0x0800;
const F_CONSTANT: u16 = 0x00c0;

/// Host dword (rol 16 / byte swap) to pixel order: the leftmost pixel in bit 31.
#[inline]
fn conv(v: u32, display: bool) -> u32 {
    if display {
        v.swap_bytes()
    } else {
        v.rotate_left(16)
    }
}
#[inline]
fn shld(a: u32, b: u32, c: u32) -> u32 {
    if c == 0 {
        a
    } else {
        (a << c) | (b >> (32 - c))
    }
}
#[inline]
fn shrd(a: u32, b: u32, c: u32) -> u32 {
    if c == 0 {
        a
    } else {
        (a >> c) | (b << (32 - c))
    }
}

struct Blt {
    func: u16,
    cm: u32,
    d4: u32,
    d8: u32,
}

impl Blt {
    /// First / last dword routines (GVWMAIN 0x1e081 / 0x1e0f3 tables).
    fn edge(&self, d: u32, s: u32, m: u32) -> u32 {
        match self.func {
            0 => {
                let t = s & m;
                let r = (d & !m) | t;
                r ^ ((t & self.d4) | (!t & self.d8 & m))
            }
            1 => {
                let e = s | !m;
                (d & e) ^ (!e & self.d4)
            }
            2 => {
                let e = s & m;
                (d | e) ^ (e & self.d4)
            }
            _ => {
                let e = s & m;
                d ^ e ^ (e & self.d4)
            }
        }
    }
    /// Middle dwords; `dither` selects the variants that apply the checkerboard masks.
    fn middle(&self, d: u32, s: u32, dither: bool) -> u32 {
        if !dither {
            return match self.func {
                0 => s,
                1 => d & s,
                2 => d | s,
                _ => d ^ s,
            };
        }
        match self.func {
            0 => s ^ (s & self.d4) ^ (!s & self.d8),
            1 => (d & s) ^ (!s & self.d4),
            2 => (d | s) ^ (s & self.d4),
            _ => d ^ s ^ (s & self.d4),
        }
    }
}

impl Machine {
    fn bb_long(&self, i: usize) -> u32 {
        self.stack[i] as u32 | ((self.stack[i + 1] as u32) << 16)
    }
    fn bb_set_long(&mut self, i: usize, v: u32) {
        self.stack[i] = v as u16;
        self.stack[i + 1] = (v >> 16) as u16;
    }
    fn ld32(&mut self, a: u32) -> R<u32> {
        let lo = self.rd(a)? as u32;
        let hi = self.rd(a.wrapping_add(1))? as u32;
        Ok(lo | (hi << 16))
    }
    fn st32(&mut self, a: u32, v: u32) -> R<()> {
        self.wr(a, v as u16)?;
        self.wr(a.wrapping_add(1), (v >> 16) as u16)
    }
    fn rmw32(&mut self, a: u32, f: impl FnOnce(u32) -> u32) -> R<()> {
        let d = self.ld32(a)?;
        self.st32(a, f(d))
    }
    /// GVWMAIN checks every page of a line's range before touching it, so a fault leaves the
    /// line unmodified.
    fn bb_probe(&mut self, first: u32, last: u32, write: bool) -> R<()> {
        let end = last.wrapping_add(1);
        let mut a = first;
        loop {
            let v = self.rd(a)?;
            if write {
                self.wr(a, v)?;
            }
            let next = (a & !0xff).wrapping_add(0x100);
            if next <= a || next > end {
                break;
            }
            a = next;
        }
        if (end & !0xff) != (a & !0xff) {
            let v = self.rd(end)?;
            if write {
                self.wr(end, v)?;
            }
        }
        Ok(())
    }

    /// ESC 0x2b BITBLT: one word (MDS pointer to the record) or 14 (restart).
    pub(crate) fn op_bitblt(&mut self) -> R<()> {
        if self.sp == 1 {
            self.bb_fetch_record()?;
            self.stack[10] &= 0x9e00;
        } else if self.sp != 14 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        self.bitblt_core()
    }

    /// COLORBLT (ESC 0xc0) on a monochrome display (GVWMAIN 0x1b51a).
    pub(crate) fn op_colorblt_mono(&mut self) -> R<()> {
        if self.sp == 1 {
            self.bb_fetch_record()?;
            self.stack[13] = self.stack[9];
            for (w, b) in [(0usize, 2usize), (4, 6)] {
                let bit = self.stack[b];
                let word = self.bb_long(w).wrapping_add((bit >> 4) as u32);
                self.bb_set_long(w, word);
                self.stack[b] = bit & 0xF;
            }
            self.stack[10] &= 0xfe00;
            if self.stack[10] & F_BACKWARD != 0 {
                self.stack[3] = self.stack[3].wrapping_neg();
                self.stack[7] = self.stack[7].wrapping_neg();
            }
        } else if self.sp != 14 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        self.bitblt_core()
    }

    /// COLORBLT on a byte-per-pixel display (GVWMAIN 0x1c08e). Display-format operands are
    /// 8-bit pixmaps whose "bit" fields count pixels: mono -> byte expands with the colours in
    /// words 11/12 (background / foreground, low bytes), byte -> mono reduces (non-zero = 1),
    /// byte -> byte is a BitBlt with every bit count multiplied by 8.
    pub(crate) fn op_colorblt_byte(&mut self) -> R<()> {
        if self.sp == 1 {
            self.bb_fetch_record()?;
            self.stack[13] = self.stack[9];
            self.stack[10] &= 0xfe00;
            let f = self.stack[10];
            if f & F_BACKWARD != 0 {
                self.stack[3] = self.stack[3].wrapping_neg();
                self.stack[7] = self.stack[7].wrapping_neg();
            }
            if f & !F_BACKWARD >= 0x6000 {
                for i in [2usize, 6, 3, 8] {
                    self.stack[i] = self.stack[i].wrapping_shl(3);
                }
                if f & F_GRAY == 0 {
                    self.stack[7] = self.stack[7].wrapping_shl(3);
                }
            }
        } else if self.sp != 14 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        let f = self.stack[10];
        if f & F_DST_DISPLAY == 0 {
            self.bb_normalise(0, 2);
            if f & F_SRC_DISPLAY != 0 {
                self.blt_byte_to_mono()?;
                self.sp = 0;
                Ok(())
            } else {
                self.bb_normalise(4, 6);
                self.bitblt_core()
            }
        } else {
            self.bb_normalise(4, 6);
            if f & F_SRC_DISPLAY == 0 {
                self.blt_mono_to_byte()?;
                self.sp = 0;
                Ok(())
            } else {
                self.bb_normalise(0, 2);
                self.bitblt_core()
            }
        }
    }

    /// word += bit >> 4, bit &= 15 (unsigned, as GVWMAIN's movzx/sar).
    fn bb_normalise(&mut self, w: usize, b: usize) {
        let bit = self.stack[b];
        let word = self.bb_long(w).wrapping_add((bit >> 4) as u32);
        self.bb_set_long(w, word);
        self.stack[b] = bit & 0xF;
    }

    fn rd_byte(&mut self, byte_addr: u32) -> R<u8> {
        let w = self.rd(byte_addr >> 1)?;
        Ok(if byte_addr & 1 == 0 { w as u8 } else { (w >> 8) as u8 })
    }
    fn wr_byte(&mut self, byte_addr: u32, v: u8) -> R<()> {
        let a = byte_addr >> 1;
        let w = self.rd(a)?;
        let n = if byte_addr & 1 == 0 { (w & 0xff00) | v as u16 } else { (w & 0x00ff) | ((v as u16) << 8) };
        self.wr(a, n)
    }

    /// Mono (normal format) source onto an 8-bit pixmap (GVWMAIN 0x1c27a).
    fn blt_mono_to_byte(&mut self) -> R<()> {
        let width = self.stack[8] as i32;
        if width == 0 || self.stack[9] == 0 {
            return Ok(());
        }
        let w = width - 1;
        let flags = self.stack[10];
        let gray = flags & F_GRAY != 0;
        let func = (flags >> 9) & 3;
        let cm: u32 = if flags & F_COMPLEMENT != 0 { !0 } else { 0 };
        let bg = self.stack[11] as u8;
        let fg = self.stack[12] as u8;
        let mut table = [0u32; 256];
        let mut hm = 0usize;
        let mut gy = 0usize;
        if gray {
            let parm = self.stack[7];
            hm = (parm & 0xff) as usize;
            gy = (parm >> 8) as usize;
            let base = self.bb_long(4).wrapping_sub(gy as u32);
            for (i, slot) in table.iter_mut().enumerate().take(hm + 1) {
                let pw = self.rd(base.wrapping_add(i as u32))? as u32;
                *slot = ((pw << 16) | pw) ^ cm;
            }
        }
        loop {
            let pix = self.stack[2] as u32;
            let boff = pix & 1;
            let d = self.bb_long(0).wrapping_add(pix >> 1);
            let mut s = self.bb_long(4);
            let mut sbit = self.stack[6] as u32;
            if !gray && s & 1 != 0 {
                s = s.wrapping_sub(1);
                sbit += 16;
            }
            self.bb_probe(d, d.wrapping_add((boff + w as u32) >> 1), true)?;
            if !gray {
                let sl = s.wrapping_add((((sbit as i32 + w) >> 4) & !1) as u32);
                self.bb_probe(s, sl, false)?;
            }
            let mut b = d.wrapping_mul(2).wrapping_add(boff);
            let mut esi = 0x8000_0000u32 >> (sbit & 31);
            let mut ebp = if gray { table[gy] } else { self.ld32(s)?.rotate_left(16) ^ cm };
            for _ in 0..=w {
                let on = ebp & esi != 0;
                match func {
                    0 => self.wr_byte(b, if on { fg } else { bg })?,
                    1 => {
                        if !on {
                            self.wr_byte(b, 0)?
                        }
                    }
                    2 => {
                        if on {
                            self.wr_byte(b, fg)?
                        }
                    }
                    _ => {
                        if on {
                            let v = self.rd_byte(b)?;
                            self.wr_byte(b, v ^ fg)?
                        }
                    }
                }
                b = b.wrapping_add(1);
                esi = esi.rotate_right(1);
                if !gray && esi == 0x8000_0000 {
                    s = s.wrapping_add(2);
                    ebp = self.ld32(s)?.rotate_left(16) ^ cm;
                }
            }
            // next line (GVWMAIN 0x1c7c3)
            let h = self.stack[9].wrapping_sub(1);
            if h == 0 {
                return Ok(());
            }
            self.stack[9] = h;
            let e = boff as i32 + self.stack[3] as i16 as i32;
            self.bb_set_long(0, d.wrapping_add((e >> 1) as u32));
            self.stack[2] = (e & 1) as u16;
            if !gray {
                let mut s0 = self.bb_long(4);
                let mut sb = self.stack[6] as u32;
                if s0 & 1 != 0 {
                    s0 = s0.wrapping_sub(1);
                    sb += 16;
                }
                let e = sb as i32 + self.stack[7] as i16 as i32;
                self.bb_set_long(4, s0.wrapping_add(((e >> 4) & !1) as u32));
                self.stack[6] = (e & 31) as u16;
            } else {
                gy += 1;
                let mut sw = self.bb_long(4).wrapping_add(1);
                if gy > hm {
                    sw = sw.wrapping_sub(gy as u32);
                    gy = 0;
                }
                self.bb_set_long(4, sw);
                self.stack[7] = (self.stack[7] & 0xff) | ((gy as u16) << 8);
            }
        }
    }

    /// 8-bit pixmap source onto a mono (normal format) bitmap (GVWMAIN 0x1c89e): a source
    /// pixel is 1 when non-zero; the complement flag is ignored.
    fn blt_byte_to_mono(&mut self) -> R<()> {
        let width = self.stack[8] as i32;
        if width == 0 || self.stack[9] == 0 {
            return Ok(());
        }
        let w = width - 1;
        let func = (self.stack[10] >> 9) & 3;
        loop {
            let mut d = self.bb_long(0);
            let mut dbit = self.stack[2] as u32;
            if d & 1 != 0 {
                d = d.wrapping_sub(1);
                dbit += 16;
            }
            let pix = self.stack[6] as u32;
            let boff = pix & 1;
            let s = self.bb_long(4).wrapping_add(pix >> 1);
            let dl = d.wrapping_add((((dbit as i32 + w) >> 4) & !1) as u32);
            self.bb_probe(d, dl, true)?;
            self.bb_probe(s, s.wrapping_add((boff + w as u32) >> 1), false)?;
            let mut ebx = d;
            let mut ebp = self.ld32(ebx)?.rotate_left(16);
            let mut src = s.wrapping_mul(2).wrapping_add(boff);
            let mut esi = 0x8000_0000u32 >> (dbit & 31);
            for _ in 0..=w {
                let on = self.rd_byte(src)? != 0;
                match func {
                    0 => {
                        if on {
                            ebp |= esi
                        } else {
                            ebp &= !esi
                        }
                    }
                    1 => {
                        if !on {
                            ebp &= !esi
                        }
                    }
                    2 => {
                        if on {
                            ebp |= esi
                        }
                    }
                    _ => {
                        if on {
                            ebp ^= esi
                        }
                    }
                }
                src = src.wrapping_add(1);
                esi = esi.rotate_right(1);
                if esi == 0x8000_0000 {
                    self.st32(ebx, ebp.rotate_right(16))?;
                    ebx = ebx.wrapping_add(2);
                    ebp = self.ld32(ebx)?.rotate_left(16);
                }
            }
            self.st32(ebx, ebp.rotate_right(16))?;
            let h = self.stack[9].wrapping_sub(1);
            if h == 0 {
                return Ok(());
            }
            self.stack[9] = h;
            let e = dbit as i32 + self.stack[3] as i16 as i32;
            self.bb_set_long(0, d.wrapping_add(((e >> 4) & !1) as u32));
            self.stack[2] = (e & 31) as u16;
            let e = boff as i32 + self.stack[7] as i16 as i32;
            self.bb_set_long(4, s.wrapping_add((e >> 1) as u32));
            self.stack[6] = (e & 1) as u16;
        }
    }

    /// ESC 0xc2 BITBLTX: the record has been pushed onto the stack; GVWMAIN (0x1b4fb) runs the
    /// core on it without looking at the stack depth.
    pub(crate) fn op_bitbltx(&mut self) -> R<()> {
        self.bitblt_core()
    }

    fn bb_fetch_record(&mut self) -> R<()> {
        let p = self.stack[0];
        let mut rec = [0u16; 14];
        for (i, w) in rec.iter_mut().enumerate() {
            *w = self.rd_mds(p.wrapping_add(i as u16))?;
        }
        self.stack[..14].copy_from_slice(&rec);
        self.sp = 14;
        // a fault restarts the instruction with the record on the stack
        self.saved_sp = 14;
        Ok(())
    }

    /// The BitBlt core (GVWMAIN 0x1cddf).  Empties the stack when done.
    fn bitblt_core(&mut self) -> R<()> {
        let width = self.stack[8] as i32;
        let height = self.stack[9] as u32;
        if width == 0 || height == 0 {
            self.sp = 0;
            return Ok(());
        }
        let w = width - 1;
        let flags = self.stack[10];
        let gray = flags & (F_GRAY | F_CONSTANT) != 0;
        let sd = flags & F_SRC_DISPLAY != 0;
        let dd = flags & F_DST_DISPLAY != 0;
        let backward = flags & F_BACKWARD != 0;
        let mut b = Blt {
            func: (flags >> 9) & 3,
            cm: if flags & F_COMPLEMENT != 0 { !0 } else { 0 },
            d4: 0,
            d8: 0,
        };
        let checker = if flags & 1 != 0 { 0x5555_5555 } else { 0xaaaa_aaaa };
        if flags & 0x20 != 0 {
            b.d4 = checker;
        }
        if flags & 0x10 != 0 {
            b.d8 = checker;
        }

        // gray / constant source: pattern table (one dword per brick line, in dst format)
        let mut table = [0u32; 256];
        let mut gray_last = 0usize;
        let mut gy = 0usize;
        if gray {
            if flags & F_CONSTANT != 0 {
                table[0] = !0 ^ b.cm;
            } else {
                let parm = self.stack[7];
                gray_last = (parm & 0xff) as usize;
                let hi = (parm >> 8) as u32;
                let base = self.bb_long(4).wrapping_sub(hi & 0xf);
                for (i, slot) in table.iter_mut().enumerate().take(gray_last + 1) {
                    let pw = self.rd(base.wrapping_add(i as u32))? as u32;
                    let mut v = (pw << 16) | pw;
                    if dd {
                        v = v.rotate_left(8);
                        if hi & 0x10 != 0 {
                            if self.display_type == 2 {
                                // mov al,ah / rol 16 / mov al,ah: the word's low byte
                                v = (pw & 0xff) * 0x0101_0101;
                            } else if v != 0 {
                                v = !0;
                            }
                        }
                    }
                    *slot = v ^ b.cm;
                }
                gy = (hi & 0xf) as usize;
            }
        }

        loop {
            // destination geometry for this line
            let mut d0 = self.bb_long(0);
            let mut dbit = self.stack[2] as u32;
            if d0 & 1 != 0 {
                d0 = d0.wrapping_sub(1);
                dbit += 16;
            }
            let e = (dbit as i32) + w;
            let dlast = (e & 31) as u32;
            let dl = d0.wrapping_add(((e >> 4) & !1) as u32);
            let (mut mfirst, mlast) = if dd {
                ((!0u32 >> (dbit & 31)).swap_bytes(), (((0x8000_0000u32 as i32) >> dlast) as u32).swap_bytes())
            } else {
                ((!0u32 >> (dbit & 31)).rotate_left(16), (((0x8000_0000u32 as i32) >> dlast) as u32).rotate_left(16))
            };
            let n = (dl.wrapping_sub(d0) / 2) as usize + 1;
            if n == 1 {
                mfirst &= mlast;
            }
            self.bb_probe(d0, dl, true)?;

            if gray {
                let cl = ((self.stack[6] as u32).wrapping_sub(dbit)) & 31;
                let pat = table[gy].rotate_left(cl);
                self.rmw32(d0, |d| b.edge(d, pat, mfirst))?;
                if n > 1 {
                    for k in 1..n - 1 {
                        self.rmw32(d0.wrapping_add(2 * k as u32), |d| b.middle(d, pat, true))?;
                    }
                    self.rmw32(dl, |d| b.edge(d, pat, mlast))?;
                }
            } else {
                let mut s0 = self.bb_long(4);
                let mut sbit = self.stack[6] as u32;
                if s0 & 1 != 0 {
                    s0 = s0.wrapping_sub(1);
                    sbit += 16;
                }
                let es = (sbit as i32) + w;
                let slast = (es & 31) as u32;
                let sl = s0.wrapping_add(((es >> 4) & !1) as u32);
                self.bb_probe(s0, sl, false)?;
                if !backward || n == 1 {
                    self.bb_line_forward(&b, d0, dbit, dlast, s0, sbit, slast, n, w, mfirst, mlast, sd, dd)?;
                } else {
                    self.bb_line_backward(&b, d0, dbit, dl, dlast, sl, sbit, slast, n, mfirst, mlast, sd, dd)?;
                }
            }

            // next line (GVWMAIN 0x1df69): the record is updated for a restart
            let h = self.stack[9].wrapping_sub(1);
            if h == 0 {
                break;
            }
            self.stack[9] = h;
            let e = dbit as i32 + self.stack[3] as i16 as i32;
            self.bb_set_long(0, d0.wrapping_add(((e >> 4) & !1) as u32));
            self.stack[2] = (e & 31) as u16;
            self.stack[10] ^= 1;
            if flags & 0x20 != 0 {
                b.d4 = !b.d4;
            }
            if flags & 0x10 != 0 {
                b.d8 = !b.d8;
            }
            if !gray {
                let mut s0 = self.bb_long(4);
                let mut sbit = self.stack[6] as u32;
                if s0 & 1 != 0 {
                    s0 = s0.wrapping_sub(1);
                    sbit += 16;
                }
                let e = sbit as i32 + self.stack[7] as i16 as i32;
                self.bb_set_long(4, s0.wrapping_add(((e >> 4) & !1) as u32));
                self.stack[6] = (e & 31) as u16;
            } else if flags & F_CONSTANT == 0 {
                gy += 1;
                let mut sw = self.bb_long(4).wrapping_add(1);
                if gy > gray_last {
                    sw = sw.wrapping_sub(gy as u32);
                    gy = 0;
                }
                self.bb_set_long(4, sw);
                self.stack[7] = (self.stack[7] & 0xff) | ((gy as u16) << 8);
            }
        }
        self.sp = 0;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn bb_line_forward(
        &mut self,
        b: &Blt,
        d0: u32,
        dbit: u32,
        dlast: u32,
        s0: u32,
        sbit: u32,
        slast: u32,
        n: usize,
        w: i32,
        mfirst: u32,
        mlast: u32,
        sd: bool,
        dd: bool,
    ) -> R<()> {
        let mut edx = s0;
        let mut ebp = conv(self.ld32(edx)?, sd);
        let ecx = sbit as i32 - dbit as i32;
        let cl = (ecx as u32) & 31;
        let mut esi;
        if ecx > 0 && !(n == 1 && (slast as i32) >= w) {
            edx = edx.wrapping_add(2);
            esi = conv(self.ld32(edx)?, sd);
        } else {
            esi = ebp;
        }
        ebp = conv(shld(ebp, esi, cl) ^ b.cm, dd);
        self.rmw32(d0, |d| b.edge(d, ebp, mfirst))?;
        if n == 1 {
            return Ok(());
        }
        let mut ebx = d0.wrapping_add(2);
        edx = edx.wrapping_add(2);
        let dither = dd && !sd;
        for _ in 0..n - 2 {
            let s = if cl == 0 {
                let raw = self.ld32(edx)?;
                if sd == dd {
                    raw
                } else {
                    conv(conv(raw, sd), dd)
                }
            } else {
                let p = esi;
                esi = conv(self.ld32(edx)?, sd);
                conv(shld(p, esi, cl), dd)
            } ^ b.cm;
            self.rmw32(ebx, |d| b.middle(d, s, dither))?;
            ebx = ebx.wrapping_add(2);
            edx = edx.wrapping_add(2);
        }
        // last dword (GVWMAIN 0x1de0a)
        let v = if slast > dlast {
            shld(esi, esi, cl)
        } else if cl == 0 {
            conv(self.ld32(edx)?, sd)
        } else {
            let nx = conv(self.ld32(edx)?, sd);
            shld(esi, nx, cl)
        };
        let v = conv(v ^ b.cm, dd);
        self.rmw32(ebx, |d| b.edge(d, v, mlast))
    }

    #[allow(clippy::too_many_arguments)]
    fn bb_line_backward(
        &mut self,
        b: &Blt,
        d0: u32,
        dbit: u32,
        dl: u32,
        dlast: u32,
        sl: u32,
        sbit: u32,
        slast: u32,
        n: usize,
        mfirst: u32,
        mlast: u32,
        sd: bool,
        dd: bool,
    ) -> R<()> {
        let mut edx = sl;
        let mut ebp = conv(self.ld32(edx)?, sd);
        let ecx = dlast as i32 - slast as i32;
        let cl = (ecx as u32) & 31;
        let mut esi;
        if ecx > 0 {
            edx = edx.wrapping_sub(2);
            esi = conv(self.ld32(edx)?, sd);
        } else {
            esi = ebp;
        }
        ebp = conv(shrd(ebp, esi, cl) ^ b.cm, dd);
        self.rmw32(dl, |d| b.edge(d, ebp, mlast))?;
        let mut ebx = dl;
        // middle dwords: GVWMAIN's backward loops assume the source has the dst's format
        for _ in 0..n - 2 {
            ebx = ebx.wrapping_sub(2);
            edx = edx.wrapping_sub(2);
            let s = if cl == 0 {
                self.ld32(edx)?
            } else {
                let p = esi;
                esi = conv(self.ld32(edx)?, dd);
                conv(shrd(p, esi, cl), dd)
            } ^ b.cm;
            self.rmw32(ebx, |d| b.middle(d, s, false))?;
        }
        // first dword (GVWMAIN 0x1deba)
        let v = if (sbit as i32) < dbit as i32 {
            shrd(esi, esi, cl)
        } else {
            edx = edx.wrapping_sub(2);
            if cl == 0 {
                conv(self.ld32(edx)?, sd)
            } else {
                let nx = conv(self.ld32(edx)?, sd);
                shrd(esi, nx, cl)
            }
        };
        let v = conv(v ^ b.cm, dd);
        self.rmw32(d0, |d| b.edge(d, v, mfirst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::Memory;

    const DST: u32 = 0x10000;
    const SRC: u32 = 0x14000;

    fn machine() -> Machine {
        Machine::new(Memory::new(2048, 65536, 0, 8))
    }
    fn get(m: &Machine, base: u32, bit: i64, disp: bool) -> bool {
        let a = base as i64 * 16 + bit;
        let w = m.mem.peek((a >> 4) as u32).unwrap();
        let w = if disp { w.swap_bytes() } else { w };
        (w >> (15 - (a & 15))) & 1 != 0
    }
    fn put(m: &mut Machine, base: u32, bit: i64, disp: bool, v: bool) {
        let a = base as i64 * 16 + bit;
        let addr = (a >> 4) as u32;
        let mut w = m.mem.peek(addr).unwrap();
        if disp {
            w = w.swap_bytes();
        }
        let mask = 1u16 << (15 - (a & 15));
        w = if v { w | mask } else { w & !mask };
        if disp {
            w = w.swap_bytes();
        }
        m.mem.poke(addr, w);
    }
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }
    }

    /// Pixel-level reference for non-overlapping blits without the checkerboard bits.
    #[allow(clippy::too_many_arguments)]
    fn reference(m: &mut Machine, dbit: u16, dbpl: i16, sbit: u16, sbpl: u16, wd: u16, ht: u16, flags: u16) {
        let gray = flags & F_GRAY != 0;
        let (sd, dd) = (flags & F_SRC_DISPLAY != 0, flags & F_DST_DISPLAY != 0);
        let comp = flags & F_COMPLEMENT != 0;
        let func = (flags >> 9) & 3;
        let src_snapshot: Vec<u16> = (0..0x2000).map(|i| m.mem.peek(SRC + i).unwrap()).collect();
        let pix_src = |line: i64, x: i64| -> bool {
            if gray {
                let parm = sbpl;
                let hm = (parm & 0xff) as i64;
                let y0 = ((parm >> 8) & 0xf) as i64;
                let j = (y0 + line) % (hm + 1);
                let wv = src_snapshot[(0x100 - y0 + j) as usize];
                let b = (sbit as i64 + x) & 15;
                (wv >> (15 - b)) & 1 != 0
            } else {
                let a = 0x100 * 16 + sbit as i64 + line * sbpl as i16 as i64 + x;
                let wv = src_snapshot[(a >> 4) as usize];
                let wv = if sd { wv.swap_bytes() } else { wv };
                (wv >> (15 - (a & 15))) & 1 != 0
            }
        };
        for line in 0..ht as i64 {
            for x in 0..wd as i64 {
                let s = pix_src(line, x) != comp;
                let bit = dbit as i64 + line * dbpl as i64 + x;
                let d = get(m, DST + 0x100, bit, dd);
                let r = match func {
                    0 => s,
                    1 => d & s,
                    2 => d | s,
                    _ => d ^ s,
                };
                put(m, DST + 0x100, bit, dd, r);
            }
        }
    }

    #[test]
    fn bitblt_matches_reference() {
        let mut rng = Lcg(12345);
        for iter in 0..3000 {
            let mut a = machine();
            for i in 0..0x2000 {
                let v = rng.next() as u16;
                a.mem.poke(DST + i, v);
                a.mem.poke(SRC + i, rng.next() as u16);
            }
            let gray = iter % 5 == 0;
            let wd = (rng.next() % 200) as u16 + 1;
            let ht = (rng.next() % 6) as u16 + 1;
            let dbit = (rng.next() % 16) as u16;
            let sbit = (rng.next() % 16) as u16;
            let dbpl = 256 + (rng.next() % 64) as i16 * 16;
            let mut flags = ((rng.next() % 4) as u16) << 9;
            if rng.next() % 2 == 0 {
                flags |= F_COMPLEMENT;
            }
            if !gray {
                if rng.next() % 2 == 0 {
                    flags |= F_SRC_DISPLAY;
                }
                if rng.next() % 2 == 0 {
                    flags |= F_DST_DISPLAY;
                }
            }
            let sbpl = if gray {
                flags |= F_GRAY;
                let hm = (rng.next() % 4) as u16;
                let y0 = (rng.next() % (hm as u32 + 1)) as u16;
                hm | (y0 << 8)
            } else {
                256 + (rng.next() % 64) as u16 * 16
            };
            // backward only where the formats agree (GVWMAIN's backward loops assume that)
            if !gray && rng.next() % 3 == 0 && (flags & F_SRC_DISPLAY != 0) == (flags & F_DST_DISPLAY != 0) {
                flags |= F_BACKWARD;
            }
            let mut b = Machine::new(Memory::new(2048, 65536, 0, 8));
            for i in 0..0x2000 {
                b.mem.poke(DST + i, a.mem.peek(DST + i).unwrap());
                b.mem.poke(SRC + i, a.mem.peek(SRC + i).unwrap());
            }
            reference(&mut b, dbit, dbpl, sbit, sbpl, wd, ht, flags);
            let srcw = SRC + 0x100;
            let rec = [
                (DST + 0x100) as u16,
                ((DST + 0x100) >> 16) as u16,
                dbit,
                dbpl as u16,
                srcw as u16,
                (srcw >> 16) as u16,
                sbit,
                sbpl,
                wd,
                ht,
                flags,
            ];
            a.stack[..11].copy_from_slice(&rec);
            a.sp = 11;
            a.op_bitbltx().unwrap();
            for i in 0..0x2000 {
                assert_eq!(
                    a.mem.peek(DST + i),
                    b.mem.peek(DST + i),
                    "iter {iter} word {i:#x} flags {flags:#x} wd {wd} ht {ht} dbit {dbit} sbit {sbit}"
                );
            }
        }
    }
}
