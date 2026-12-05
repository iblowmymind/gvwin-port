//! CoProcessor stream agent (9) with a native host-services hub (docs/stream-re.md).
//!
//! In GVWin the PC side of every stream is a separate Windows program (GVWHELP.EXE, PCFILACC,
//! CUTPASTE...) reached through STREAM.DLL, which calls back into GVWMAIN's station functions
//! (StrAccept 0xb328, StrGet 0xb780, StrPut 0xb580, StrDelete 0xb4d0). Here the PC side is a
//! [`StreamService`] object created by the host for a server ID; the hub performs exactly what
//! those station functions do to the IOCBs in Pilot memory, synchronously.
//!
//! FCB words: 0-1 IOCB list head, 2-3 current IOCB, 4-5 command (2 connect, 4 Mesa wrote data,
//! 5 Mesa read buffer ready), 6-7 result (0 done, 2 error), 8 interrupt selector, 9 stopAgent,
//! 10 agentStopped. IOCB word offsets below (GVWMAIN uses byte offsets = 2x).
use super::Host;
use crate::machine::Machine;
use std::collections::VecDeque;

mod io {
    pub const SERVER: u32 = 0x00;
    pub const MESA_STATE: u32 = 0x02;
    pub const PC_STATE: u32 = 0x04;
    pub const SST: u32 = 0x06;
    pub const W_FLAGS: u32 = 0x08;
    pub const W_LEN: u32 = 0x0a;
    pub const W_POS: u32 = 0x0c;
    pub const W_BUF: u32 = 0x10;
    pub const W_CLOSED: u32 = 0x14;
    pub const P_FLAGS: u32 = 0x18;
    pub const P_POS: u32 = 0x1a;
    pub const P_NOW: u32 = 0x1f;
    pub const R_BUF: u32 = 0x20;
    pub const R_LEN: u32 = 0x22;
    pub const R_CLOSED: u32 = 0x24;
    pub const NEXT: u32 = 0x26;
}
/// Connection states (Mesa and PC side alike).
const IDLE: u32 = 0;
const CONNECTED: u32 = 2;
const DELETED: u32 = 3;

/// Largest record handed to a service (more than any file a 1 GB Pilot volume holds).
const MAX_RECORD: usize = 0x4000_0000;

/// The PC side of one stream connection.
pub trait StreamService {
    /// A complete record (the Mesa side ended it) and the sub-sequence type
    /// if Pilot set one. Returns the records to send back.
    fn receive(&mut self, record: &[u8], sst: Option<u8>) -> Vec<Vec<u8>>;
    /// True once the service wants to delete its end of the stream (after its replies).
    fn finished(&self) -> bool {
        false
    }
    /// Pilot deleted the stream.
    fn closed(&mut self) {}
    /// Records the service sends on its own (notifications), polled regularly.
    fn poll(&mut self) -> Vec<Vec<u8>> {
        Vec::new()
    }
    /// True: each reply is put with end-of-record (StrPut endRecord); false: put without it and
    /// pushed with StrSendNow (LAUNCHER does this).
    fn end_records(&self) -> bool {
        true
    }
}

struct Conn {
    iocb: u32,
    server: u32,
    svc: Box<dyn StreamService>,
    input: Vec<u8>,
    sst: Option<u8>,
    out: VecDeque<Vec<u8>>,
    out_pos: usize,
}

#[derive(Default)]
pub struct StreamAgent {
    conns: Vec<Conn>,
    /// streams the PC side wants to open to a Mesa server (StrCreate), until Pilot accepts
    pending: Vec<(u32, Box<dyn StreamService>)>,
    pub trace: bool,
}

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
/// Byte `i` of a Mesa buffer: the high byte of word i/2 comes first.
fn get_byte(m: &Machine, buf: u32, i: u32) -> u8 {
    let w = rd(m, buf + i / 2);
    if i & 1 == 0 {
        (w >> 8) as u8
    } else {
        w as u8
    }
}
fn put_byte(m: &mut Machine, buf: u32, i: u32, b: u8) {
    let a = buf + i / 2;
    let w = rd(m, a);
    let w = if i & 1 == 0 { (w & 0x00ff) | ((b as u16) << 8) } else { (w & 0xff00) | b as u16 };
    wr(m, a, w);
}

impl StreamAgent {
    pub fn init(&mut self, m: &mut Machine, f: u32) {
        for i in 0..12 {
            wr(m, f + i, 0);
        }
        wr(m, f + 10, 1); // agentStopped
        wr(m, f + 11, 0x2a);
        self.conns.clear();
        self.trace = std::env::var_os("GVWIN_TRACE_STREAM").is_some();
    }

