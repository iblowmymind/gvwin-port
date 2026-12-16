//! ESC/ESCL opcodes implemented by GVWMAIN.EXE (table at 0x29628), the BLT family, VMFIND and
//! floating point. Everything not listed traps through the ETT (software emulation in Pilot).
//! See docs/gvwmain-re.md for the reverse-engineered behaviour.

use crate::consts::*;
use crate::machine::{Ex, Machine, StopReason, XferType, R};

impl Machine {
    pub(crate) fn esc(&mut self, e: u8) -> R<()> {
        match e {
            0x02 => self.op_mw(),
            0x03 => self.op_mr(),
            0x04 => self.op_nc(),
            0x05 => self.op_bc(),
            0x06 => self.op_req(),
            0x07 => {
                // SM: vp LONG, rp LONG, flags
                self.need(5, 0)?;
                let mf = self.top(0);
                let rp = self.long_at(1);
                let vp = self.long_at(3);
                self.sp -= 5;
                if !self.mem.set_map(vp, rp, mf) {
                    return Err(Ex::Error(format!("SM: bad map vp={vp:#x} rp={rp:#x}")));
                }
                Ok(())
            }
            0x08 => {
                // SMF: vp LONG, newFlags -> flags, rp LONG
                self.need(3, 0)?;
                let nf = self.top(0);
                let vp = self.long_at(1);
                let (f, rp) = self.mem.get_map(vp);
                if f & MF_MASK != MF_VACANT {
                    self.mem.set_map(vp, rp, nf);
                }
                let s = self.sp;
                self.stack[s - 3] = f;
                self.stack[s - 2] = rp as u16;
                self.stack[s - 1] = (rp >> 16) as u16;
                Ok(())
            }
            0x09 => {
                // GMF: vp LONG -> flags, rp LONG
                self.need(2, 1)?;
                let vp = self.long_at(0);
                let (f, rp) = self.mem.get_map(vp);
                self.sp -= 2;
                self.push(f)?;
                self.push_long(rp)
            }
            0x0a => {
                // AF
                self.need(1, 0)?;
                let fsi = self.top(0);
                let f = self.alloc(fsi)?;
                self.stack[self.sp - 1] = f;
                Ok(())
            }
            0x0b => {
                // FF
                self.need(1, 0)?;
                let f = self.top(0);
                self.free(f)?;
                self.sp -= 1;
                Ok(())
            }
            0x0c => {
                // PI: works on the two words above TOS (recover, recover, pop, pop)
                if self.sp + 2 > STACK_LENGTH {
                    return Err(self.trap0(S_STACK_ERROR));
                }
                let port = self.stack[self.sp];
                let src = self.stack[self.sp + 1];
                self.wr_mds(port, 0)?;
                if src != 0 {
                    self.wr_mds(port.wrapping_add(2), src)?;
                }
                Ok(())
            }
            0x0d | 0x0e => {
                // PO / POR
                self.need(2, 0)?;
                let port = self.top(1);
                self.sp -= 2;
                let a = self.lf_addr(LO_PC);
                self.wr(a, self.pc)?;
                self.wr_mds(port, self.lf)?;
                let dst = self.rd_mds_long(port.wrapping_add(2))?;
                self.xfer(dst, port, XferType::Port, false)
            }
            0x0f => self.op_spp(),
            0x10 => {
                if self.wdc & 0xFF == 0xFF {
                    return Err(self.trap0(S_INTERRUPT_ERROR));
                }
                self.wdc = self.wdc.wrapping_add(1);
                Ok(())
            }
            0x11 => {
                if self.wdc.wrapping_sub(1) & 0xFF00 != 0 {
                    return Err(self.trap0(S_INTERRUPT_ERROR));
                }
                self.wdc -= 1;
                self.transferred = true;
                Ok(())
            }
            0x12 => self.bin2(|u, v| u ^ v),
            0x13 => self.dbin2(|u, v| u & v),
            0x14 => self.dbin2(|u, v| u | v),
            0x15 => self.dbin2(|u, v| u ^ v),
            0x16 => {
                // ROTATE
                self.need(2, 0)?;
                let n = self.top(0) as i16;
                let v = self.top(1);
                self.sp -= 1;
                let r = if n >= 0 { v.rotate_left((n & 15) as u32) } else { v.rotate_right(((-n) & 15) as u32) };
                self.stack[self.sp - 1] = r;
                Ok(())
            }
            0x17 => {
                // DSHIFT
                self.need(3, 0)?;
                let n = self.top(0) as i16 as i32;
                self.sp -= 1;
                let v = self.long_at(0);
                let r = if n >= 32 || n <= -32 { 0 } else if n >= 0 { v << n } else { v >> (-n) };
                self.set_long_at(0, r);
                Ok(())
            }
            0x18 => {
                // LINT
                self.need(1, 2)?;
                let v = self.top(0);
                self.push(if v & 0x8000 != 0 { 0xFFFF } else { 0 })
            }
            0x19 => {
                // JS
                self.need(1, 0)?;
                let p = self.top(0);
                self.sp -= 1;
                self.pc = p;
                self.transferred = true;
                Ok(())
            }
            0x1a => {
                // RCFS: desc = Pop, offset below
                self.need(2, 0)?;
                let desc = self.top(0);
                let off = self.top(1);
                let w = self.read_code(off.wrapping_add(desc >> 8))?;
                self.sp -= 1;
                self.stack[self.sp - 1] = read_field_esc(w, desc as u8);
                Ok(())
            }
            0x1b => {
                // RC alpha
                let al = self.code_byte()? as u16;
                self.need(1, 0)?;
                let off = self.top(0);
                let w = self.read_code(off.wrapping_add(al))?;
                self.stack[self.sp - 1] = w;
                Ok(())
            }
            0x1c => {
                // UDIV
                self.need(2, 0)?;
                let d = self.top(0);
                if d == 0 {
                    return Err(self.trap0(S_DIV_ZERO_TRAP));
                }
                let n = self.top(1);
                self.sp -= 1;
                self.stack[self.sp - 1] = n / d;
                self.stack[self.sp] = n % d;
                Ok(())
            }
            0x1d => {
                // LUDIV
                self.need(3, 0)?;
                let d = self.top(0) as u32;
                if d == 0 {
                    return Err(self.trap0(S_DIV_ZERO_TRAP));
                }
                let n = self.long_at(1);
                if (n >> 16) >= d {
                    return Err(self.trap0(S_DIV_CHECK_TRAP));
                }
                self.sp -= 2;
                self.stack[self.sp - 1] = (n / d) as u16;
                self.stack[self.sp] = (n % d) as u16;
                Ok(())
            }
            0x1e => {
                // ROB
                let al = self.code_byte()? as u16;
                self.need(1, 0)?;
                let p = self.top(0).wrapping_sub(al);
                let v = self.rd_mds(p)?;
                self.stack[self.sp - 1] = v;
                Ok(())
            }
            0x1f => {
                // WOB
                let al = self.code_byte()? as u16;
                self.need(2, 0)?;
                let p = self.top(0).wrapping_sub(al);
                let v = self.top(1);
                self.wr_mds(p, v)?;
                self.sp -= 2;
                Ok(())
            }
            0x20 => {
                // DSK
                let al = self.code_byte()? as u16;
                let st = self.lengthen(self.lf.wrapping_add(al));
                self.save_stack(st)
            }
            0x21 => self.op_xe(),
            0x22 => self.op_xf(),
            0x23 => {
                // LSK
                let al = self.code_byte()? as u16;
                let st = self.lengthen(self.lf.wrapping_add(al));
                self.load_stack(st)
            }
            0x24 => {
                // BNDCKL
                self.need(4, 0)?;
                if self.long_at(2) >= self.long_at(0) {
                    return Err(self.trap0(S_BOUNDS_TRAP));
                }
                self.sp -= 2;
                Ok(())
            }
            0x25 => {
                self.need(1, 0)?;
                if self.top(0) == 0 {
                    return Err(self.trap0(S_POINTER_TRAP));
                }
                Ok(())
            }
            0x26 => {
                self.need(2, 0)?;
                if self.long_at(0) == 0 {
                    return Err(self.trap0(S_POINTER_TRAP));
                }
                Ok(())
            }
            0x27 => self.op_bltlr(),
            0x28 => self.op_blel(),
            0x29 => self.op_blecl(),
            0x2a => self.op_cksum(),
            0x2b => self.op_bitblt(),
            0x2d => self.op_bytblt(false),
            0x2e => self.op_bytblt(true),
            0x2f => {
                self.need(0, 2)?;
                self.push(0x8002)?;
                self.push(0x8482)
            }
            0x30 => self.dbin2(|u, v| u.wrapping_mul(v)),
            0x31 => {
                // SDIV
                self.need(2, 0)?;
                let d = self.top(0) as i16;
                if d == 0 {
                    return Err(self.trap0(S_DIV_ZERO_TRAP));
                }
                let n = self.top(1) as i16;
                self.sp -= 1;
                self.stack[self.sp - 1] = n.wrapping_div(d) as u16;
                self.stack[self.sp] = n.wrapping_rem(d) as u16;
                Ok(())
            }
            0x32 | 0x33 => {
                // SDDIV / UDDIV
                self.need(4, 0)?;
                let d = self.long_at(0);
                if d == 0 {
                    return Err(self.trap0(S_DIV_ZERO_TRAP));
                }
                let n = self.long_at(2);
                let (q, r) = if e == 0x32 {
                    let (n, d) = (n as i32, d as i32);
                    (n.wrapping_div(d) as u32, n.wrapping_rem(d) as u32)
                } else {
                    (n / d, n % d)
                };
                self.sp -= 2;
                self.set_long_at(0, q);
                self.stack[self.sp] = r as u16;
                self.stack[self.sp + 1] = (r >> 16) as u16;
                Ok(())
            }
            0x40..=0x4f => self.fp_op(e),
            0x70 => {
                self.need(1, 0)?;
                self.psb = self.top(0);
                self.sp -= 1;
                Ok(())
            }
            0x71 => {
                self.need(1, 0)?;
                self.mds = (self.top(0) as u32) << 16;
                self.sp -= 1;
                Ok(())
            }
            0x72 => {
                self.need(1, 0)?;
                self.wp = self.top(0);
                self.sp -= 1;
                Ok(())
            }
            0x73 => {
                self.need(1, 0)?;
                self.wdc = self.top(0);
                self.sp -= 1;
                Ok(())
            }
            0x74 => {
                self.need(1, 0)?;
                self.ptc = self.top(0);
                self.sp -= 1;
                Ok(())
            }
            0x75 => {
                // WRIT: GVWMAIN ignores the value
                self.need(2, 0)?;
                self.sp -= 2;
                Ok(())
            }
            0x76 => {
                self.need(1, 0)?;
                self.xts = self.top(0);
                self.sp -= 1;
                Ok(())
            }
            0x77 => {
                self.need(1, 0)?;
                let mp = self.top(0);
                self.sp -= 1;
                self.mp = mp;
                if std::env::var_os("GVWIN_TRACE_MP").is_some() {
                    eprintln!("MP={} insn={} gfi={:#x} pc={:#x} cb={:#x}", mp, self.insns, self.gfi, self.saved_pc, self.cb);
                }
                if let Some(mut a) = self.agents.take() {
                    a.set_mp(mp);
                    self.agents = Some(a);
                }
                Ok(())
            }
            0x78 => self.push(self.psb),
            0x79 => self.push((self.mds >> 16) as u16),
            0x7a => self.push(self.wp),
            0x7b => self.push(self.wdc),
            0x7c => self.push(self.ptc),
            0x7d => {
                self.need(0, 2)?;
                let it = self.interval_timer();
                self.push_long(it)
            }
            0x7e => self.push(self.xts),
            0x81 => {
                self.need(1, 1)?;
                let arg = self.top(0);
                self.sp -= 1;
                let r = match self.agents.take() {
                    Some(mut a) => {
                        let r = a.esc81(self, arg);
                        self.agents = Some(a);
                        r
                    }
                    None => 0,
                };
                self.push_long(r)
            }
            0x82 => {
                self.need(1, 0)?;
                let arg = self.top(0);
                self.sp -= 1;
                if let Some(mut a) = self.agents.take() {
                    a.esc82(self, arg);
                    self.agents = Some(a);
                }
                Ok(())
            }
            0x87 => {
                self.need(1, 0)?;
                let v = self.top(0);
                self.stack[self.sp - 1] = v.rotate_left(8);
                Ok(())
            }
            0x89 => {
                // CALLAGENT
                self.need(1, 0)?;
                let idx = self.top(0);
                self.sp -= 1;
                let r = match self.agents.take() {
                    Some(mut a) => {
                        let r = a.call_agent(self, idx);
                        self.agents = Some(a);
                        r
                    }
                    None => Some(idx),
                };
                match r {
                    None => Ok(()),
                    Some(code) => Err(Ex::Stop(StopReason::Agent(code))),
                }
            }
            0x8a => {
                // MAPDISPLAY
                self.need(6, 0)?;
                let per_block = self.top(0) as u32;
                let total = self.top(1) as u32;
                let rp = self.long_at(2);
                let vp = self.long_at(4);
                self.sp -= 6;
                self.mem.map_display(vp, rp, total, per_block);
                Ok(())
            }
            0x8b => {
                // STOPEMULATOR: exit code = (LONG TOS == 0)
                let v = if self.sp >= 2 { self.long_at(0) } else { 1 };
                if std::env::var_os("GVWIN_TRACE_MP").is_some() {
                    eprintln!("STOPEMULATOR sp {} tos {:x?} @insn {}", self.sp, &self.stack[..self.sp], self.insns);
                }
                Err(Ex::Stop(StopReason::StopEmulator { reboot: v == 0 }))
            }
            0x8c => {
                // GVWin 2.3 IMECMD.DLL!ImeMoveConvertWin: position, conversion-area origin
                // and conversion-area extent, all packed as two 16-bit coordinates in a LONG.
                self.need(6, 0)?;
                let area_extent = self.pop_long()?;
                let area_origin = self.pop_long()?;
                let position = self.pop_long()?;
                let r = match self.agents.take() {
                    Some(mut a) => {
                        let r = a.esc8c(self, position, area_origin, area_extent);
                        self.agents = Some(a);
                        r
                    }
                    None => 0,
                };
                self.push(r)
            }
            0x8d => {
                if std::env::var_os("GVWIN_TRACE_MP").is_some() {
                    eprintln!("SUSPEND sp {} @insn {}", self.sp, self.insns);
                }
                // SUSPEND: GVWMAIN saves the machine (outload) and later resumes after it,
                // pushing the result word. The host decides; the engine stops here.
                self.need(0, 1)?;
                Err(Ex::Stop(StopReason::Suspend))
            }
            0xc0 => {
                // GVWMAIN patches the COLORBLT slot by display type (0x1b494)
                match self.display_type {
                    2 => self.op_colorblt_byte(),
                    // TODO: four-bit-plane display (0x1bb36)
                    _ => self.op_colorblt_mono(),
                }
            }
            0xc2 => self.op_bitbltx(),
            0xc5 => {
                // GVWin 2.3 flush of the host-side display copy. The port has no deferred
                // display copy: every repaint reads the current display memory, so there is
                // never batching state to flush. The instruction still has no operands or
                // results, exactly as in GVWMAIN 2.3.
                self.need(0, 0)?;
                Ok(())
            }
            0xc6 => {
                // GVWin 2.3 display flush mode: the low byte replaces the current mode and
                // the previous mode byte is returned. GVWMAIN also flushes for an invalid
                // mode; that is a no-op here for the same reason as ESC 0305.
                self.need(1, 0)?;
                let new_mode = self.top(0) as u8;
                let old_mode = self.display_flush_mode;
                self.display_flush_mode = new_mode;
                self.stack[self.sp - 1] = old_mode as u16;
                Ok(())
            }
            0xc7 => self.push(self.display_flush_mode as u16),
            _ => Err(self.esc_trap(e)),
        }
    }

