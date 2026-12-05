//! The Mesa processor state and the PrincOps primitives (traps, faults, XFER, frame
//! allocation, process scheduling) with the behaviour of GVWMAIN.EXE (docs/gvwmain-re.md).

use crate::consts::*;
use crate::mem::{MemFault, Memory};

/// Why an instruction did not complete normally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ex {
    /// A trap or fault was taken; execution continues in the new context.
    Abort,
    /// PrincOps ERROR: the machine cannot continue.
    Error(String),
    /// The emulator was stopped (STOPEMULATOR, SUSPEND, agent request, host request).
    Stop(StopReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// STOPEMULATOR; `reboot` is TRUE when its LONG argument was 0 (GVWMAIN exit code 1).
    StopEmulator { reboot: bool },
    /// SUSPEND: save state (outload) and stop.
    Suspend,
    /// An agent requested shutdown (or an unregistered agent was called).
    Agent(u16),
    /// The host asked the engine to stop.
    Host,
}

pub type R<T> = Result<T, Ex>;

/// XFER types (PrincOps 9.3), GVWMAIN keeps the same encoding in global 0x2a351.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XferType {
    Return = 0,
    Call = 1,
    LocalCall = 2,
    Port = 3,
    Xfer = 4,
    Trap = 5,
    ProcessSwitch = 6,
}

/// Interface through which the processor reaches the Guam agents and the host.
pub trait AgentBus {
    /// CALLAGENT: returns Some(code) if the emulator loop must be left.
    fn call_agent(&mut self, m: &mut Machine, agent: u16) -> Option<u16>;
    /// Called when the transfer budget expires (GVWMAIN polls agents and host events then).
    fn poll(&mut self, m: &mut Machine);
    /// ESC 0x81: host call with a word argument, returning a LONG.
    fn esc81(&mut self, _m: &mut Machine, _arg: u16) -> u32 {
        0
    }
    /// ESC 0x82: host setting.
    fn esc82(&mut self, _m: &mut Machine, _arg: u16) {}
    /// WRMP: maintenance panel code.
    fn set_mp(&mut self, _mp: u16) {}
    /// The processor has no runnable process; wait for an interrupt (at most `max_ms`).
    fn idle(&mut self, _m: &mut Machine, _max_ms: u32) {}
    /// Downcast support for the front end.
    fn as_any(&mut self) -> &mut dyn std::any::Any;
}

