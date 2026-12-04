//! BITBLT (ESC 0x2b) and BITBLTX (ESC 0xc2) with GVWMAIN.EXE's conventions
//! (docs/gvwmain-re.md "BITBLT / BITBLTX"): the 14-word argument record lives on the
//! evaluation stack while the instruction runs and holds the restart state.
//!
//! Record words: 0-1 dst.word, 2 dst.bit, 3 dstBpl, 4-5 src.word, 6 src.bit, 7 srcBpl/GrayParm,
//! 8 width, 9 height (remaining lines), 10 flags, 11..13 extra.

use crate::consts::*;
use crate::machine::{Machine, R};

const F_BACKWARD: u16 = 0x8000;
const F_GRAY: u16 = 0x1000;
const F_SRC_COMPLEMENT: u16 = 0x0800;

impl Machine {
    fn bb_word(&self, i: usize) -> u16 {
        self.stack[i]
    }
    fn bb_long(&self, i: usize) -> u32 {
        self.stack[i] as u32 | ((self.stack[i + 1] as u32) << 16)
    }
    fn bb_set_long(&mut self, i: usize, v: u32) {
        self.stack[i] = v as u16;
        self.stack[i + 1] = (v >> 16) as u16;
    }

    pub(crate) fn bitblt(&mut self, extended: bool) -> R<()> {
        if self.sp == 1 {
            let p = self.stack[0];
            let mut rec = [0u16; 14];
            for (i, w) in rec.iter_mut().enumerate() {
                *w = self.rd_mds(p.wrapping_add(i as u16))?;
            }
            self.stack = rec;
            self.sp = 14;
            if extended {
                for (w, b) in [(0usize, 2usize), (4, 6)] {
                    let bit = self.stack[b] as u32;
                    let word = self.bb_long(w).wrapping_add(bit >> 4);
                    self.bb_set_long(w, word);
                    self.stack[b] = (bit & 0xF) as u16;
                }
                self.stack[13] = self.stack[9];
                self.stack[10] &= 0xfe00;
                if self.stack[10] & F_BACKWARD != 0 {
                    self.stack[3] = self.stack[3].wrapping_neg();
                    self.stack[7] = self.stack[7].wrapping_neg();
                }
            } else {
                self.stack[10] &= 0x9e00;
            }
            // the saved stack depth for a restart is the full record
            self.saved_sp = 14;
        } else if self.sp != 14 {
            return Err(self.trap0(S_STACK_ERROR));
        }

        let width = self.bb_word(8) as usize;
        let flags = self.bb_word(10);
        let dst_bpl = self.bb_word(3) as i16 as i64;
        let src_bpl = self.bb_word(7) as i16 as i64;
        let gray = flags & F_GRAY != 0;
        let complement = flags & F_SRC_COMPLEMENT != 0;
        let dst_func = (flags >> 9) & 3;
        let mut line: Vec<bool> = Vec::with_capacity(width);

        while width > 0 && self.bb_word(9) > 0 {
            let dst_word = self.bb_long(0);
            let dst_bit = self.bb_word(2) as u64;
            // fetch the source line completely before writing (overlap-safe)
            line.clear();
            if gray {
                let parm = self.bb_word(7);
                let src_word = self.bb_long(4);
                let start_bit = self.bb_word(6) as usize & 15;
                let pattern = self.rd(src_word)?;
                for x in 0..width {
                    let b = (start_bit + x) & 15;
                    line.push((pattern >> (15 - b)) & 1 != 0);
                }
                let _ = parm;
            } else {
                let src_word = self.bb_long(4);
                let src_bit = self.bb_word(6) as u64;
                let mut cur_addr = u32::MAX;
                let mut cur = 0u16;
                for x in 0..width as u64 {
                    let bit = src_bit + x;
                    let a = src_word.wrapping_add((bit >> 4) as u32);
                    if a != cur_addr {
                        cur = self.rd(a)?;
                        cur_addr = a;
                    }
                    line.push((cur >> (15 - (bit & 15))) & 1 != 0);
                }
            }
            // write the destination line
            let mut x = 0usize;
            while x < width {
                let bit = dst_bit + x as u64;
                let a = dst_word.wrapping_add((bit >> 4) as u32);
                let first = (bit & 15) as usize;
                let n = (16 - first).min(width - x);
                let mut mask = 0u16;
                let mut src = 0u16;
                for k in 0..n {
                    let pos = 15 - (first + k);
                    mask |= 1 << pos;
                    let s = line[x + k] != complement;
                    if s {
                        src |= 1 << pos;
                    }
                }
                let d = self.rd(a)?;
                let r = match dst_func {
                    0 => src,
                    1 => d & src,
                    2 => d | src,
                    _ => d ^ src,
                };
                self.wr(a, (d & !mask) | (r & mask))?;
                x += n;
            }
            // advance to the next line, recording progress for a restart
            let nd = (dst_word as i64) * 16 + dst_bit as i64 + dst_bpl;
            self.bb_set_long(0, (nd >> 4) as u32);
            self.stack[2] = (nd & 15) as u16;
            if gray {
                let parm = self.bb_word(7);
                let lines = (parm & 0xFF) as u32;
                let mut y = ((parm >> 8) & 0xF) as u32 + 1;
                let mut sw = self.bb_long(4).wrapping_add(1);
                if y > lines {
                    sw = sw.wrapping_sub(y);
                    y = 0;
                }
                self.bb_set_long(4, sw);
                self.stack[7] = (parm & 0x00FF) | ((y as u16) << 8);
            } else {
                let ns = (self.bb_long(4) as i64) * 16 + self.bb_word(6) as i64 + src_bpl;
                self.bb_set_long(4, (ns >> 4) as u32);
                self.stack[6] = (ns & 15) as u16;
            }
            self.stack[9] -= 1;
        }
        self.sp = 0;
        Ok(())
    }
}