    #[inline(always)]
    fn bin2(&mut self, f: impl Fn(u16, u16) -> u16) -> R<()> {
        self.need(2, 0)?;
        let v = self.top(0);
        let u = self.top(1);
        self.sp -= 1;
        self.stack[self.sp - 1] = f(u, v);
        Ok(())
    }
    #[inline(always)]
    fn dbin2(&mut self, f: impl Fn(u32, u32) -> u32) -> R<()> {
        self.need(4, 0)?;
        let v = self.long_at(0);
        let u = self.long_at(2);
        self.sp -= 2;
        self.set_long_at(0, f(u, v));
        Ok(())
    }

    fn check_empty(&mut self) -> R<()> {
        if self.sp != 0 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        Ok(())
    }

    // ------------------------------------------------------------- processes
    fn psb_word(&self, i: u32) -> u32 {
        PDA + self.psb as u32 + i
    }

    fn op_mw(&mut self) -> R<()> {
        self.need(5, 0)?;
        let t = self.top(0);
        let c = self.long_at(1);
        let m = self.long_at(3);
        self.sp -= 5;
        self.check_empty()?;
        self.cleanup_condition(c)?;
        let mut requeue = self.exit_monitor(m)?;
        let flags = self.rd(self.psb_word(1))?;
        let cond = self.rd(c)?;
        if flags & 1 == 0 || cond & 2 == 0 {
            if cond & 1 != 0 {
                self.wr(c, cond & !1)?;
            } else {
                let timeout = if t == 0 {
                    0
                } else {
                    let (s, carry) = t.overflowing_add(self.ptc);
                    s.wrapping_add(carry as u16)
                };
                self.wr(self.psb_word(3), timeout)?;
                self.wr(self.psb_word(1), flags | 2)?;
                let psb = self.psb;
                self.requeue_raw(PDA, c, psb)?;
                requeue = true;
            }
        }
        if requeue {
            self.reschedule(false)?;
            return Err(Ex::Abort);
        }
        Ok(())
    }