pub struct NullAgents;
impl AgentBus for NullAgents {
    fn call_agent(&mut self, _m: &mut Machine, agent: u16) -> Option<u16> {
        Some(agent)
    }
    fn poll(&mut self, _m: &mut Machine) {}
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

pub struct Machine {
    pub mem: Memory,
    // registers
    pub mds: u32,
    pub gfi: u16,
    pub gf: u32,
    pub lf: u16,
    pub cb: u32,
    pub pc: u16,
    pub saved_pc: u16,
    pub stack: [u16; STACK_LENGTH],
    pub sp: usize,
    pub saved_sp: usize,
    pub break_byte: u8,
    pub xts: u16,
    /// PSB handle (PDA-relative pointer), as GVWMAIN keeps it (global 0x2a344)
    pub psb: u16,
    pub ptc: u16,
    pub wdc: u16,
    pub wp: u16,
    pub mp: u16,
    pub running: bool,
    /// set by every control transfer; interrupts/timeouts are only examined then
    pub transferred: bool,
    /// GVWMAIN counts control transfers; when the budget is used up the host is polled
    pub transfer_budget: i32,
    pub vmfind_hint: u32,
    /// opcode to execute instead of fetching (BRK)
    pub pending_opcode: Option<u8>,
    pub fp_sticky: u16,
    pub fp_trap_mask: u16,
    /// display type for BitBlt pattern quirks (0 mono, 1 4-bit, 2 byte colour)
    pub display_type: u16,
    pub insns: u64,
    pub agents: Option<Box<dyn AgentBus>>,
    pub it_base: std::time::Instant,
    pub last_tick: std::time::Instant,
    /// GVWIN_RING=N: the last N instructions (insn, psb, gfi, cb, pc, first code bytes), dumped
    /// when Pilot posts its error report on the maintenance panel (MP 9999)
    pub ring: Option<Ring>,
    /// GVWIN_CHECK_READY: verify after control transfers that the running process is on the
    /// ready queue; report (and dump the ring) the first time it is not
    pub check_ready: bool,
    /// WDC at the start of the current instruction (a fault restarts the instruction)
    pub saved_wdc: u16,
    /// GVWIN_TRACE_FAULTS: log every fault (index, parameters, process, location)
    pub trace_faults: bool,
}

pub struct Ring {
    pub entries: Vec<(u64, u16, u16, u32, u16, u32, u16)>,
    /// stack depth and top two words before each entry's instruction
    pub stk: Vec<(u8, u16, u16)>,
    pub pos: usize,
    pub dumped: bool,
    /// GVWIN_RING_FULL: dump every entry
    pub full: bool,
}

impl Ring {
    pub fn dump(&self) {
        // older entries only where the global frame (module) or process changes, the last
        // 3000 in full
        let n = self.entries.len();
        let mut last = (u16::MAX, u16::MAX);
        for i in 0..n {
            let (insn, psb, gfi, cb, pc, bytes, wdc) = self.entries[(self.pos + i) % n];
            let (sp, s0, s1) = self.stk[(self.pos + i) % n];
            if insn == 0 {
                continue;
            }
            if self.full || i + 3000 >= n || (psb, gfi) != last || (i > 0 && self.entries[(self.pos + i - 1) % n].6 != wdc) {
                eprintln!("R {insn} psb={psb} gfi={gfi:#x} cb={cb:#x} pc={pc:#x} code={bytes:08x} wdc={wdc} sp={sp} tos={s0:04x} {s1:04x}");
            }
            last = (psb, gfi);
        }
    }
}

pub const TRANSFER_BUDGET: i32 = 2000;

impl Machine {
    pub fn new(mem: Memory) -> Machine {
        Machine {
            mem,
            mds: 0,
            gfi: 0,
            gf: 0,
            lf: 0,
            cb: 0,
            pc: 0,
            saved_pc: 0,
            stack: [0; STACK_LENGTH],
            sp: 0,
            saved_sp: 0,
            break_byte: 0,
            xts: 0,
            psb: 0,
            ptc: 0,
            wdc: 1,
            wp: 0,
            mp: 0,
            running: true,
            transferred: false,
            transfer_budget: TRANSFER_BUDGET,
            vmfind_hint: 0,
            pending_opcode: None,
            fp_sticky: 0,
            fp_trap_mask: 0x1f,
            display_type: 0,
            insns: 0,
            agents: Some(Box::new(NullAgents)),
            it_base: std::time::Instant::now(),
            last_tick: std::time::Instant::now(),
            check_ready: std::env::var_os("GVWIN_CHECK_READY").is_some(),
            saved_wdc: 1,
            trace_faults: std::env::var_os("GVWIN_TRACE_FAULTS").is_some(),
            ring: std::env::var("GVWIN_RING").ok().and_then(|s| s.parse::<usize>().ok()).filter(|&n| n > 0).map(|n| Ring {
                entries: vec![(0, 0, 0, 0, 0, 0, 0); n],
                stk: vec![(0, 0, 0); n],
                pos: 0,
                dumped: false,
                full: std::env::var_os("GVWIN_RING_FULL").is_some(),
            }),
        }
    }

    /// Reset as GVWMAIN 0xcd54 does before the boot XFER.
    pub fn reset_registers(&mut self) {
        self.wp = 0;
        self.xts = 0;
        self.break_byte = 0;
        self.psb = 0;
        self.lf = 0;
        self.mds = 0;
        self.gf = 0;
        self.cb = 0;
        self.gfi = 0;
        self.ptc = 0;
        self.wdc = 1;
        self.sp = 0;
        self.saved_sp = 0;
        self.pc = 0;
        self.saved_pc = 0;
        self.running = true;
    }

    // ---------------------------------------------------------------- stack
    #[inline(always)]
    pub fn push(&mut self, v: u16) -> R<()> {
        if self.sp >= STACK_LENGTH {
            return Err(self.trap0(S_STACK_ERROR));
        }
        self.stack[self.sp] = v;
        self.sp += 1;
        Ok(())
    }
    #[inline(always)]
    pub fn pop(&mut self) -> R<u16> {
        if self.sp == 0 {
            return Err(self.trap0(S_STACK_ERROR));
        }
        self.sp -= 1;
        Ok(self.stack[self.sp])
    }
    #[inline(always)]
    pub fn push_long(&mut self, v: u32) -> R<()> {
        self.push(v as u16)?;
        self.push((v >> 16) as u16)
    }
    #[inline(always)]
    pub fn pop_long(&mut self) -> R<u32> {
        let hi = self.pop()? as u32;
        let lo = self.pop()? as u32;
        Ok((hi << 16) | lo)
    }
    /// Stack depth check used by many instructions before they touch the stack.
    #[inline(always)]
    pub fn need(&mut self, pops: usize, pushes: usize) -> R<()> {
        if self.sp < pops || self.sp - pops + pushes > STACK_LENGTH {
            return Err(self.trap0(S_STACK_ERROR));
        }
        Ok(())
    }
    #[inline(always)]
    pub fn top(&self, i: usize) -> u16 {
        // i = 0 is TOS
        self.stack[self.sp - 1 - i]
    }

