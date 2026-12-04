//! "Exit with Quick Restart": the SUSPEND ESC (0x8d). GVWMAIN (0x18a98) saves the engine
//! registers, writes the whole machine to the file `OutLoad` in the GVWin directory (0x7bc:
//! header, machine data, real memory, write-protect bitmap, VM map, Mesa stack) and exits; if it
//! cannot, the ESC pushes 1 and Pilot carries on. At the next start GVWMAIN finds `OutLoad`,
//! restores the machine, deletes the file and resumes after the ESC, which then pushes 0.
//!
//! The port keeps the same behaviour with its own file layout: the engine registers, memory
//! (real memory including the display bitmap, map and flags) and the host-side state of the
//! display agent (CLT, cursor), plus a fingerprint of the configuration it was made with; a
//! snapshot that does not match the configuration or the disk is ignored.
use crate::machine::Machine;
use std::io::{self, Read, Write};

const MAGIC: &[u8; 8] = b"GVWOUTLD";
const VERSION: u32 = 1;

/// What must not change between suspend and resume.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Fingerprint {
    pub real_pages: u32,
    pub virtual_pages: u32,
    pub display_pages: u32,
    pub io_pages: u32,
    pub display_type: u16,
    pub width: u16,
    pub height: u16,
    /// size and modification time (seconds) of the disk file at suspend time
    pub disk_len: u64,
    pub disk_mtime: u64,
}

/// Host-side agent state that lives outside Pilot memory.
#[derive(Clone, Debug, Default)]
pub struct AgentState {
    pub clt: Vec<u32>,
    pub complemented: bool,
    pub cursor: [u16; 16],
}

fn w32(w: &mut impl Write, v: u32) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}
fn w64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}
fn r32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn r64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn bad(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s.to_string())
}

fn write_fp(w: &mut impl Write, f: &Fingerprint) -> io::Result<()> {
    for v in [f.real_pages, f.virtual_pages, f.display_pages, f.io_pages, f.display_type as u32, f.width as u32, f.height as u32] {
        w32(w, v)?;
    }
    w64(w, f.disk_len)?;
    w64(w, f.disk_mtime)
}
fn read_fp(r: &mut impl Read) -> io::Result<Fingerprint> {
    let mut v = [0u32; 7];
    for x in v.iter_mut() {
        *x = r32(r)?;
    }
    Ok(Fingerprint {
        real_pages: v[0],
        virtual_pages: v[1],
        display_pages: v[2],
        io_pages: v[3],
        display_type: v[4] as u16,
        width: v[5] as u16,
        height: v[6] as u16,
        disk_len: r64(r)?,
        disk_mtime: r64(r)?,
    })
}

/// Write the suspended machine. The ESC has been executed (PC is after it) but has not pushed
/// its result yet.
pub fn save(m: &Machine, fp: &Fingerprint, agents: &AgentState, w: &mut impl Write) -> io::Result<()> {
    w.write_all(MAGIC)?;
    w32(w, VERSION)?;
    write_fp(w, fp)?;
    // registers
    for v in [m.mds, m.gf, m.cb, m.gfi as u32, m.lf as u32, m.pc as u32, m.sp as u32, m.break_byte as u32, m.xts as u32, m.psb as u32, m.ptc as u32, m.wdc as u32, m.wp as u32, m.mp as u32, m.running as u32, m.vmfind_hint, m.fp_sticky as u32, m.fp_trap_mask as u32, m.display_type as u32] {
        w32(w, v)?;
    }
    w32(w, m.stack.len() as u32)?;
    for &s in m.stack.iter() {
        w.write_all(&s.to_le_bytes())?;
    }
    // agents
    w32(w, agents.clt.len() as u32)?;
    for &c in &agents.clt {
        w32(w, c)?;
    }
    w32(w, agents.complemented as u32)?;
    for &c in &agents.cursor {
        w.write_all(&c.to_le_bytes())?;
    }
    // memory
    let (words, map, flags, dfv) = m.mem.raw_state();
    w64(w, words.len() as u64)?;
    let mut buf = Vec::with_capacity(words.len() * 2);
    for &x in words {
        buf.extend_from_slice(&x.to_le_bytes());
    }
    w.write_all(&buf)?;
    w64(w, map.len() as u64)?;
    let mut buf = Vec::with_capacity(map.len() * 4);
    for &x in map {
        buf.extend_from_slice(&x.to_le_bytes());
    }
    w.write_all(&buf)?;
    w.write_all(flags)?;
    w32(w, dfv.map(|v| v + 1).unwrap_or(0))?;
    w.write_all(MAGIC)
}

/// The fingerprint stored in a snapshot (to decide whether it can be used).
pub fn peek_fingerprint(r: &mut impl Read) -> io::Result<Fingerprint> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic)?;
    if &magic != MAGIC || r32(r)? != VERSION {
        return Err(bad("not a GVWin OutLoad file"));
    }
    read_fp(r)
}

/// Restore a machine built with the same configuration. Pushes 0, the result SUSPEND gives
/// after a resume.
pub fn restore(m: &mut Machine, r: &mut impl Read) -> io::Result<AgentState> {
    let _fp = peek_fingerprint(r)?;
    let mut v = [0u32; 19];
    for x in v.iter_mut() {
        *x = r32(r)?;
    }
    m.mds = v[0];
    m.gf = v[1];
    m.cb = v[2];
    m.gfi = v[3] as u16;
    m.lf = v[4] as u16;
    m.pc = v[5] as u16;
    m.sp = v[6] as usize;
    m.break_byte = v[7] as u8;
    m.xts = v[8] as u16;
    m.psb = v[9] as u16;
    m.ptc = v[10] as u16;
    m.wdc = v[11] as u16;
    m.wp = v[12] as u16;
    m.mp = v[13] as u16;
    m.running = v[14] != 0;
    m.vmfind_hint = v[15];
    m.fp_sticky = v[16] as u16;
    m.fp_trap_mask = v[17] as u16;
    m.display_type = v[18] as u16;
    let n = r32(r)? as usize;
    if n != m.stack.len() {
        return Err(bad("stack size"));
    }
    for i in 0..n {
        let mut b = [0; 2];
        r.read_exact(&mut b)?;
        m.stack[i] = u16::from_le_bytes(b);
    }
    let mut ag = AgentState::default();
    let n = r32(r)? as usize;
    for _ in 0..n.min(256) {
        ag.clt.push(r32(r)?);
    }
    ag.complemented = r32(r)? != 0;
    for i in 0..16 {
        let mut b = [0; 2];
        r.read_exact(&mut b)?;
        ag.cursor[i] = u16::from_le_bytes(b);
    }
    let nw = r64(r)? as usize;
    let mut buf = vec![0u8; nw * 2];
    r.read_exact(&mut buf)?;
    let words: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let nm = r64(r)? as usize;
    let mut buf = vec![0u8; nm * 4];
    r.read_exact(&mut buf)?;
    let map: Vec<u32> = buf.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let mut flags = vec![0u8; nm];
    r.read_exact(&mut flags)?;
    let dfv = r32(r)?;
    let mut tail = [0u8; 8];
    r.read_exact(&mut tail)?;
    if &tail != MAGIC {
        return Err(bad("truncated OutLoad file"));
    }
    m.mem.set_raw_state(words, map, flags, dfv.checked_sub(1)).map_err(|e| bad(&e))?;
    // SUSPEND's result after a resume
    if m.sp < m.stack.len() {
        m.stack[m.sp] = 0;
        m.sp += 1;
    }
    m.saved_pc = m.pc;
    m.saved_sp = m.sp;
    m.transferred = true;
    Ok(ag)
}