    fn op_mr(&mut self) -> R<()> {
        self.need(4, 0)?;
        let c = self.long_at(0);
        let m = self.long_at(2);
        if self.sp != 4 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        let mon = self.rd(m)?;
        if mon & 1 != 0 {
            self.sp = 0;
            self.enter_failed(m)?;
            return Err(Ex::Abort);
        }
        self.cleanup_condition(c)?;
        let f = self.rd(self.psb_word(1))? & 0xE007;
        self.wr(self.psb_word(1), f)?;
        if f & 1 != 0 && self.rd(c)? & 2 != 0 {
            return Err(self.trap0(S_PROCESS_TRAP));
        }
        self.sp = 0;
        self.wr(m, mon | 1)?;
        self.push(TRUE)
    }

    fn op_nc(&mut self) -> R<()> {
        self.need(2, 0)?;
        let c = self.long_at(0);
        self.sp -= 2;
        self.check_empty()?;
        self.cleanup_condition(c)?;
        if (self.rd(c)? >> 3) & 0x3FF != 0 {
            self.wake_head(c)?;
            self.reschedule(false)?;
            return Err(Ex::Abort);
        }
        Ok(())
    }

    fn op_bc(&mut self) -> R<()> {
        self.need(2, 0)?;
        let c = self.long_at(0);
        self.sp -= 2;
        self.check_empty()?;
        self.cleanup_condition(c)?;
        let mut requeue = false;
        while (self.rd(c)? >> 3) & 0x3FF != 0 {
            self.wake_head(c)?;
            requeue = true;
        }
        if requeue {
            self.reschedule(false)?;
            return Err(Ex::Abort);
        }
        Ok(())
    }

