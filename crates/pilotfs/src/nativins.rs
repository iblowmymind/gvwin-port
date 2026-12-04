//! Runs Setup's own NATIVINS.DLL (from the GVWin CD) in the `x86` interpreter: the Mesa-side
//! install routines (Install*, Fetch*, InstallBootFile, SetUserSwitches, SetTimeParameters) are
//! executed exactly as GVWin Setup would, with the Watcom C runtime calls served here against
//! host files. Entry points and conventions: docs/nativins-re.md.
use crate::x86::{Cpu, Fault, Mem, EAX, EBX, ECX, EDX, ESP};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

const HEAP: u32 = 0x0040_0000;
const HEAP_SIZE: u32 = 0x0C00_0000;
const STACK: u32 = 0x1000_0000;
const STACK_SIZE: u32 = 0x0010_0000;
const RET_SENTINEL: u32 = 0x0FFF_F000;
const FILE_HANDLES: u32 = 0x0F00_0000;

/// NATIVINS internal routines (Watcom register convention).
pub mod entry {
    pub const MAKE_VOLUME: u32 = 0x5108;
    pub const INSTALL_INIT: u32 = 0x4f80;
    pub const INSTALL_FILE: u32 = 0x4d44;
    pub const INSTALL_END: u32 = 0x4b6c;
    pub const FETCH_INIT: u32 = 0x4980;
    pub const FETCH_FILE: u32 = 0x3bfc;
    pub const FETCH_FINISH: u32 = 0x41cc;
    pub const FLUSH: u32 = 0x9ef0;
    pub const CLOSE: u32 = 0x9718;
    pub const INSTALL_BOOT_FILE: u32 = 0x3434;
    pub const SET_USER_SWITCHES: u32 = 0x5cac;
    pub const SET_TIME_PARAMETERS: u32 = 0x6320;
    /// page-buffer allocator guard (1500 pages) at 0x896f
    pub const PAGE_LIMIT_CHECK: u32 = 0x896f;
}

/// Result of a call into NATIVINS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// returned normally with EAX
    Ok(u32),
    /// longjmp'ed with this error code
    Error(u32),
}

/// Load the 32-bit "MQ" image of a Watcom Win386 executable (already SZDD-expanded).
pub fn load_mq(exe: &[u8]) -> Result<Vec<u8>, String> {
    let i = exe.windows(2).skip(0x100).position(|w| w == b"MQ").ok_or("no MQ header")? + 0x100;
    let u16_at = |o: usize| u16::from_le_bytes([exe[o], exe[o + 1]]) as usize;
    let (last, pages, hdrp) = (u16_at(i + 2), u16_at(i + 4), u16_at(i + 8));
    let size = (pages - 1) * 512 + if last != 0 { last } else { 512 };
    let start = i + hdrp * 16;
    let end = (i + size).min(exe.len());
    if start >= end {
        return Err("bad MQ header".into());
    }
    Ok(exe[start..end].to_vec())
}

pub struct Nativins {
    cpu: Cpu,
    brk: u32,
    free_lists: HashMap<u32, Vec<u32>>,
    /// DOS-style names (the last path component, case-insensitive) -> host files
    pub files: HashMap<String, PathBuf>,
    open: HashMap<u32, File>,
    next_handle: u32,
    pub log: Vec<String>,
    stubs: HashMap<u32, fn(&mut Nativins) -> Result<(), Fault>>,
}

impl Nativins {
    /// `image`: the MQ image of NATIVINS.DLL. `lift_page_limit` removes the 1500-page buffer
    /// guard so that volumes above ~240 MB can be installed (docs/nativins-re.md).
    pub fn new(image: &[u8], lift_page_limit: bool) -> Result<Nativins, String> {
        let mut mem = Mem::new();
        mem.map(0, 0x10_0000);
        mem.map(HEAP, HEAP_SIZE);
        mem.map(STACK, STACK_SIZE);
        mem.map(RET_SENTINEL & !0xfff, 0x1000);
        let mut img = image.to_vec();
        if lift_page_limit {
            let o = entry::PAGE_LIMIT_CHECK as usize;
            if img.get(o..o + 5) != Some(&[0x3d, 0xdc, 0x05, 0x00, 0x00]) {
                return Err("unexpected NATIVINS version (page limit check not found)".into());
            }
            img[o..o + 5].copy_from_slice(&[0x3d, 0xff, 0xff, 0x0f, 0x00]);
        }
        mem.write(0, &img).map_err(|e| format!("{e:?}"))?;
        let mut stubs: HashMap<u32, fn(&mut Nativins) -> Result<(), Fault>> = HashMap::new();
        stubs.insert(0xb210, Nativins::malloc);
        stubs.insert(0xb2f7, Nativins::free);
        stubs.insert(0xb27c, Nativins::setjmp);
        stubs.insert(0xb2ab, Nativins::longjmp);
        stubs.insert(0xb622, Nativins::fopen);
        stubs.insert(0xb862, Nativins::fread);
        stubs.insert(0xbac8, Nativins::fwrite);
        stubs.insert(0xb6b5, Nativins::fseek);
        stubs.insert(0xb836, Nativins::ftell);
        stubs.insert(0xb34d, Nativins::fclose);
        stubs.insert(0xb31b, Nativins::fprintf);
        stubs.insert(0xb33d, Nativins::ret0);
        stubs.insert(0xba20, Nativins::memset);
        stubs.insert(0xbac3, Nativins::remove);
        Ok(Nativins {
            cpu: Cpu::new(mem),
            brk: HEAP,
            free_lists: HashMap::new(),
            files: HashMap::new(),
            open: HashMap::new(),
            next_handle: FILE_HANDLES,
            log: Vec::new(),
            stubs,
        })
    }

