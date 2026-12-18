//! Runs 16-bit Windows DLLs: GVWin's document conversion (MSLINK.EXE) called the Mastersoft
//! Word-For-Word filters (W4WnnF.DLL / W4WnnT.DLL) and AUTOREC.DLL, 16-bit NE libraries written
//! for Windows 3.1 with inline x87 code (docs/mslink-re.md). This crate loads them into a
//! 16-bit protected-mode machine (cpu.rs, fpu.rs, mem.rs, ne.rs) and provides the KERNEL, USER,
//! GDI and KEYBOARD functions and the DOS services (INT 21h / DOS3Call) they use; drive C: is
//! a host directory.
pub mod cpu;
pub mod fpu;
pub mod mem;
pub mod ne;
mod kernel;

use cpu::{Cpu, Fault, AX, BP, CS, DI, DS, DX, ES, SI, SP, SS};
use mem::Mem;
use ne::Ne;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Module {
    pub ne: Ne,
    pub path: PathBuf,
    /// selector of each segment
    pub sels: Vec<u16>,
    /// hInstance (the automatic data segment's selector, else the first segment's)
    pub hinst: u16,
    pub usage: u32,
}

/// A function provided by this crate (an import of a loaded module).
#[derive(Clone, Debug)]
pub struct Api {
    pub module: String,
    pub ordinal: u16,
    pub name: String,
}

/// A host function a 16-bit program can call through a far pointer (e.g. a callback MSLINK
/// passed to the filters): receives the machine and the bytes of arguments on the stack.
pub type HostFn = Box<dyn FnMut(&mut Machine) -> u32>;

pub struct Machine {
    pub mem: Mem,
    pub cpu: Cpu,
    pub modules: Vec<Module>,
    pub apis: Vec<Api>,
    thunk_sel: u16,
    ret_sel: u16,
    depth: u16,
    /// host callbacks: (pascal argument bytes, function)
    host_fns: Vec<(u16, Option<HostFn>)>,
    host_sel: u16,
    /// directory drive C: stands for
    pub drive_c: PathBuf,
    /// current directory on C: (DOS form, no drive, no leading backslash)
    pub cwd: String,
    /// where LoadLibrary looks for DLLs
    pub dll_dirs: Vec<PathBuf>,
    pub(crate) files: HashMap<u16, std::fs::File>,
    pub(crate) globals: HashMap<u16, (u32, u32, usize)>,
    pub(crate) env_sel: u16,
    pub(crate) dta: u32,
    pub(crate) find: Option<(Vec<(String, u64, bool)>, usize)>,
    pub(crate) stack_save: Vec<(u16, u16)>,
    /// stop after this many instructions (runaway guard)
    pub budget: u64,
    pub trace: bool,
    pub log: Vec<String>,
    /// with `trace`: the last instruction addresses
    pub ring: std::collections::VecDeque<(u16, u16)>,
}

impl Machine {
    pub fn new(drive_c: &Path) -> Machine {
        let mut mem = Mem::new();
        let tb = mem.alloc_linear(0x10000).unwrap();
        let thunk_sel = mem.new_selector(tb, 0xffff);
        let rb = mem.alloc_linear(0x10000).unwrap();
        let ret_sel = mem.new_selector(rb, 0xffff);
        let hb = mem.alloc_linear(0x10000).unwrap();
        let host_sel = mem.new_selector(hb, 0xffff);
        let mut m = Machine {
            mem,
            cpu: Cpu::default(),
            modules: Vec::new(),
            apis: Vec::new(),
            thunk_sel,
            ret_sel,
            depth: 0,
            host_fns: Vec::new(),
            host_sel,
            drive_c: drive_c.to_path_buf(),
            cwd: String::new(),
            dll_dirs: Vec::new(),
            files: HashMap::new(),
            globals: HashMap::new(),
            env_sel: 0,
            dta: 0,
            find: None,
            stack_save: Vec::new(),
            budget: 4_000_000_000,
            trace: std::env::var_os("WIN16_TRACE").is_some(),
            log: Vec::new(),
            ring: std::collections::VecDeque::new(),
        };
        // the environment block and a task stack (the caller's stack: 64 KB)
        let env = b"PATH=C:\\\0TEMP=C:\\\0TMP=C:\\\0\0";
        let eb = m.mem.alloc_linear(256).unwrap();
        m.mem.write_bytes(eb, env);
        m.env_sel = m.mem.new_selector(eb, 255);
        let sb = m.mem.alloc_linear(0x10000).unwrap();
        let ss = m.mem.new_selector(sb, 0xffff);
        m.cpu.seg[SS] = ss;
        m.cpu.set16(SP, 0xfffe);
        let db = m.mem.alloc_linear(256).unwrap();
        m.dta = (m.mem.new_selector(db, 255) as u32) << 16;
        m
    }