    /// GVWMAIN 0xad28 / 0xb124.
    pub fn call(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) {
        if rd(m, f + 9) == 1 {
            if rd(m, f + 10) == 0 {
                // StrRunForSta(FALSE): the PC services see the station stop
                wr(m, f + 10, 1);
            }
            return;
        }
        if rd(m, f + 10) == 1 {
            wr(m, f + 10, 0); // StrRunForSta(TRUE)
        }
        let cmd = rdl(m, f + 4);
        let ok = match cmd {
            2 => self.connect(m, f, host),
            4 | 5 => rdl(m, f + 2) != 0,
            _ => false,
        };
        wrl(m, f + 4, 0);
        wrl(m, f + 6, if ok { 0 } else { 2 });
        self.service(m, f);
    }

    /// Connect request from Pilot (StrCreateForSta, then the application's StrAccept).
    fn connect(&mut self, m: &mut Machine, f: u32, host: &mut dyn Host) -> bool {
        let cur = rdl(m, f + 2);
        if cur == 0 {
            return false;
        }
        let server = rdl(m, cur + io::SERVER) & 0xffff;
        let Some(svc) = host.stream_service(server) else {
            if self.trace {
                eprintln!("stream: connect to server {server:#x}: no service");
            }
            return false;
        };
        // StrAccept: the first IOCB of that server idle on both sides
        let mut iocb = rdl(m, f);
        let mut guard = 0;
        while iocb != 0 && guard < 1000 {
            guard += 1;
            if rdl(m, iocb + io::SERVER) & 0xffff == server
                && rdl(m, iocb + io::MESA_STATE) == IDLE
                && rdl(m, iocb + io::PC_STATE) == IDLE
            {
                wrl(m, iocb + io::MESA_STATE, CONNECTED);
                wrl(m, iocb + io::PC_STATE, CONNECTED);
                m.raise_interrupt(rd(m, f + 8));
                if self.trace {
                    eprintln!("stream: server {server:#x} connected (IOCB {iocb:#x})");
                }
                self.conns.retain(|c| c.iocb != iocb);
                self.conns.push(Conn {
                    iocb,
                    server,
                    svc,
                    input: Vec::new(),
                    sst: None,
                    out: VecDeque::new(),
                    out_pos: 0,
                });
                return true;
            }
            iocb = rdl(m, iocb + io::NEXT);
        }
        if self.trace {
            eprintln!("stream: server {server:#x}: no idle IOCB");
        }
        false
    }

    /// Open a stream from the PC side to Mesa server `server` (STREAM.DLL StrCreate,
    /// GVWMAIN 0xb3fc): it connects as soon as Pilot is accepting on that server.
    pub fn create(&mut self, server: u32, svc: Box<dyn StreamService>) {
        self.pending.push((server, svc));
    }

    /// Number of open connections to `server` (accepted or created).
    pub fn connections(&self, server: u32) -> usize {
        self.conns.iter().filter(|c| c.server == server).count()
    }

    fn try_create(&mut self, m: &mut Machine, f: u32) {
        let mut i = 0;
        while i < self.pending.len() {
            let server = self.pending[i].0;
            let mut iocb = rdl(m, f);
            let mut found = None;
            let mut guard = 0;
            while iocb != 0 && guard < 1000 {
                guard += 1;
                if rdl(m, iocb + io::SERVER) & 0xffff == server
                    && rdl(m, iocb + io::MESA_STATE) == 1
                    && rdl(m, iocb + io::PC_STATE) == IDLE
                {
                    found = Some(iocb);
                    break;
                }
                iocb = rdl(m, iocb + io::NEXT);
            }
            if let Some(iocb) = found {
                wrl(m, iocb + io::MESA_STATE, CONNECTED);
                wrl(m, iocb + io::PC_STATE, CONNECTED);
                m.raise_interrupt(rd(m, f + 8));
                let (_, svc) = self.pending.remove(i);
                if self.trace {
                    eprintln!("stream: created stream to server {server:#x} (IOCB {iocb:#x})");
                }
                self.conns.push(Conn { iocb, server, svc, input: Vec::new(), sst: None, out: VecDeque::new(), out_pos: 0 });
            } else {
                i += 1;
            }
        }
    }

    fn in_list(m: &Machine, f: u32, iocb: u32) -> bool {
        let mut p = rdl(m, f);
        let mut guard = 0;
        while p != 0 && guard < 1000 {
            if p == iocb {
                return true;
            }
            guard += 1;
            p = rdl(m, p + io::NEXT);
        }
        false
    }