    /// Make `dos_name` (e.g. "GVWIN001.DSK" or "gv000001.dat") refer to a host file.
    pub fn map_file(&mut self, dos_name: &str, host: PathBuf) {
        self.files.insert(dos_name.to_ascii_lowercase(), host);
    }

    pub fn instructions(&self) -> u64 {
        self.cpu.insns
    }

    // ---- guest memory helpers
    pub fn alloc(&mut self, n: u32) -> Result<u32, Fault> {
        let n = (n + 15) & !15;
        let a = match self.free_lists.get_mut(&n).and_then(|l| l.pop()) {
            Some(a) => a,
            None => {
                if self.brk + n + 32 > HEAP + HEAP_SIZE {
                    return Err(Fault::Stop(6));
                }
                let a = self.brk + 16;
                self.brk += n + 16;
                self.cpu.mem.w32(a - 16, n)?;
                a
            }
        };
        self.cpu.mem.write(a, &vec![0u8; n as usize])?;
        Ok(a)
    }
    pub fn put_str(&mut self, s: &str) -> Result<u32, Fault> {
        let a = self.alloc(s.len() as u32 + 1)?;
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        self.cpu.mem.write(a, &b)?;
        Ok(a)
    }
    fn cstr(&mut self, mut a: u32) -> Result<String, Fault> {
        let mut s = Vec::new();
        loop {
            let c = self.cpu.mem.r8(a)?;
            if c == 0 {
                return Ok(s.iter().map(|&b| b as char).collect());
            }
            s.push(c);
            a += 1;
        }
    }

    /// Call a NATIVINS routine with register arguments and stacked arguments.
    pub fn call(&mut self, f: u32, eax: u32, edx: u32, ebx: u32, ecx: u32, stack: &[u32]) -> Result<Outcome, String> {
        let mut esp = STACK + STACK_SIZE - 0x1000;
        for &v in stack.iter().rev() {
            esp -= 4;
            self.cpu.mem.w32(esp, v).map_err(|e| format!("{e:?}"))?;
        }
        esp -= 4;
        self.cpu.mem.w32(esp, RET_SENTINEL).map_err(|e| format!("{e:?}"))?;
        self.cpu.r[ESP] = esp;
        self.cpu.r[EAX] = eax;
        self.cpu.r[EDX] = edx;
        self.cpu.r[EBX] = ebx;
        self.cpu.r[ECX] = ecx;
        self.cpu.eip = f;
        loop {
            let eip = self.cpu.eip;
            if eip == RET_SENTINEL {
                return Ok(Outcome::Ok(self.cpu.r[EAX]));
            }
            let r = if (0xb000..0xc000).contains(&eip) {
                match self.stubs.get(&eip) {
                    Some(stub) => stub(self),
                    None => {
                        self.log.push(format!("unstubbed runtime call {eip:#x}"));
                        self.cpu.step()
                    }
                }
            } else {
                self.cpu.step()
            };
            match r {
                Ok(()) => {}
                Err(Fault::Stop(code)) => return Ok(Outcome::Error(code)),
                Err(e) => return Err(format!("{e:?} at {:#x}", self.cpu.eip)),
            }
        }
    }