    fn op_req(&mut self) -> R<()> {
        self.need(5, 0)?;
        let psb = self.top(0);
        let dst = self.long_at(1);
        let src = self.long_at(3);
        self.sp -= 5;
        self.check_empty()?;
        self.requeue_raw(src, dst, psb)?;
        self.reschedule(false)?;
        Err(Ex::Abort)
    }

    fn op_spp(&mut self) -> R<()> {
        self.need(1, 0)?;
        let pri = self.top(0);
        self.sp -= 1;
        self.check_empty()?;
        let a = self.psb_word(0);
        let l = self.rd(a)?;
        self.wr(a, (l & 0x1FFF) | (pri << 13))?;
        let psb = self.psb;
        self.requeue_raw(PDA, PDA, psb)?;
        self.reschedule(false)?;
        Err(Ex::Abort)
    }

    fn op_xe(&mut self) -> R<()> {
        let al = self.code_byte()? as u16;
        if self.wdc == 0 {
            return Err(self.trap0(S_INTERRUPT_ERROR));
        }
        self.wdc -= 1;
        let a = self.lf_addr(LO_PC);
        self.wr(a, self.pc)?;
        let p = self.lf.wrapping_add(al);
        let src = self.rd_mds(p)?;
        let dst = self.rd_mds_long(p.wrapping_add(2))?;
        self.xfer(dst, src, XferType::Xfer, false)
    }