    // ---------------------------------------------------------------- memory with faults
    #[inline(always)]
    pub fn rd(&mut self, va: u32) -> R<u16> {
        match self.mem.read(va) {
            Ok(w) => Ok(w),
            Err(f) => Err(self.mem_fault(f)),
        }
    }
    #[inline(always)]
    pub fn wr(&mut self, va: u32, w: u16) -> R<()> {
        match self.mem.write(va, w) {
            Ok(()) => Ok(()),
            Err(f) => Err(self.mem_fault(f)),
        }
    }
    #[inline(always)]
    pub fn rd_long(&mut self, va: u32) -> R<u32> {
        let lo = self.rd(va)? as u32;
        let hi = self.rd(va.wrapping_add(1))? as u32;
        Ok(lo | (hi << 16))
    }
    #[inline(always)]
    pub fn wr_long(&mut self, va: u32, v: u32) -> R<()> {
        self.wr(va, v as u16)?;
        self.wr(va.wrapping_add(1), (v >> 16) as u16)
    }
    #[inline(always)]
    pub fn lengthen(&self, p: u16) -> u32 {
        self.mds.wrapping_add(p as u32)
    }
    #[inline(always)]
    pub fn rd_mds(&mut self, p: u16) -> R<u16> {
        let a = self.lengthen(p);
        self.rd(a)
    }
    #[inline(always)]
    pub fn wr_mds(&mut self, p: u16, w: u16) -> R<()> {
        let a = self.lengthen(p);
        self.wr(a, w)
    }
    #[inline(always)]
    pub fn rd_mds_long(&mut self, p: u16) -> R<u32> {
        let lo = self.rd_mds(p)? as u32;
        let hi = self.rd_mds(p.wrapping_add(1))? as u32;
        Ok(lo | (hi << 16))
    }
    /// Local frame word i (MDS relative, wrapping inside the MDS like GVWMAIN's 16-bit add).
    #[inline(always)]
    pub fn lf_addr(&self, i: i32) -> u32 {
        self.lengthen((self.lf as i32 + i) as u16)
    }

    // ---------------------------------------------------------------- code stream
    #[inline(always)]
    pub fn code_byte(&mut self) -> R<u8> {
        let va = self.cb.wrapping_add((self.pc >> 1) as u32);
        let w = self.rd(va)?;
        let b = if self.pc & 1 == 0 { (w >> 8) as u8 } else { w as u8 };
        self.pc = self.pc.wrapping_add(1);
        Ok(b)
    }
    #[inline(always)]
    pub fn code_word(&mut self) -> R<u16> {
        let hi = self.code_byte()? as u16;
        let lo = self.code_byte()? as u16;
        Ok((hi << 8) | lo)
    }
    pub fn read_code(&mut self, word_offset: u16) -> R<u16> {
        let va = self.cb.wrapping_add(word_offset as u32);
        self.rd(va)
    }

    // ---------------------------------------------------------------- traps (PrincOps 9.5)
    fn valid_context(&self) -> bool {
        self.pc as u32 > CODESEGMENT_SIZE * 2
    }