    // ---- C runtime stubs (Watcom register convention: eax, edx, ebx, ecx)
    fn ret(&mut self, v: Option<u32>) -> Result<(), Fault> {
        if let Some(v) = v {
            self.cpu.r[EAX] = v;
        }
        self.cpu.eip = self.cpu.pop()?;
        Ok(())
    }
    fn malloc(&mut self) -> Result<(), Fault> {
        let n = self.cpu.r[EAX];
        let a = self.alloc(n)?;
        self.ret(Some(a))
    }
    fn free(&mut self) -> Result<(), Fault> {
        let a = self.cpu.r[EAX];
        if a >= HEAP + 16 && a < self.brk {
            let n = self.cpu.mem.r32(a - 16)?;
            self.free_lists.entry(n).or_default().push(a);
        }
        self.ret(Some(0))
    }
    fn setjmp(&mut self) -> Result<(), Fault> {
        self.ret(Some(0))
    }
    fn longjmp(&mut self) -> Result<(), Fault> {
        Err(Fault::Stop(self.cpu.r[EDX]))
    }
    fn ret0(&mut self) -> Result<(), Fault> {
        self.ret(Some(0))
    }
    fn memset(&mut self) -> Result<(), Fault> {
        let (a, v, n) = (self.cpu.r[EAX], self.cpu.r[EDX] as u8, self.cpu.r[ECX]);
        self.cpu.mem.write(a, &vec![v; n as usize])?;
        self.ret(Some(a))
    }
    fn host_path(&self, name: &str) -> Option<PathBuf> {
        let base = name.rsplit(['\\', '/', ':']).next().unwrap_or(name).to_ascii_lowercase();
        self.files.get(&base).cloned()
    }
    fn fopen(&mut self) -> Result<(), Fault> {
        let name = self.cstr(self.cpu.r[EAX])?;
        let mode = self.cstr(self.cpu.r[EDX])?;
        let Some(p) = self.host_path(&name) else {
            self.log.push(format!("fopen {name} {mode}: not mapped"));
            return self.ret(Some(0));
        };
        let plus = mode.contains('+');
        let f = match mode.chars().next() {
            Some('r') => OpenOptions::new().read(true).write(plus).open(&p),
            Some('w') => OpenOptions::new().read(plus).write(true).create(true).truncate(true).open(&p),
            Some('a') => OpenOptions::new().read(plus).append(true).create(true).open(&p),
            _ => return self.ret(Some(0)),
        };
        match f {
            Ok(f) => {
                let h = self.next_handle;
                self.next_handle += 0x100;
                self.open.insert(h, f);
                self.ret(Some(h))
            }
            Err(e) => {
                self.log.push(format!("fopen {name} {mode}: {e}"));
                self.ret(Some(0))
            }
        }
    }
    fn fread(&mut self) -> Result<(), Fault> {
        let (buf, size, n, h) = (self.cpu.r[EAX], self.cpu.r[EDX], self.cpu.r[EBX], self.cpu.r[ECX]);
        let total = (size * n) as usize;
        let mut data = vec![0u8; total];
        let mut got = 0;
        if let Some(f) = self.open.get_mut(&h) {
            while got < total {
                match f.read(&mut data[got..]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => got += k,
                }
            }
        }
        self.cpu.mem.write(buf, &data[..got])?;
        self.ret(Some(if size != 0 { (got as u32) / size } else { 0 }))
    }
    fn fwrite(&mut self) -> Result<(), Fault> {
        let (buf, size, n, h) = (self.cpu.r[EAX], self.cpu.r[EDX], self.cpu.r[EBX], self.cpu.r[ECX]);
        let mut data = vec![0u8; (size * n) as usize];
        self.cpu.mem.read(buf, &mut data)?;
        let ok = self.open.get_mut(&h).map(|f| f.write_all(&data).is_ok()).unwrap_or(false);
        self.ret(Some(if ok { n } else { 0 }))
    }
    fn fseek(&mut self) -> Result<(), Fault> {
        let (h, off, whence) = (self.cpu.r[EAX], self.cpu.r[EDX] as i32 as i64, self.cpu.r[EBX]);
        let pos = match whence {
            0 => SeekFrom::Start(off as u64),
            1 => SeekFrom::Current(off),
            _ => SeekFrom::End(off),
        };
        let ok = self.open.get_mut(&h).map(|f| f.seek(pos).is_ok()).unwrap_or(false);
        self.ret(Some(if ok { 0 } else { u32::MAX }))
    }
    fn ftell(&mut self) -> Result<(), Fault> {
        let h = self.cpu.r[EAX];
        let p = self.open.get_mut(&h).and_then(|f| f.stream_position().ok()).unwrap_or(0);
        self.ret(Some(p as u32))
    }
    fn fclose(&mut self) -> Result<(), Fault> {
        let h = self.cpu.r[EAX];
        if let Some(mut f) = self.open.remove(&h) {
            let _ = f.flush();
        }
        self.ret(Some(0))
    }
    fn fprintf(&mut self) -> Result<(), Fault> {
        let fmt = self.cpu.mem.r32(self.cpu.r[ESP] + 8)?;
        let s = self.cstr(fmt)?;
        self.log.push(format!("printf: {s}"));
        self.ret(Some(0))
    }
    fn remove(&mut self) -> Result<(), Fault> {
        let name = self.cstr(self.cpu.r[EAX])?;
        if let Some(p) = self.host_path(&name) {
            let _ = std::fs::remove_file(p);
        }
        self.ret(Some(0))
    }
}