    fn op_xf(&mut self) -> R<()> {
        let al = self.code_byte()? as u16;
        let a = self.lf_addr(LO_PC);
        self.wr(a, self.pc)?;
        let p = self.lf.wrapping_add(al);
        let src = self.rd_mds(p)?;
        let dst = self.rd_mds_long(p.wrapping_add(2))?;
        self.xfer(dst, src, XferType::Xfer, true)
    }

    // ------------------------------------------------------------- block transfers
    /// BLT: [source, count, dest] (MDS); restartable (operands updated in place).
    pub(crate) fn blt(&mut self) -> R<()> {
        self.need(3, 0)?;
        loop {
            let s = self.sp;
            let count = self.stack[s - 2];
            if count == 0 {
                break;
            }
            let src = self.stack[s - 3];
            let dst = self.stack[s - 1];
            let w = self.rd_mds(src)?;
            self.wr_mds(dst, w)?;
            self.stack[s - 3] = src.wrapping_add(1);
            self.stack[s - 1] = dst.wrapping_add(1);
            self.stack[s - 2] = count - 1;
        }
        self.sp -= 3;
        Ok(())
    }

    /// BLTL: [source LONG, count, dest LONG]
    pub(crate) fn bltl(&mut self) -> R<()> {
        self.need(5, 0)?;
        loop {
            let s = self.sp;
            let count = self.stack[s - 3];
            if count == 0 {
                break;
            }
            let src = self.long_at(3);
            let dst = self.long_at(0);
            let w = self.rd(src)?;
            self.wr(dst, w)?;
            self.set_long_at(3, src.wrapping_add(1));
            self.set_long_at(0, dst.wrapping_add(1));
            self.stack[s - 3] = count - 1;
        }
        self.sp -= 5;
        Ok(())
    }

    /// BLTC: [codeOffset, count, dest]; BLTCL: [codeOffset, count, dest LONG]
    pub(crate) fn bltc(&mut self, long: bool) -> R<()> {
        let n = if long { 4 } else { 3 };
        self.need(n, 0)?;
        loop {
            let s = self.sp;
            let ci = s - n + 1; // count index
            let count = self.stack[ci];
            if count == 0 {
                break;
            }
            let off = self.stack[s - n];
            let w = self.read_code(off)?;
            if long {
                let dst = self.long_at(0);
                self.wr(dst, w)?;
                self.set_long_at(0, dst.wrapping_add(1));
            } else {
                let dst = self.stack[s - 1];
                self.wr_mds(dst, w)?;
                self.stack[s - 1] = dst.wrapping_add(1);
            }
            self.stack[s - n] = off.wrapping_add(1);
            self.stack[ci] = count - 1;
        }
        self.sp -= n;
        Ok(())
    }