    /// Transfer to SD[index] (or ETT[index] if `ett`), with 0/1/2 parameters stored in the new
    /// frame. Returns Ex::Abort (or Ex::Error if the trap itself fails).
    pub fn trap_with(&mut self, ett: bool, index: u32, params: &[u16]) -> Ex {
        self.pc = self.saved_pc;
        self.sp = self.saved_sp;
        let r: R<()> = (|| {
            let p = if ett { ett_ptr(index) } else { sd_ptr(index) } as u16;
            let link = self.rd_mds_long(p)?;
            if self.valid_context() {
                let a = self.lf_addr(LO_PC);
                self.wr(a, self.pc)?;
            }
            self.xfer(link, self.lf, XferType::Trap, false)?;
            for (i, &w) in params.iter().enumerate() {
                let a = self.lf_addr(i as i32);
                self.wr(a, w)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => Ex::Abort,
            Err(Ex::Abort) => Ex::Abort,
            Err(e) => e,
        }
    }
    pub fn trap0(&mut self, index: u32) -> Ex {
        self.trap_with(false, index, &[])
    }
    pub fn trap1(&mut self, index: u32, p: u16) -> Ex {
        self.trap_with(false, index, &[p])
    }
    pub fn trap2(&mut self, index: u32, p: u32) -> Ex {
        self.trap_with(false, index, &[p as u16, (p >> 16) as u16])
    }
    pub fn esc_trap(&mut self, op: u8) -> Ex {
        self.trap_with(true, op as u32, &[op as u16])
    }
    pub fn opcode_trap(&mut self, op: u8) -> Ex {
        self.trap1(S_OPCODE_TRAP, op as u16)
    }

    // ---------------------------------------------------------------- faults (PrincOps 10.4.3)
    pub fn mem_fault(&mut self, f: MemFault) -> Ex {
        match f {
            MemFault::Page(va) => self.fault(Q_PAGE_FAULT, &[va as u16, (va >> 16) as u16]),
            MemFault::WriteProtect(va) => {
                self.fault(Q_WRITE_PROTECT_FAULT, &[va as u16, (va >> 16) as u16])
            }
        }
    }

    pub fn fault(&mut self, fi: u32, params: &[u16]) -> Ex {
        if self.trace_faults {
            eprintln!(
                "PF {fi} {:04x?} psb {} gfi {:#x} pc {:#x} insn {} op {:04x}",
                params,
                self.psb >> 3,
                self.gfi,
                self.saved_pc,
                self.insns,
                self.mem.peek(self.cb + (self.saved_pc as u32 >> 1)).unwrap_or(0)
            );
        }
        if self.saved_wdc != 0 && std::env::var_os("GVWIN_TRACE_MP").is_some() {
            eprintln!(
                "FAULT {fi} {:04x?} with interrupts disabled (wdc {}, insn {}, psb {}, gfi {:#x}, pc {:#x}, op {:02x?})",
                params,
                self.saved_wdc,
                self.insns,
                self.psb >> 3,
                self.gfi,
                self.saved_pc,
                self.mem.peek(self.cb + (self.saved_pc as u32 >> 1)).unwrap_or(0)
            );
        }
        if self.wdc != self.saved_wdc && std::env::var_os("GVWIN_TRACE_MP").is_some() {
            eprintln!(
                "FAULT {fi} restarts an instruction that changed WDC {} -> {} (insn {}, psb {}, gfi {:#x}, pc {:#x})",
                self.saved_wdc,
                self.wdc,
                self.insns,
                self.psb >> 3,
                self.gfi,
                self.saved_pc
            );
        }
        let r: R<()> = (|| {
            let faulted = self.psb;
            let queue = PDA + 0x30 + fi * 2;
            self.requeue_raw(PDA, queue, faulted)?;
            self.notify_wakeup(queue + 1)?;
            self.pc = self.saved_pc;
            self.sp = self.saved_sp;
            self.reschedule(true)?;
            let state = self.mem_peek_ok(PDA + faulted as u32 + 2)?;
            for (i, &w) in params.iter().enumerate() {
                self.nf_wr(PDA + state as u32 + SV_DATA + i as u32, w)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) | Err(Ex::Abort) => Ex::Abort,
            Err(Ex::Error(s)) => Ex::Error(s),
            Err(e) => e,
        }
    }
    fn mem_peek_ok(&mut self, va: u32) -> R<u16> {
        self.mem.peek(va).ok_or_else(|| Ex::Error(format!("fault handling: unmapped PDA {va:#x}")))
    }

    // ---------------------------------------------------------------- frames (PrincOps 9.2)
    pub fn alloc(&mut self, fsi: u16) -> R<u16> {
        let mut slot = fsi;
        let item;
        loop {
            let it = self.rd_mds(AV as u16 + slot)?;
            if it & 3 != AVITEM_INDIRECT {
                item = it;
                break;
            }
            slot = it >> 2;
        }
        if item & 3 == AVITEM_EMPTY {
            // GVWMAIN 0x192ab: frame fault, parameter = fsi
            return Err(self.fault(Q_FRAME_FAULT, &[fsi]));
        }
        let next = self.rd_mds(item)?;
        self.wr_mds(AV as u16 + slot, next)?;
        Ok(item)
    }

    pub fn free(&mut self, frame: u16) -> R<()> {
        let word = self.rd_mds(frame.wrapping_sub(4))?;
        let fsi = word & 0xFF;
        let item = self.rd_mds(AV as u16 + fsi)?;
        self.wr_mds(frame, item)?;
        self.wr_mds(AV as u16 + fsi, frame)
    }

    // ---------------------------------------------------------------- XFER (post-4.0)
    fn load_global(&mut self, gfi: u16, dst_for_unbound: u32) -> R<()> {
        if gfi == 0 {
            return Err(self.trap2(S_UNBOUND_TRAP, dst_for_unbound));
        }
        self.gfi = gfi;
        let item = GFT + gfi as u32;
        self.gf = self.rd_long(item + GFTITEM_GLOBALFRAME)?;
        self.cb = self.rd_long(item + GFTITEM_CODEBASE)?;
        if self.cb & 1 != 0 {
            return Err(self.trap1(S_CODE_TRAP, gfi));
        }
        Ok(())
    }

    pub fn xfer(&mut self, dst: u32, src: u16, xtype: XferType, free: bool) -> R<()> {
        self.transferred = true;
        let mut ndst = dst;
        let mut push = false;
        let mut first_indirect: u16 = 0;
        while ndst & 3 == 2 {
            if !push {
                first_indirect = ndst as u16;
            }
            push = true;
            ndst = self.rd_mds_long(ndst as u16)?;
        }
        let npc: u16;
        let nlf: u16;
        match ndst & 3 {
            0 => {
                let frame = ndst as u16;
                if frame == 0 {
                    return Err(self.trap1(S_CONTROL_TRAP, src));
                }
                let gfi = self.rd_mds(frame.wrapping_sub(2))?;
                let pc = self.rd_mds(frame.wrapping_sub(1))?;
                if gfi == 0 || pc == 0 {
                    return Err(self.trap2(S_UNBOUND_TRAP, ndst));
                }
                self.load_global(gfi, ndst)?;
                nlf = frame;
                npc = pc;
                if xtype == XferType::Trap {
                    self.wr_mds(frame.wrapping_sub(3), src)?;
                    self.wdc = self.wdc.wrapping_add(1);
                }
            }
            tag => {
                // 1 = old procedure (tagged GF in MDS), 3 = new procedure (GFI)
                let mut gfi = (ndst as u16) & 0xFFFC;
                if gfi == 0 {
                    return Err(self.trap2(S_UNBOUND_TRAP, dst));
                }
                if tag == 1 {
                    let w = self.rd_mds(gfi.wrapping_sub(1))?;
                    gfi = w & 0xFFFC;
                }
                let pc = (ndst >> 16) as u16;
                if pc == 0 {
                    return Err(self.trap2(S_UNBOUND_TRAP, dst));
                }
                self.load_global(gfi, dst)?;
                let w = self.read_code(pc >> 1)?;
                let fsi = if pc & 1 == 0 { w >> 8 } else { w & 0xFF };
                let frame = self.alloc(fsi)?;
                self.wr_mds(frame.wrapping_sub(2), self.gfi)?;
                self.wr_mds(frame.wrapping_sub(3), src)?;
                nlf = frame;
                npc = pc.wrapping_add(1);
            }
        }
        if push {
            // PrincOps: push dst/src and discard twice (values remain above TOS)
            if self.sp + 2 <= STACK_LENGTH {
                self.stack[self.sp] = first_indirect;
                self.stack[self.sp + 1] = src;
            }
        }
        if free {
            let old = self.lf;
            self.free(old)?;
        }
        self.lf = nlf;
        self.pc = npc;
        self.check_xfer_trap(dst, xtype)
    }

    pub(crate) fn check_xfer_trap(&mut self, _dst: u32, _xtype: XferType) -> R<()> {
        if self.xts != 0 {
            let bit = self.xts & 1;
            self.xts >>= 1;
            if bit != 0 {
                let w = self.rd(self.gf.wrapping_sub(1))?;
                if w & GL_TRAPXFERS != 0 {
                    // GVWMAIN raises sXferTrap without parameters (docs/gvwmain-re.md)
                    self.saved_pc = self.pc;
                    self.saved_sp = self.sp;
                    return Err(self.trap0(S_XFER_TRAP));
                }
            }
        }
        Ok(())
    }

    /// Fetch an external link (PrincOps 9.4.2, post-4.0).
    pub fn fetch_link(&mut self, offset: u16) -> R<u32> {
        let w = self.rd(self.gf.wrapping_sub(1))?;
        if w & GL_CODELINKS != 0 {
            self.rd_long(self.cb.wrapping_sub((offset as u32 + 1) * 2))
        } else {
            self.rd_long(self.gf.wrapping_sub(GLOBALOVERHEAD4X_SIZE + (offset as u32 + 1) * 2))
        }
    }

    // ---------------------------------------------------------------- state vectors
    pub fn save_stack(&mut self, state: u32) -> R<()> {
        for i in 0..STACK_LENGTH {
            let w = self.stack[i];
            self.nf_wr(state + i as u32, w)?;
        }
        let sw = ((self.break_byte as u16) << 8) | (self.sp as u16 & 0xF);
        self.nf_wr(state + SV_STATEWORD, sw)?;
        self.sp = 0;
        self.saved_sp = 0;
        self.break_byte = 0;
        Ok(())
    }
    pub fn load_stack(&mut self, state: u32) -> R<()> {
        let sw = self.nf_rd(state + SV_STATEWORD)?;
        for i in 0..STACK_LENGTH {
            self.stack[i] = self.nf_rd(state + i as u32)?;
        }
        self.sp = (sw & 0xF) as usize;
        self.saved_sp = self.sp;
        self.break_byte = (sw >> 8) as u8;
        Ok(())
    }

    // ---------------------------------------------------------------- processes (PrincOps 10)
    #[inline]
    fn psb_addr(index: u16) -> u32 {
        PDA + index as u32 * 8
    }
    /// Scheduler accesses to the PDA, frames and state vectors: GVWMAIN makes them through
    /// host pointers (SaveProcess 0x19803, LoadProcess 0x199e2), so they never raise a page or
    /// write-protect fault. A fault there would re-enter Fault with the process already moved
    /// to a fault queue.
    #[inline]
    fn nf_rd(&mut self, va: u32) -> R<u16> {
        self.mem.peek(va).ok_or_else(|| Ex::Error(format!("scheduler: unmapped address {va:#x}")))
    }
    #[inline]
    fn nf_wr(&mut self, va: u32, v: u16) -> R<()> {
        if self.mem.poke(va, v) {
            Ok(())
        } else {
            Err(Ex::Error(format!("scheduler: unmapped address {va:#x}")))
        }
    }
    fn link(&mut self, psb: u16) -> R<u16> {
        self.nf_rd(Self::psb_addr(psb))
    }
    fn set_link(&mut self, psb: u16, v: u16) -> R<()> {
        self.nf_wr(Self::psb_addr(psb), v)
    }
    fn flags(&mut self, psb: u16) -> R<u16> {
        self.nf_rd(Self::psb_addr(psb) + 1)
    }
    fn set_flags(&mut self, psb: u16, v: u16) -> R<()> {
        self.nf_wr(Self::psb_addr(psb) + 1, v)
    }
    #[inline]
    pub fn psb_index(&self) -> u16 {
        self.psb >> 3
    }
    #[inline]
    fn next_of(l: u16) -> u16 {
        (l >> 3) & 0x3FF
    }
    #[inline]
    fn with_next(l: u16, n: u16) -> u16 {
        (l & !0x1FF8) | ((n & 0x3FF) << 3)
    }
    #[inline]
    fn prio(l: u16) -> u16 {
        l >> 13
    }
    #[inline]
    fn tail(q: u16) -> u16 {
        (q >> 3) & 0x3FF
    }
    #[inline]
    fn with_tail(q: u16, t: u16) -> u16 {
        (q & !0x1FF8) | ((t & 0x3FF) << 3)
    }

    /// requeue with PSB given as index; `src` = 0 means "no queue".
    pub fn requeue_raw(&mut self, src: u32, dst: u32, psb_handle: u16) -> R<()> {
        let psb = psb_handle >> 3;
        if psb == 0 {
            return Err(Ex::Error("requeue of PsbNull".into()));
        }
        self.dequeue(src, psb)?;
        self.enqueue(dst, psb)
    }
    fn requeue(&mut self, src: u32, dst: u32, psb: u16) -> R<()> {
        if psb == 0 {
            return Err(Ex::Error("requeue of PsbNull".into()));
        }
        self.dequeue(src, psb)?;
        self.enqueue(dst, psb)
    }

    fn dequeue(&mut self, src: u32, psb: u16) -> R<()> {
        let mut queue = 0u16;
        if src != 0 {
            queue = self.rd(src)?;
        }
        let mut prev = 0u16;
        let link = self.link(psb)?;
        if Self::next_of(link) != psb {
            prev = if src == 0 { psb } else { Self::tail(queue) };
            let mut temp;
            let mut guard = 0;
            loop {
                temp = self.link(prev)?;
                if Self::next_of(temp) == psb {
                    break;
                }
                prev = Self::next_of(temp);
                guard += 1;
                if guard > 1024 {
                    return Err(Ex::Error(format!(
                        "dequeue: PSB {psb} is not on the queue at {src:#x} (word {queue:#06x}, running {}, current PSB {}, insn {})",
                        self.running,
                        self.psb >> 3,
                        self.insns
                    )));
                }
            }
            temp = Self::with_next(temp, Self::next_of(link));
            self.set_link(prev, temp)?;
        }
        if src == 0 {
            let f = self.flags(psb)?;
            self.set_flags(psb, Self::with_next(f, Self::next_of(link)))?;
        } else if Self::tail(queue) == psb {
            self.wr(src, Self::with_tail(queue, prev))?;
        }
        Ok(())
    }

    fn enqueue(&mut self, dst: u32, psb: u16) -> R<()> {
        let queue = self.rd(dst)?;
        let mut link = self.link(psb)?;
        if Self::tail(queue) == 0 {
            link = Self::with_next(link, psb);
            self.set_link(psb, link)?;
            self.wr(dst, Self::with_tail(queue, psb))?;
        } else {
            let mut prev = Self::tail(queue);
            let mut current = self.link(prev)?;
            if Self::prio(current) >= Self::prio(link) {
                self.wr(dst, Self::with_tail(queue, psb))?;
            } else {
                loop {
                    let next = self.link(Self::next_of(current))?;
                    if Self::prio(link) > Self::prio(next) {
                        break;
                    }
                    prev = Self::next_of(current);
                    current = next;
                }
            }
            link = Self::with_next(link, Self::next_of(current));
            self.set_link(psb, link)?;
            current = Self::with_next(current, psb);
            self.set_link(prev, current)?;
        }
        Ok(())
    }

    pub fn cleanup_condition(&mut self, c: u32) -> R<()> {
        let mut cond = self.rd(c)?;
        let mut psb = Self::tail(cond);
        if psb != 0 {
            let mut flags = self.flags(psb)?;
            if Self::next_of(flags) != 0 {
                loop {
                    if Self::next_of(flags) == psb {
                        cond &= !1; // wakeup := FALSE
                        cond = Self::with_tail(cond, 0);
                        self.wr(c, cond)?;
                        return Ok(());
                    }
                    psb = Self::next_of(flags);
                    flags = self.flags(psb)?;
                    if Self::next_of(flags) == 0 {
                        break;
                    }
                }
                let head = psb;
                loop {
                    let l = self.link(psb)?;
                    if Self::next_of(l) == head {
                        break;
                    }
                    psb = Self::next_of(l);
                }
                cond = Self::with_tail(cond, psb);
                self.wr(c, cond)?;
            }
        }
        Ok(())
    }

    pub fn wake_head(&mut self, c: u32) -> R<()> {
        let cond = self.rd(c)?;
        let l = self.link(Self::tail(cond))?;
        let n = Self::next_of(l);
        let f = self.flags(n)?;
        self.set_flags(n, f & !2)?;
        self.wr(Self::psb_addr(n) + 3, 0)?;
        self.requeue(c, PDA, n)
    }

    /// notify a condition; returns true if a process was requeued.
    pub fn notify_wakeup(&mut self, c: u32) -> R<bool> {
        self.cleanup_condition(c)?;
        let cond = self.rd(c)?;
        if Self::tail(cond) == 0 {
            self.wr(c, cond | 1)?;
            Ok(false)
        } else {
            self.wake_head(c)?;
            Ok(true)
        }
    }

    /// Monitor entry failed (PrincOps 10.2.1).
    pub fn enter_failed(&mut self, m: u32) -> R<()> {
        let psb = self.psb_index();
        let l = self.link(psb)?;
        self.set_link(psb, l | 4)?; // failed
        self.requeue(PDA, m, psb)?;
        self.reschedule(false)
    }

    /// Monitor exit (10.2.2); returns true if a process was requeued.
    pub fn exit_monitor(&mut self, m: u32) -> R<bool> {
        let mon = self.rd(m)?;
        if mon & 1 == 0 {
            return Err(Ex::Error("exit of unlocked monitor".into()));
        }
        self.wr(m, mon & !1)?;
        let t = Self::tail(mon);
        if t != 0 {
            let l = self.link(t)?;
            self.requeue(m, PDA, Self::next_of(l))?;
            return Ok(true);
        }
        Ok(false)
    }

    fn empty_state(&mut self, pri: u16) -> R<bool> {
        Ok(self.nf_rd(PDA + 8 + (pri as u32 & 7))? == 0)
    }
    fn alloc_state(&mut self, pri: u16) -> R<u32> {
        let cell = PDA + 8 + (pri as u32 & 7);
        let off = self.nf_rd(cell)?;
        if off == 0 {
            return Err(Ex::Error(format!("allocState: no state vector for priority {pri}")));
        }
        let state = PDA + off as u32;
        let next = self.nf_rd(state)?;
        self.nf_wr(cell, next)?;
        if std::env::var_os("GVWIN_TRACE_SV").is_some() {
            eprintln!("SV alloc pri {pri} {:#x} psb {} next {:#x} @insn {}", off, self.psb_index(), next, self.insns);
        }
        Ok(state)
    }
    fn free_state(&mut self, pri: u16, state: u32) -> R<()> {
        let cell = PDA + 8 + (pri as u32 & 7);
        let head = self.nf_rd(cell)?;
        if std::env::var_os("GVWIN_TRACE_SV").is_some() {
            eprintln!("SV free pri {pri} {:#x} psb {} head {:#x} @insn {}", state - PDA, self.psb_index(), head, self.insns);
        }
        self.nf_wr(state, head)?;
        self.nf_wr(cell, (state - PDA) as u16)
    }

    fn save_process(&mut self, preemption: bool) -> R<()> {
        let psb = self.psb_index();
        let mut link = self.link(psb)?;
        let permanent = link & 2 != 0;
        if self.valid_context() {
            let a = self.lf_addr(LO_PC);
            self.nf_wr(a, self.pc)?;
        }
        if preemption {
            link |= 1;
            let state = if !permanent {
                self.alloc_state(Self::prio(link))?
            } else {
                PDA + self.nf_rd(Self::psb_addr(psb) + 2)? as u32
            };
            self.save_stack(state)?;
            self.nf_wr(state + SV_FRAME, self.lf)?;
            if !permanent {
                self.nf_wr(Self::psb_addr(psb) + 2, (state - PDA) as u16)?;
            }
        } else {
            link &= !1;
            if !permanent {
                self.nf_wr(Self::psb_addr(psb) + 2, self.lf)?;
            } else {
                let state = PDA + self.nf_rd(Self::psb_addr(psb) + 2)? as u32;
                self.nf_wr(state + SV_FRAME, self.lf)?;
            }
        }
        self.set_link(psb, link)
    }

    fn load_process(&mut self) -> R<u16> {
        let psb = self.psb_index();
        let mut link = self.link(psb)?;
        let permanent = link & 2 != 0;
        let mut frame = self.nf_rd(Self::psb_addr(psb) + 2)?;
        if link & 1 != 0 {
            let state = PDA + frame as u32;
            self.load_stack(state)?;
            frame = self.nf_rd(state + SV_FRAME)?;
            if !permanent {
                self.free_state(Self::prio(link), state)?;
            }
        } else {
            if link & 4 != 0 {
                // failed monitor entry: push FALSE
                if self.sp < STACK_LENGTH {
                    self.stack[self.sp] = FALSE;
                    self.sp += 1;
                }
                link &= !4;
                self.set_link(psb, link)?;
            }
            if permanent {
                let state = PDA + frame as u32;
                frame = self.nf_rd(state + SV_FRAME)?;
            }
        }
        let mds = self.nf_rd(Self::psb_addr(psb) + 4)?;
        self.mds = (mds as u32) << 16;
        Ok(frame)
    }

    /// Is the running process on the ready queue? (debug check)
    pub fn running_is_ready(&mut self) -> bool {
        let q = self.mem.peek(PDA).unwrap_or(0);
        let tail = Self::tail(q);
        let me = self.psb_index();
        if tail == 0 {
            return false;
        }
        let mut p = tail;
        for _ in 0..1100 {
            if p == me {
                return true;
            }
            p = Self::next_of(self.mem.peek(Self::psb_addr(p)).unwrap_or(0));
            if p == tail {
                return false;
            }
        }
        false
    }

    /// PrincOps 10.4.1 scheduler.
    pub fn reschedule(&mut self, preemption: bool) -> R<()> {
        if self.running {
            self.save_process(preemption)?;
        }
        let queue = self.rd(PDA)?;
        let qtail = Self::tail(queue);
        if qtail == 0 {
            return self.busy_wait();
        }
        let mut link = self.link(qtail)?;
        let mut psb;
        loop {
            psb = Self::next_of(link);
            link = self.link(psb)?;
            if link & 2 != 0 || link & 1 != 0 || !self.empty_state(Self::prio(link))? {
                break;
            }
            if psb == qtail {
                return self.busy_wait();
            }
        }
        self.psb = psb << 3;
        self.saved_pc = 0;
        self.pc = 0;
        self.lf = self.load_process()?;
        self.running = true;
        self.xfer(self.lf as u32, 0, XferType::ProcessSwitch, false)
    }

    fn busy_wait(&mut self) -> R<()> {
        if self.wdc != 0 {
            return Err(self.trap0(S_RESCHEDULE_ERROR));
        }
        self.running = false;
        Ok(())
    }

    /// Interrupt processing at a control transfer (GVWMAIN 0x19149): bits 0..14 of WP notify
    /// interrupt levels 15..1, bit 15 is the timer tick that runs the timeout scan.
    pub fn check_interrupts(&mut self) -> R<()> {
        if self.wp == 0 || self.wdc != 0 {
            return Ok(());
        }
        let wakeups = self.wp;
        self.wp = 0;
        let mut requeue = false;
        let mut mask: u16 = 1;
        let mut level = 15u32;
        while mask != 0x8000 {
            if wakeups & mask != 0 {
                requeue |= self.notify_wakeup(PDA + 16 + level * 2)?;
            }
            mask <<= 1;
            level -= 1;
        }
        if wakeups & 0x8000 != 0 {
            requeue |= self.timeout_scan()?;
        }
        if requeue {
            self.saved_pc = self.pc;
            self.saved_sp = self.sp;
            self.reschedule(true)?;
        }
        Ok(())
    }

    fn timeout_scan(&mut self) -> R<bool> {
        let (p, c) = self.ptc.overflowing_add(1);
        self.ptc = if c { p.wrapping_add(1) } else { p };
        let count = self.rd(PDA + 1)?;
        let mut requeue = false;
        for i in 0..count {
            let psb = 8 + i;
            let a = Self::psb_addr(psb);
            let t = self.rd(a + 3)?;
            if t != 0 && t == self.ptc {
                let f = self.rd(a + 1)?;
                self.wr(a + 1, f & !2)?;
                self.wr(a + 3, 0)?;
                self.requeue(0, PDA, psb)?;
                requeue = true;
            }
        }
        Ok(requeue)
    }

    /// Raise interrupt bits (agents; GVWMAIN 0xd37a).
    pub fn raise_interrupt(&mut self, mask: u16) {
        self.wp |= mask;
    }

    /// Interval timer in 16-microsecond pulses... GVWMAIN asks the host for the time (RRIT).
    pub fn interval_timer(&self) -> u32 {
        (self.it_base.elapsed().as_micros() * 5 / 4) as u32
    }
}