    /// A far pointer calling `f` (Pascal convention, `arg_bytes` of arguments).
    pub fn host_function(&mut self, arg_bytes: u16, f: HostFn) -> u32 {
        self.host_fns.push((arg_bytes, Some(f)));
        ((self.host_sel as u32) << 16) | (self.host_fns.len() - 1) as u32
    }

    // ------------------------------------------------------------------ loading
    fn find_dll(&self, name: &str) -> Option<PathBuf> {
        let base = name.rsplit(['\\', '/', ':']).next().unwrap_or(name);
        let base = if base.contains('.') { base.to_string() } else { format!("{base}.DLL") };
        for d in &self.dll_dirs {
            if let Ok(rd) = read_dir(d) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().eq_ignore_ascii_case(&base) {
                        return Some(e.path());
                    }
                }
            }
        }
        None
    }

    fn module_by_name(&self, name: &str) -> Option<usize> {
        let stem = name.rsplit(['\\', '/', ':']).next().unwrap_or(name);
        let stem = stem.split('.').next().unwrap_or(stem);
        self.modules.iter().position(|m| m.ne.name.eq_ignore_ascii_case(stem))
    }

    pub fn module_by_handle(&self, h: u16) -> Option<usize> {
        if h == 0 {
            return None;
        }
        self.modules.iter().position(|m| m.hinst == h || m.sels.contains(&h) || m.sels.contains(&(h | 7)))
    }

    /// An API thunk for an import.
    fn thunk(&mut self, module: &str, ordinal: u16, name: &str) -> u32 {
        let module = module.to_ascii_uppercase();
        let ordinal = if ordinal == 0 { kernel::ordinal_of(&module, name).unwrap_or(0) } else { ordinal };
        let i = match self.apis.iter().position(|a| a.module == module && a.ordinal == ordinal) {
            Some(i) => i,
            None => {
                self.apis.push(Api { module, ordinal, name: name.to_string() });
                self.apis.len() - 1
            }
        };
        ((self.thunk_sel as u32) << 16) | i as u32
    }

    /// LoadLibrary: load (or find) a DLL, run its initialization; returns the module index.
    pub fn load(&mut self, name: &str) -> Result<usize, String> {
        if let Some(i) = self.module_by_name(name) {
            self.modules[i].usage += 1;
            return Ok(i);
        }
        let path = self.find_dll(name).ok_or_else(|| format!("{name}: not found"))?;
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ne = Ne::parse(&data)?;
        // segments
        let mut sels = Vec::new();
        for (i, s) in ne.segments.iter().enumerate() {
            let auto = ne.autodata as usize == i + 1;
            // the automatic data segment gets all of 64 KB: the local heap grows in it
            let size = if auto { 0x10000 } else { s.alloc.max(16) };
            let b = self.mem.alloc_linear(size).ok_or("out of memory")?;
            self.mem.write_bytes(b, &s.data);
            sels.push(self.mem.new_selector(b, size - 1));
        }
        let hinst = if ne.autodata > 0 { sels[ne.autodata as usize - 1] } else { sels.first().copied().unwrap_or(0) };
        self.modules.push(Module { ne, path, sels: sels.clone(), hinst, usage: 1 });
        let idx = self.modules.len() - 1;
        // relocations
        for si in 0..self.modules[idx].ne.segments.len() {
            let relocs = self.modules[idx].ne.segments[si].relocs.clone();
            let base = self.mem.base(sels[si]);
            for r in relocs {
                let target: u32 = match r.kind & 3 {
                    0 => {
                        if r.a == 0xff {
                            match self.modules[idx].ne.entries.get(&r.b) {
                                Some(&(s, o)) => ((sels[s as usize - 1] as u32) << 16) | o as u32,
                                None => 0,
                            }
                        } else {
                            ((sels[r.a as usize - 1] as u32) << 16) | r.b as u32
                        }
                    }
                    1 | 2 => {
                        let mname = self.modules[idx].ne.modules.get(r.a as usize - 1).cloned().unwrap_or_default();
                        let (ord, fname) = if r.kind & 3 == 1 { (r.b, String::new()) } else { (0, self.modules[idx].ne.import_name(r.b)) };
                        self.resolve(&mname, ord, &fname)?
                    }
                    _ => 0,
                };
                let additive = r.kind & 4 != 0;
                let mut off = r.offset;
                let mut guard = 0;
                loop {
                    let a = base + off as u32;
                    let next = self.mem.rw(a);
                    match r.src {
                        0 => {
                            let v = if additive { self.mem.rb(a).wrapping_add(target as u8) } else { target as u8 };
                            self.mem.wb(a, v);
                        }
                        2 => self.mem.ww(a, if additive { next.wrapping_add((target >> 16) as u16) } else { (target >> 16) as u16 }),
                        3 => {
                            if additive {
                                let o = self.mem.rw(a).wrapping_add(target as u16);
                                self.mem.ww(a, o);
                                self.mem.ww(a + 2, (target >> 16) as u16);
                            } else {
                                self.mem.wd(a, target);
                            }
                        }
                        5 => self.mem.ww(a, if additive { next.wrapping_add(target as u16) } else { target as u16 }),
                        _ => {}
                    }
                    guard += 1;
                    if additive || next == 0xffff || guard > 10000 {
                        break;
                    }
                    off = next;
                }
            }
        }
        // exports that use the data segment: the loader turns their prologue `mov ax, ds; nop`
        // (or `push ds; pop ax; nop`) into `mov ax, <data selector>`
        if self.modules[idx].ne.autodata > 0 {
            for ord in self.modules[idx].ne.shared_data.clone() {
                if let Some(&(s, o)) = self.modules[idx].ne.entries.get(&ord) {
                    let a = self.mem.base(sels[s as usize - 1]) + o as u32;
                    let b = self.mem.read_bytes(a, 3);
                    if b == [0x8c, 0xd8, 0x90] || b == [0x1e, 0x58, 0x90] {
                        self.mem.write_bytes(a, &[0xb8, hinst as u8, (hinst >> 8) as u8]);
                    }
                }
            }
        }
        // initialization: DS = automatic data, DI = hInstance, CX = local heap size
        let (cs, ip) = (self.modules[idx].ne.entry_cs, self.modules[idx].ne.entry_ip);
        if cs != 0 {
            let ds = if self.modules[idx].ne.autodata > 0 { hinst } else { 0 };
            let heap = self.modules[idx].ne.heap;
            let entry = ((sels[cs as usize - 1] as u32) << 16) | ip as u32;
            let saved = self.cpu.clone();
            self.cpu.seg[DS] = ds;
            self.cpu.seg[ES] = 0;
            self.cpu.set16(DI, hinst);
            self.cpu.set16(cpu::CX, heap);
            self.cpu.set16(SI, 0);
            let r = self.call_regs(entry);
            let ok = r.as_ref().map(|v| *v & 0xffff != 0).unwrap_or(false);
            let (ss, sp) = (saved.seg[SS], saved.r[SP]);
            self.cpu = saved;
            self.cpu.seg[SS] = ss;
            self.cpu.r[SP] = sp;
            r?;
            if !ok {
                return Err(format!("{name}: initialization failed"));
            }
        }
        Ok(idx)
    }

    fn resolve(&mut self, module: &str, ordinal: u16, name: &str) -> Result<u32, String> {
        let up = module.to_ascii_uppercase();
        if ["KERNEL", "USER", "GDI", "KEYBOARD", "SOUND", "WIN87EM", "SHELL", "COMMDLG", "MMSYSTEM", "TOOLHELP", "LZEXPAND", "VER"].contains(&up.as_str()) {
            // constants KERNEL exports as absolute values
            if up == "KERNEL" {
                let ord = if ordinal == 0 { kernel::ordinal_of(&up, name).unwrap_or(0) } else { ordinal };
                match ord {
                    113 => return Ok(3),        // __AHSHIFT
                    114 => return Ok(8),        // __AHINCR
                    178 => return Ok(0x0425),   // __WINFLAGS: protected mode, 386, enhanced, coprocessor
                    _ => {}
                }
            }
            return Ok(self.thunk(&up, ordinal, name));
        }
        let i = self.load(module)?;
        self.proc_address(i, ordinal, name).ok_or_else(|| format!("{module}.{ordinal}{name}: no such entry"))
    }

    /// GetProcAddress.
    pub fn proc_address(&self, idx: usize, ordinal: u16, name: &str) -> Option<u32> {
        let m = &self.modules[idx];
        let ord = if ordinal != 0 { ordinal } else { *m.ne.names.get(&name.to_ascii_uppercase())? };
        let &(s, o) = m.ne.entries.get(&ord)?;
        Some(((m.sels[s as usize - 1] as u32) << 16) | o as u32)
    }

    // ------------------------------------------------------------------ running
    /// Call a far procedure with the registers as they are (DLL initialization); returns DX:AX.
    fn call_regs(&mut self, target: u32) -> Result<u32, String> {
        self.depth += 1;
        let marker = self.depth;
        let ret = self.ret_sel;
        self.cpu.push16(&mut self.mem, ret);
        self.cpu.push16(&mut self.mem, marker);
        self.cpu.far_jump(&self.mem, (target >> 16) as u16, target as u16).map_err(|e| format!("{e:?}"))?;
        let r = self.run(marker);
        self.depth -= 1;
        r
    }

    /// Call a Pascal far procedure: `args` are 16-bit words in the order the procedure
    /// declares them (pushed first to last); returns DX:AX.
    pub fn call(&mut self, target: u32, args: &[u16]) -> Result<u32, String> {
        for &a in args {
            self.cpu.push16(&mut self.mem, a);
        }
        self.call_regs(target)
    }

    fn run(&mut self, marker: u16) -> Result<u32, String> {
        loop {
            let cs = self.cpu.seg[CS];
            if cs == self.ret_sel {
                if self.cpu.ip == marker {
                    return Ok(((self.cpu.r[DX] & 0xffff) << 16) | (self.cpu.r[AX] & 0xffff));
                }
                return Err(format!("returned to an outer call ({}) inside call {marker}", self.cpu.ip));
            }
            if cs == self.thunk_sel {
                let i = self.cpu.ip as usize;
                let api = self.apis.get(i).cloned().ok_or("bad thunk")?;
                kernel::call_api(self, &api)?;
                continue;
            }
            if cs == self.host_sel {
                let i = self.cpu.ip as usize;
                let (bytes, f) = self.host_fns.get_mut(i).map(|(b, f)| (*b, f.take())).ok_or("bad host function")?;
                let mut f = f.ok_or("host function re-entered")?;
                let v = f(self);
                self.host_fns[i].1 = Some(f);
                self.cpu.set16(AX, v as u16);
                self.cpu.set16(DX, (v >> 16) as u16);
                self.ret_far(bytes)?;
                continue;
            }
            if self.cpu.insns > self.budget {
                return Err("instruction budget exhausted".into());
            }
            if self.trace {
                if self.ring.len() >= 4096 {
                    self.ring.pop_front();
                }
                self.ring.push_back((self.cpu.seg[CS], self.cpu.ip));
            }
            match self.cpu.step(&mut self.mem) {
                Ok(()) => {}
                Err(Fault::Int(0x21)) => kernel::dos(self)?,
                Err(Fault::Int(n)) => {
                    // other software interrupts (BIOS, the FP emulator's): nothing to do
                    if self.trace {
                        self.log.push(format!("int {n:#x} ignored"));
                    }
                }
                Err(e) => {
                    return Err(format!("{e:x?} at {:04x}:{:04x} (module {})", self.cpu.seg[CS], self.cpu.ip, self.module_by_handle(self.cpu.seg[CS]).map(|i| self.modules[i].ne.name.clone()).unwrap_or_default()))
                }
            }
        }
    }

    /// Return from a far call, removing `bytes` of arguments (RETF n).
    pub(crate) fn ret_far(&mut self, bytes: u16) -> Result<(), String> {
        let ip = self.cpu.pop16(&self.mem);
        let cs = self.cpu.pop16(&self.mem);
        let sp = self.cpu.sp().wrapping_add(bytes);
        self.cpu.set16(SP, sp);
        self.cpu.far_jump(&self.mem, cs, ip).map_err(|e| format!("{e:?}"))
    }

    /// Pascal arguments of the current far call: sizes (2 or 4) in declaration order.
    pub(crate) fn pascal(&self, sizes: &[u16]) -> Vec<u32> {
        let total: u16 = sizes.iter().sum();
        let base = self.mem.lin(self.cpu.seg[SS], self.cpu.sp().wrapping_add(4));
        let mut off = total;
        sizes
            .iter()
            .map(|&s| {
                off -= s;
                if s == 4 {
                    self.mem.rd(base + off as u32)
                } else {
                    self.mem.rw(base + off as u32) as u32
                }
            })
            .collect()
    }

    // ------------------------------------------------------------------ memory helpers
    /// Copy bytes into a new global block; returns its selector.
    pub fn alloc_bytes(&mut self, b: &[u8]) -> u16 {
        let size = (b.len() as u32).max(16);
        let base = self.mem.alloc_linear(size).unwrap();
        self.mem.write_bytes(base, b);
        let sel = self.mem.new_selector(base, size - 1);
        self.globals.insert(sel, (base, size, 1));
        sel
    }

    /// A NUL-terminated string in a new global block, as a far pointer.
    pub fn alloc_str(&mut self, s: &str) -> u32 {
        let mut b: Vec<u8> = s.bytes().collect();
        b.push(0);
        (self.alloc_bytes(&b) as u32) << 16
    }

    pub fn free_block(&mut self, sel: u16) {
        if let Some((base, size, n)) = self.globals.remove(&sel) {
            self.mem.free_linear(base, size);
            for k in 0..n {
                self.mem.free_selector(sel + 8 * k as u16);
            }
        }
    }

    // ------------------------------------------------------------------ DOS paths
    /// Host path for a DOS path (drive C: is `drive_c`, matched without regard to case).
    pub fn host_path(&self, dos: &str) -> PathBuf {
        let mut p = dos.replace('/', "\\");
        if p.len() >= 2 && p.as_bytes()[1] == b':' {
            p = p[2..].to_string();
        } else if !p.starts_with('\\') {
            p = format!("{}\\{p}", self.cwd);
        }
        let mut cur = self.drive_c.clone();
        let parts: Vec<&str> = p.split('\\').filter(|s| !s.is_empty() && *s != ".").collect();
        for (i, part) in parts.iter().enumerate() {
            if *part == ".." {
                if cur != self.drive_c {
                    cur.pop();
                }
                continue;
            }
            let found = read_dir(&cur).ok().and_then(|rd| rd.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part)).map(|e| e.file_name()));
            match found {
                Some(n) => cur.push(n),
                None => cur.push(if i + 1 == parts.len() { part.to_string() } else { part.to_ascii_uppercase() }),
            }
        }
        cur
    }

    pub(crate) fn sp_frame(&self) -> (u16, u16, u16, u16, u16) {
        (self.cpu.sp(), self.cpu.r[BP] as u16, self.cpu.r[SI] as u16, self.cpu.r[DI] as u16, self.cpu.seg[DS])
    }
}

/// `std::fs::read_dir` on an absolute path: on UEFI, std opens a directory only by its full
/// device path (`PciRoot(..)/\GVWIN`), while files open as `\GVWIN\X` too.
pub fn read_dir(p: &Path) -> std::io::Result<std::fs::ReadDir> {
    match std::path::absolute(p) {
        Ok(a) => std::fs::read_dir(a),
        Err(_) => std::fs::read_dir(p),
    }
}