    /// BLTLR: [source LONG, count, dest LONG], copied from the last word down.
    fn op_bltlr(&mut self) -> R<()> {
        self.need(5, 0)?;
        loop {
            let s = self.sp;
            let count = self.stack[s - 3];
            if count == 0 {
                break;
            }
            let i = (count - 1) as u32;
            let w = self.rd(self.long_at(3).wrapping_add(i))?;
            self.wr(self.long_at(0).wrapping_add(i), w)?;
            self.stack[s - 3] = count - 1;
        }
        self.sp -= 5;
        Ok(())
    }

    /// BLEL: [p1 LONG, count, p2 LONG] -> equal
    fn op_blel(&mut self) -> R<()> {
        self.need(5, 0)?;
        let mut equal = true;
        loop {
            let s = self.sp;
            let count = self.stack[s - 3];
            if count == 0 {
                break;
            }
            let p1 = self.long_at(3);
            let p2 = self.long_at(0);
            let a = self.rd(p1)?;
            let b = self.rd(p2)?;
            if a != b {
                equal = false;
                break;
            }
            self.set_long_at(3, p1.wrapping_add(1));
            self.set_long_at(0, p2.wrapping_add(1));
            self.stack[s - 3] = count - 1;
        }
        self.sp -= 5;
        self.push(equal as u16)
    }

    /// BLECL: [codeOffset, count, p LONG] -> equal
    fn op_blecl(&mut self) -> R<()> {
        self.need(4, 0)?;
        let mut equal = true;
        loop {
            let s = self.sp;
            let count = self.stack[s - 3];
            if count == 0 {
                break;
            }
            let off = self.stack[s - 4];
            let p = self.long_at(0);
            let a = self.read_code(off)?;
            let b = self.rd(p)?;
            if a != b {
                equal = false;
                break;
            }
            self.stack[s - 4] = off.wrapping_add(1);
            self.set_long_at(0, p.wrapping_add(1));
            self.stack[s - 3] = count - 1;
        }
        self.sp -= 4;
        self.push(equal as u16)
    }

    /// CKSUM: [sum, count, p LONG] -> sum
    fn op_cksum(&mut self) -> R<()> {
        self.need(4, 0)?;
        loop {
            let s = self.sp;
            let count = self.stack[s - 3];
            if count == 0 {
                break;
            }
            let p = self.long_at(0);
            let w = self.rd(p)?;
            let sum = self.stack[s - 4];
            let (t, c) = sum.overflowing_add(w);
            let t = t.wrapping_add(c as u16);
            self.stack[s - 4] = t.rotate_left(1);
            self.set_long_at(0, p.wrapping_add(1));
            self.stack[s - 3] = count - 1;
        }
        let mut sum = self.stack[self.sp - 4];
        if sum == 0xFFFF {
            sum = 0;
        }
        self.sp -= 4;
        self.push(sum)
    }

    /// BYTBLT(R): [dst LONG, dstOffset, count, src LONG, srcOffset]
    fn op_bytblt(&mut self, reverse: bool) -> R<()> {
        self.need(7, 0)?;
        loop {
            let s = self.sp;
            let count = self.stack[s - 4];
            if count == 0 {
                break;
            }
            let k = if reverse { (count - 1) as u32 } else { 0 };
            let src = (self.long_at(1) as u64 * 2 + self.stack[s - 1] as u64 + k as u64) as u32;
            let dst = (self.long_at(5) as u64 * 2 + self.stack[s - 5] as u64 + k as u64) as u32;
            let sw = self.rd(src >> 1)?;
            let b = if src & 1 == 0 { sw >> 8 } else { sw & 0xFF };
            let da = dst >> 1;
            let dw = self.rd(da)?;
            let nw = if dst & 1 == 0 { (dw & 0xFF) | (b << 8) } else { (dw & 0xFF00) | b };
            self.wr(da, nw)?;
            if !reverse {
                self.stack[s - 1] = self.stack[s - 1].wrapping_add(1);
                self.stack[s - 5] = self.stack[s - 5].wrapping_add(1);
            }
            self.stack[s - 4] = count - 1;
        }
        self.sp -= 7;
        Ok(())
    }