    /// Move data both ways on every native connection (called on agent calls and polls).
    pub fn service(&mut self, m: &mut Machine, f: u32) {
        if rd(m, f + 10) == 1 {
            return;
        }
        if !self.pending.is_empty() {
            self.try_create(m, f);
        }
        if self.conns.is_empty() {
            return;
        }
        let sel = rd(m, f + 8);
        let trace = self.trace;
        let mut i = 0;
        while i < self.conns.len() {
            let c = &mut self.conns[i];
            let iocb = c.iocb;
            if !Self::in_list(m, f, iocb) || rdl(m, iocb + io::SERVER) & 0xffff != c.server {
                c.svc.closed();
                self.conns.remove(i);
                continue;
            }
            let mesa = rdl(m, iocb + io::MESA_STATE);
            let pc = rdl(m, iocb + io::PC_STATE);
            if mesa == DELETED || pc != CONNECTED {
                // StrDelete of the service's end
                if pc != DELETED {
                    wrl(m, iocb + io::PC_STATE, DELETED);
                    m.raise_interrupt(sel);
                }
                if trace {
                    eprintln!("stream: server {:#x} deleted by Pilot", c.server);
                }
                c.svc.closed();
                self.conns.remove(i);
                continue;
            }
            // StrGet: take what Mesa wrote
            let len = rdl(m, iocb + io::W_LEN);
            let pos = rdl(m, iocb + io::W_POS);
            let flags = rdl(m, iocb + io::W_FLAGS);
            if rd(m, iocb + io::W_CLOSED) != 1 && (pos != len || flags != 0) {
                let buf = rdl(m, iocb + io::W_BUF);
                // whole records only: a part of a record handed over as a record would make its
                // next bytes look like a command (a file write's data read as delete/create).
                // A record beyond MAX_RECORD is dropped whole.
                if c.input.len() <= MAX_RECORD {
                    for k in pos..len.max(pos) {
                        c.input.push(get_byte(m, buf, k));
                    }
                }
                if flags & 1 != 0 {
                    c.sst = Some(rd(m, iocb + io::SST) as u8);
                }
                wrl(m, iocb + io::W_POS, 0);
                wrl(m, iocb + io::W_LEN, 0);
                wrl(m, iocb + io::W_FLAGS, 0);
                m.raise_interrupt(sel);
                // a record ends with end-of-record (bit 1); an SST alone (bit 0) only labels it
                if flags & 2 != 0 {
                    let rec = std::mem::take(&mut c.input);
                    let sst = c.sst.take();
                    if rec.len() > MAX_RECORD {
                        eprintln!("stream: server {:#x}: record over {MAX_RECORD} bytes dropped", c.server);
                    } else {
                        if trace {
                            eprintln!("stream: server {:#x} <- {:02x?} sst {sst:?}", c.server, rec);
                        }
                        let replies = c.svc.receive(&rec, sst);
                        c.out.extend(replies);
                    }
                }
            }
            let notes = c.svc.poll();
            if trace && !notes.is_empty() {
                eprintln!("stream: server {:#x} notifies {:02x?}", c.server, notes);
            }
            c.out.extend(notes);
            // StrPut: deliver replies into Mesa's read buffer
            while let Some(rec) = c.out.front() {
                let rlen = rdl(m, iocb + io::R_LEN);
                let ppos = rdl(m, iocb + io::P_POS);
                if rd(m, iocb + io::R_CLOSED) == 1
                    || rdl(m, iocb + io::P_FLAGS) != 0
                    || ppos == rlen
                    || rdl(m, iocb + io::R_BUF) == 0
                {
                    break;
                }
                let buf = rdl(m, iocb + io::R_BUF);
                let n = ((rlen - ppos) as usize).min(rec.len() - c.out_pos);
                for k in 0..n {
                    put_byte(m, buf, ppos + k as u32, rec[c.out_pos + k]);
                }
                wrl(m, iocb + io::P_POS, ppos + n as u32);
                c.out_pos += n;
                let mut now = false;
                if c.out_pos == rec.len() {
                    if trace {
                        eprintln!("stream: server {:#x} -> {:02x?}", c.server, rec);
                    }
                    if c.svc.end_records() {
                        let pf = rdl(m, iocb + io::P_FLAGS);
                        wrl(m, iocb + io::P_FLAGS, pf | 2);
                    } else {
                        now = true; // StrSendNow
                    }
                    c.out.pop_front();
                    c.out_pos = 0;
                }
                if now
                    || rd(m, iocb + io::P_NOW) == 1
                    || rdl(m, iocb + io::P_FLAGS) != 0
                    || rdl(m, iocb + io::P_POS) == rlen
                {
                    m.raise_interrupt(sel);
                }
            }
            if c.out.is_empty() && c.svc.finished() {
                // StrDelete
                wrl(m, iocb + io::PC_STATE, DELETED);
                if rdl(m, iocb + io::MESA_STATE) != DELETED {
                    let pf = rdl(m, iocb + io::P_FLAGS);
                    wrl(m, iocb + io::P_FLAGS, pf | 4);
                }
                m.raise_interrupt(sel);
                if trace {
                    eprintln!("stream: server {:#x} deleted by the service", c.server);
                }
                self.conns.remove(i);
                continue;
            }
            i += 1;
        }
    }
}