    // ------------------------------------------------------------- VMFIND (main opcode 0xbf)
    pub(crate) fn vmfind(&mut self) -> R<()> {
        self.need(5, 0)?;
        let limit = self.top(0) as u32;
        let base = self.long_at(1);
        let page = self.long_at(3);
        let run_page = |m: &mut Machine, off: u32| m.rd_long(base.wrapping_add(off));
        let run_count = |m: &mut Machine, off: u32| m.rd_long(base.wrapping_add(off + 2));
        let mut low = 14u32;
        let mut high = limit;
        let mut h = self.vmfind_hint;
        if h < 14 || h > high {
            h = 14;
        }
        let result: (bool, u32);
        'search: {
            let p = run_page(self, h)?;
            if page < p {
                high = h;
            } else {
                low = h;
                let c = run_count(self, h)?;
                if page < p.wrapping_add(c) {
                    result = (true, h);
                    break 'search;
                }
            }
            while high >= low {
                let mid = 14 * ((low / 14 + high / 14) / 2);
                let p = run_page(self, mid)?;
                if p > page {
                    if mid < 14 {
                        break;
                    }
                    high = mid - 14;
                } else if p == page {
                    result = (true, mid);
                    break 'search;
                } else {
                    low = mid + 14;
                }
            }
            if low == 14 {
                result = (false, 14);
                break 'search;
            }
            let p = run_page(self, high)?;
            let c = run_count(self, high)?;
            result = if page < p.wrapping_add(c) { (true, high) } else { (false, high + 14) };
        }
        self.vmfind_hint = result.1;
        self.sp -= 5;
        self.push(result.0 as u16)?;
        self.push(result.1 as u16)
    }

    // ------------------------------------------------------------- floating point
    fn fp_op(&mut self, e: u8) -> R<()> {
        const IE: u16 = 1;
        const DE: u16 = 2;
        const ZE: u16 = 4;
        const OE: u16 = 8;
        const UE: u16 = 0x10;
        const PE: u16 = 0x20;
        let real = |m: &Machine, d: usize| f32::from_bits(m.long_at(d));
        let denorm = |x: f32| x.is_subnormal();
        let classify = |a: f64, r: f32, ins: &[f32]| -> u16 {
            let mut s = 0;
            if ins.iter().any(|x| x.is_nan()) || (r.is_nan() && !ins.iter().any(|x| x.is_nan())) {
                s |= IE;
            }
            if ins.iter().any(|x| denorm(*x)) {
                s |= DE;
            }
            if r.is_infinite() && ins.iter().all(|x| x.is_finite()) {
                s |= OE | PE;
            }
            if r.is_subnormal() || (r == 0.0 && a != 0.0) {
                s |= UE;
            }
            if !r.is_nan() && (r as f64) != a && a.is_finite() {
                s |= PE;
            }
            s
        };
        let trap_if = |m: &mut Machine, st: u16| -> R<()> {
            if st & m.fp_trap_mask & !PE != 0 || st & m.fp_trap_mask & PE != 0 {
                return Err(m.esc_trap(e));
            }
            if st & PE != 0 {
                m.fp_sticky = 1;
            }
            Ok(())
        };
        match e {
            0x40..=0x43 | 0x4a => {
                self.need(4, 0)?;
                let b = real(self, 0);
                let a = real(self, 2);
                let (exact, r) = match e {
                    0x40 => (a as f64 + b as f64, a + b),
                    0x41 => (a as f64 - b as f64, a - b),
                    0x42 => (a as f64 * b as f64, a * b),
                    0x43 => (a as f64 / b as f64, a / b),
                    _ => {
                        let r = ieee_rem(a as f64, b as f64);
                        (r, r as f32)
                    }
                };
                let mut st = classify(exact, r, &[a, b]);
                if e == 0x43 && b == 0.0 && a.is_finite() && a != 0.0 {
                    st |= ZE;
                    st &= !(OE | PE);
                }
                if e == 0x4a && b == 0.0 {
                    st |= IE;
                }
                trap_if(self, st)?;
                self.sp -= 2;
                self.set_long_at(0, r.to_bits());
                Ok(())
            }
            0x44 => {
                self.need(4, 0)?;
                let b = real(self, 0);
                let a = real(self, 2);
                if a.is_nan() || b.is_nan() {
                    trap_if(self, IE)?;
                }
                let r: i16 = if a == b { 0 } else if a < b { -1 } else { 1 };
                self.sp -= 3;
                self.stack[self.sp - 1] = r as u16;
                Ok(())
            }
            0x45 | 0x47 | 0x48 | 0x4b | 0x4c | 0x4d => {
                // FIX/FIXI/FIXC truncate, FROUND* round to nearest even
                self.need(2, 0)?;
                let a = real(self, 0);
                let v = if matches!(e, 0x45 | 0x47 | 0x48) { (a as f64).trunc() } else { round_even(a as f64) };
                let fits = match e {
                    0x45 | 0x4b => a.is_finite() && v >= i32::MIN as f64 && v <= i32::MAX as f64,
                    0x47 | 0x4c => a.is_finite() && v >= -32768.0 && v <= 32767.0,
                    _ => a.is_finite() && (0.0..=65535.0).contains(&v),
                };
                if !fits {
                    return Err(self.esc_trap(e));
                }
                let mut st = 0;
                if v != a as f64 {
                    st |= PE;
                }
                trap_if(self, st)?;
                if matches!(e, 0x45 | 0x4b) {
                    self.set_long_at(0, v as i32 as u32);
                } else {
                    self.sp -= 1;
                    self.stack[self.sp - 1] = v as i32 as u16;
                }
                Ok(())
            }
            0x46 => {
                self.need(2, 0)?;
                let i = self.long_at(0) as i32;
                let r = i as f32;
                let st = if r as f64 != i as f64 { PE } else { 0 };
                trap_if(self, st)?;
                self.set_long_at(0, r.to_bits());
                Ok(())
            }
            0x49 => {
                // FSTICKY
                self.need(1, 0)?;
                let arg = self.top(0);
                let mut old = self.fp_sticky;
                self.fp_sticky = 0;
                if self.fp_trap_mask & 0x20 != 0 {
                    old |= 0x8000;
                }
                self.fp_trap_mask = 0x1f | if arg & 0x8000 != 0 { 0x20 } else { 0 };
                self.stack[self.sp - 1] = old;
                Ok(())
            }
            0x4e => {
                self.need(2, 0)?;
                let a = real(self, 0);
                let r = a.sqrt();
                let st = classify((a as f64).sqrt(), r, &[a]) | if a < 0.0 { IE } else { 0 };
                trap_if(self, st)?;
                self.set_long_at(0, r.to_bits());
                Ok(())
            }
            0x4f => {
                // FSC: REAL, INTEGER -> REAL * 2^n
                self.need(3, 0)?;
                let n = self.top(0) as i16 as i32;
                let a = real(self, 1);
                let exact = scale2(a as f64, n as i64);
                let r = exact as f32;
                let st = classify(exact, r, &[a]);
                trap_if(self, st)?;
                self.sp -= 1;
                self.set_long_at(0, r.to_bits());
                Ok(())
            }
            _ => Err(self.esc_trap(e)),
        }
    }
}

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

fn read_field_esc(w: u16, spec: u8) -> u16 {
    let pos = (spec >> 4) as u32;
    let len = (spec & 0xF) as u32;
    let shift = 16u32.saturating_sub(pos + len + 1);
    (w >> shift) & ((((1u32 << (len + 1)) - 1) & 0xFFFF) as u16)
}

fn round_even(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && r % 2.0 != 0.0 {
        r - x.signum()
    } else {
        r
    }
}

fn ieee_rem(a: f64, b: f64) -> f64 {
    if b == 0.0 || !a.is_finite() {
        return f64::NAN;
    }
    let q = round_even(a / b);
    a - q * b
}

#[cfg(test)]
mod tests {
    use crate::machine::{AgentBus, Machine};
    use crate::mem::Memory;

    fn machine() -> Machine {
        Machine::new(Memory::new(512, 512, 0, 0))
    }

    #[test]
    fn gvwin23_display_flush_mode_is_saved_and_returned() {
        let mut m = machine();
        assert_eq!(m.display_flush_mode, 0);
        m.push(0x0102).unwrap();
        m.esc(0xc6).unwrap();
        assert_eq!(m.display_flush_mode, 2);
        assert_eq!(m.top(0), 0);
        m.esc(0xc7).unwrap();
        assert_eq!(m.top(0), 2);
        m.pop().unwrap();
        m.push(0xff03).unwrap();
        m.esc(0xc6).unwrap();
        assert_eq!(m.display_flush_mode, 3);
        assert_eq!(m.top(0), 2);
    }

    struct ImeAgents {
        args: Option<(u32, u32, u32)>,
    }
    impl AgentBus for ImeAgents {
        fn call_agent(&mut self, _m: &mut Machine, agent: u16) -> Option<u16> {
            Some(agent)
        }
        fn poll(&mut self, _m: &mut Machine) {}
        fn esc8c(&mut self, _m: &mut Machine, position: u32, area_origin: u32, area_extent: u32) -> u16 {
            self.args = Some((position, area_origin, area_extent));
            1
        }
        fn as_any(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    #[test]
    fn gvwin23_ime_opcode_passes_longs_in_order_and_pushes_status() {
        let mut m = machine();
        m.agents = Some(Box::new(ImeAgents { args: None }));
        m.push_long(10 | 20 << 16).unwrap();
        m.push_long(30 | 40 << 16).unwrap();
        m.push_long(5 | 6 << 16).unwrap();
        m.esc(0x8c).unwrap();
        assert_eq!(m.sp, 1);
        assert_eq!(m.top(0), 1);
        let mut a = m.agents.take().unwrap();
        let ime = a.as_any().downcast_ref::<ImeAgents>().unwrap();
        assert_eq!(ime.args, Some((10 | 20 << 16, 30 | 40 << 16, 5 | 6 << 16)));
    }
}
