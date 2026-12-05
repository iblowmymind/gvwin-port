//! The Windows 3.1 functions and DOS services the filter DLLs call.
use crate::cpu::{AX, BP, BX, CF, CX, DI, DS, DX, ES, SI, SP, SS};
use crate::{Api, Machine};
use std::io::{Read, Seek, SeekFrom, Write};

/// Ordinals for imports by name (rare for the system DLLs).
pub fn ordinal_of(module: &str, name: &str) -> Option<u16> {
    let n = name.to_ascii_uppercase();
    let t: &[(&str, u16)] = match module {
        "KERNEL" => &[("__AHSHIFT", 113), ("__AHINCR", 114), ("__WINFLAGS", 178), ("DOS3CALL", 102), ("GETVERSION", 3)],
        _ => &[],
    };
    t.iter().find(|(s, _)| *s == n).map(|(_, o)| *o)
}

fn set_dxax(m: &mut Machine, v: u32) {
    m.cpu.set16(AX, v as u16);
    m.cpu.set16(DX, (v >> 16) as u16);
}

fn put_str(m: &mut Machine, p: u32, s: &str, max: usize) -> usize {
    let a = m.mem.far(p);
    let b: Vec<u8> = s.bytes().take(max.saturating_sub(1)).collect();
    m.mem.write_bytes(a, &b);
    m.mem.wb(a + b.len() as u32, 0);
    b.len()
}

fn dos_name(m: &Machine, p: std::path::PathBuf) -> String {
    let rel = p.strip_prefix(&m.drive_c).map(|r| r.to_string_lossy().replace('/', "\\")).unwrap_or_default();
    format!("C:\\{}", rel.to_ascii_uppercase())
}

/// A Windows API thunk was called: run it and return to the caller.
pub fn call_api(m: &mut Machine, api: &Api) -> Result<(), String> {
    if m.trace {
        let args: Vec<String> = (0..6).map(|k| format!("{:04x}", m.mem.rw(m.mem.lin(m.cpu.seg[SS], m.cpu.sp().wrapping_add(4 + 2 * k))))).collect();
        let ret = m.mem.rd(m.mem.lin(m.cpu.seg[SS], m.cpu.sp()));
        m.log.push(format!("{}.{} {} from {:04x}:{:04x} ds={:04x} [{}]", api.module, api.ordinal, api.name, ret >> 16, ret & 0xffff, m.cpu.seg[DS], args.join(" ")));
    }
    let key = (api.module.as_str(), api.ordinal);
    // register-based services first (no Pascal frame)
    match key {
        ("KERNEL", 102) => {
            dos(m)?;
            return m.ret_far(0);
        }
        ("KERNEL", 91) => {
            // InitTask (applications only)
            m.cpu.set16(AX, 1);
            return m.ret_far(0);
        }
        _ => {}
    }
    let (bytes, v): (u16, u32) = match key {
        // ------------------------------------------------------------- KERNEL
        ("KERNEL", 1) => return Err(format!("FatalExit({})", m.pascal(&[2])[0])),
        ("KERNEL", 137) => {
            let a = m.pascal(&[2, 4]);
            return Err(format!("FatalAppExit: {}", m.mem.cstr(a[1])));
        }
        ("KERNEL", 3) => (0, 0x0500_0a03),
        ("KERNEL", 4) => {
            let a = m.pascal(&[2, 2, 2]);
            let seg = if a[0] == 0 { m.cpu.seg[DS] } else { a[0] as u16 };
            let (start, end) = if a[1] == 0 {
                // pEnd is the heap's size; it follows the segment's initialized data
                let used = m.module_by_handle(seg).and_then(|i| m.modules[i].ne.segments.get(m.modules[i].ne.autodata.max(1) as usize - 1).map(|s| s.alloc)).unwrap_or(0x100);
                (((used + 15) & !15).min(0xff00) as u16, 0xfff0)
            } else {
                (a[1] as u16, a[2] as u16)
            };
            local_init(m, seg, start, end.max(start + 64));
            (6, 1)
        }
        ("KERNEL", 5) => {
            let a = m.pascal(&[2, 2]);
            (4, local_alloc(m, a[0] as u16, a[1] as u16) as u32)
        }
        ("KERNEL", 6) => {
            let a = m.pascal(&[2, 2, 2]);
            (6, local_realloc(m, a[0] as u16, a[1] as u16, a[2] as u16) as u32)
        }
        ("KERNEL", 7) => {
            let h = m.pascal(&[2])[0] as u16;
            local_free(m, h);
            (2, 0)
        }
        ("KERNEL", 8) => {
            let h = m.pascal(&[2])[0] as u16;
            (2, local_ptr(m, h) as u32)
        }
        ("KERNEL", 9) => (2, 0),
        ("KERNEL", 10) => {
            let h = m.pascal(&[2])[0] as u16;
            let p = local_ptr(m, h);
            (2, local_size(m, p) as u32)
        }
        ("KERNEL", 11) => (2, m.pascal(&[2])[0]),
        ("KERNEL", 12) => (2, 0),
        ("KERNEL", 13) => (2, 0x8000),
        ("KERNEL", 15) => {
            let a = m.pascal(&[2, 4]);
            (6, global_alloc(m, a[0] as u16, a[1]) as u32)
        }
        ("KERNEL", 16) => {
            let a = m.pascal(&[2, 4, 2]);
            (8, global_realloc(m, a[0] as u16, a[1], a[2] as u16) as u32)
        }
        ("KERNEL", 17) => {
            let h = m.pascal(&[2])[0] as u16;
            m.free_block(h);
            (2, 0)
        }
        ("KERNEL", 18) => {
            let h = m.pascal(&[2])[0] as u16;
            (2, if m.mem.valid(h) { (h as u32) << 16 } else { 0 })
        }
        ("KERNEL", 19) | ("KERNEL", 22) | ("KERNEL", 24) | ("KERNEL", 198) => (2, 0),
        ("KERNEL", 20) => {
            let h = m.pascal(&[2])[0] as u16;
            // a module's segments are 64 KB here; Windows reported their real size, below that
            (2, m.globals.get(&h).map(|g| g.1).unwrap_or_else(|| m.mem.desc.get(crate::mem::sel_index(h)).map(|d| (d.limit + 1).min(0xfff0)).unwrap_or(0)))
        }
        ("KERNEL", 21) | ("KERNEL", 159) => {
            let s = m.pascal(&[2])[0];
            (2, s << 16 | s)
        }
        ("KERNEL", 23) | ("KERNEL", 197) => (2, m.pascal(&[2])[0]),
        ("KERNEL", 25) => (4, 0x0080_0000),
        ("KERNEL", 29) | ("KERNEL", 117) => (0, 0),
        ("KERNEL", 30) => (2, 0),
        ("KERNEL", 36) => (0, 0x1000),
        ("KERNEL", 47) => {
            let a = m.pascal(&[4]);
            let n = m.mem.cstr(a[0]);
            (4, m.module_by_name_pub(&n).map(|i| m.modules[i].hinst as u32).unwrap_or(0))
        }
        ("KERNEL", 48) => {
            let h = m.pascal(&[2])[0] as u16;
            (2, m.module_by_handle(h).map(|i| m.modules[i].usage).unwrap_or(0))
        }
        ("KERNEL", 49) => {
            let a = m.pascal(&[2, 4, 2]);
            let name = match m.module_by_handle(a[0] as u16) {
                Some(i) => format!("C:\\{}", m.modules[i].path.file_name().map(|f| f.to_string_lossy().to_ascii_uppercase()).unwrap_or_default()),
                None => "C:\\MSLINK.EXE".into(),
            };
            (8, put_str(m, a[1], &name, a[2] as usize) as u32)
        }
        ("KERNEL", 50) => {
            let a = m.pascal(&[2, 4]);
            let (ord, name) = if a[1] >> 16 == 0 { (a[1] as u16, String::new()) } else { (0, m.mem.cstr(a[1])) };
            let v = m.module_by_handle(a[0] as u16).and_then(|i| m.proc_address(i, ord, &name)).unwrap_or(0);
            (6, v)
        }
        ("KERNEL", 51) => (6, m.pascal(&[4, 2])[0]),
        ("KERNEL", 52) => (4, 0),
        ("KERNEL", 55) => {
            // Catch: ip, cs, sp, bp, si, di, ds, -, ss
            let p = m.pascal(&[4])[0];
            let a = m.mem.far(p);
            let ret_ip = m.mem.rw(m.mem.lin(m.cpu.seg[SS], m.cpu.sp()));
            let ret_cs = m.mem.rw(m.mem.lin(m.cpu.seg[SS], m.cpu.sp().wrapping_add(2)));
            let (sp, bp, si, di, ds) = m.sp_frame();
            for (k, v) in [ret_ip, ret_cs, sp.wrapping_add(8), bp, si, di, ds, 0, m.cpu.seg[SS]].iter().enumerate() {
                m.mem.ww(a + 2 * k as u32, *v);
            }
            (4, 0)
        }
        ("KERNEL", 56) => {
            let a = m.pascal(&[4, 2]);
            let b = m.mem.far(a[0]);
            let w = |k: u32| m.mem.rw(b + 2 * k);
            let (ip, cs, sp, bp, si, di, ds, ss) = (w(0), w(1), w(2), w(3), w(4), w(5), w(6), w(8));
            m.cpu.seg[SS] = ss;
            m.cpu.set16(SP, sp);
            m.cpu.set16(BP, bp);
            m.cpu.set16(SI, si);
            m.cpu.set16(DI, di);
            m.cpu.seg[DS] = ds;
            m.cpu.set16(AX, a[1] as u16);
            m.cpu.far_jump(&m.mem, cs, ip).map_err(|e| format!("{e:?}"))?;
            return Ok(());
        }
        ("KERNEL", 57) => (10, m.pascal(&[4, 4, 2])[2]),
        ("KERNEL", 58) => {
            let a = m.pascal(&[4, 4, 4, 4, 2]);
            let d = m.mem.cstr(a[2]);
            (18, put_str(m, a[3], &d, a[4] as usize) as u32)
        }
        ("KERNEL", 59) => (12, 1),
        ("KERNEL", 127) => (14, m.pascal(&[4, 4, 2, 4])[2]),
        ("KERNEL", 128) => {
            let a = m.pascal(&[4, 4, 4, 4, 2, 4]);
            let d = m.mem.cstr(a[2]);
            (22, put_str(m, a[3], &d, a[4] as usize) as u32)
        }
        ("KERNEL", 129) => (16, 1),
        ("KERNEL", 60) => {
            let a = m.pascal(&[2, 4, 4]);
            (10, find_resource(m, a[0] as u16, a[1], a[2]))
        }
        ("KERNEL", 61) => {
            let a = m.pascal(&[2, 2]);
            (4, load_resource(m, a[0] as u16, a[1] as u16) as u32)
        }
        ("KERNEL", 62) => {
            let h = m.pascal(&[2])[0];
            (2, h << 16)
        }
        ("KERNEL", 63) => (2, 0),
        ("KERNEL", 65) => {
            let a = m.pascal(&[2, 2]);
            let size = resource(m, a[0] as u16, a[1] as u16).map(|r| r.len() as u32).unwrap_or(0);
            (4, size)
        }
        ("KERNEL", 81) => {
            let h = m.pascal(&[2])[0] as u16;
            (2, if m.files.remove(&h).is_some() { 0 } else { 0xffff })
        }
        ("KERNEL", 82) | ("KERNEL", 349) => {
            let a = if key.1 == 82 { m.pascal(&[2, 4, 2]) } else { m.pascal(&[2, 4, 4]) };
            let n = file_read(m, a[0] as u16, a[1], a[2]);
            (if key.1 == 82 { 8 } else { 10 }, n)
        }
        ("KERNEL", 86) | ("KERNEL", 350) => {
            let a = if key.1 == 86 { m.pascal(&[2, 4, 2]) } else { m.pascal(&[2, 4, 4]) };
            let n = file_write(m, a[0] as u16, a[1], a[2]);
            (if key.1 == 86 { 8 } else { 10 }, n)
        }
        ("KERNEL", 83) => {
            let a = m.pascal(&[4, 2]);
            let p = m.mem.cstr(a[0]);
            (6, open_file(m, &p, 2, true).unwrap_or(0xffff) as u32)
        }
        ("KERNEL", 85) => {
            let a = m.pascal(&[4, 2]);
            let p = m.mem.cstr(a[0]);
            (6, open_file(m, &p, (a[1] & 3) as u8, false).unwrap_or(0xffff) as u32)
        }
        ("KERNEL", 84) => {
            let a = m.pascal(&[2, 4, 2]);
            let r = file_seek(m, a[0] as u16, a[1] as i32 as i64, a[2] as u8);
            (8, r.map(|p| p as u32).unwrap_or(0xffff_ffff))
        }
        ("KERNEL", 87) | ("USER", 430) | ("USER", 471) => {
            let a = m.pascal(&[4, 4]);
            let (x, y) = (m.mem.cstr(a[0]), m.mem.cstr(a[1]));
            let o = if key.1 == 471 { x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) } else { x.cmp(&y) };
            (8, o as i16 as u16 as u32)
        }
        ("KERNEL", 88) => {
            let a = m.pascal(&[4, 4]);
            let s = m.mem.cstr(a[1]);
            put_str(m, a[0], &s, s.len() + 1);
            (8, a[0])
        }
        ("KERNEL", 89) => {
            let a = m.pascal(&[4, 4]);
            let s = m.mem.cstr(a[0]) + &m.mem.cstr(a[1]);
            put_str(m, a[0], &s, s.len() + 1);
            (8, a[0])
        }
        ("KERNEL", 90) => {
            let p = m.pascal(&[4])[0];
            (4, m.mem.cstr(p).len() as u32)
        }
        ("KERNEL", 353) => {
            let a = m.pascal(&[4, 4, 2]);
            let s = m.mem.cstr(a[1]);
            put_str(m, a[0], &s, a[2] as usize);
            (10, a[0])
        }
        ("KERNEL", 92) => (2, b'C' as u32),
        ("KERNEL", 95) => {
            let p = m.pascal(&[4])[0];
            let n = m.mem.cstr(p);
            let h = match m.load(&n) {
                Ok(i) => m.modules[i].hinst as u32,
                Err(e) => {
                    m.log.push(format!("LoadLibrary {n}: {e}"));
                    2
                }
            };
            (4, h)
        }
        ("KERNEL", 96) => {
            let h = m.pascal(&[2])[0] as u16;
            if let Some(i) = m.module_by_handle(h) {
                m.modules[i].usage = m.modules[i].usage.saturating_sub(1);
            }
            (2, 0)
        }
        ("KERNEL", 97) => {
            let a = m.pascal(&[2, 4, 2, 4]);
            let prefix = m.mem.cstr(a[1]);
            let mut n = if a[2] != 0 { a[2] } else { 1 };
            let name = loop {
                let nm = format!("C:\\~{}{:04X}.TMP", &prefix.chars().take(3).collect::<String>(), n & 0xffff);
                if a[2] != 0 || !m.host_path(&nm).exists() {
                    break nm;
                }
                n += 1;
            };
            if a[2] == 0 {
                let _ = std::fs::File::create(m.host_path(&name));
            }
            put_str(m, a[3], &name, 144);
            (12, n & 0xffff)
        }
        ("KERNEL", 107) => (2, 0),
        ("KERNEL", 108) => {
            // SwitchStackTo(seg, sp, top): continue on the new stack
            let a = m.pascal(&[2, 2, 2]);
            let ip = m.cpu.pop16(&m.mem);
            let cs = m.cpu.pop16(&m.mem);
            let sp = m.cpu.sp().wrapping_add(6);
            m.stack_save.push((m.cpu.seg[SS], sp));
            m.cpu.seg[SS] = a[0] as u16;
            m.cpu.set16(SP, a[1] as u16);
            m.cpu.far_jump(&m.mem, cs, ip).map_err(|e| format!("{e:?}"))?;
            return Ok(());
        }
        ("KERNEL", 109) => {
            let ip = m.cpu.pop16(&m.mem);
            let cs = m.cpu.pop16(&m.mem);
            if let Some((ss, sp)) = m.stack_save.pop() {
                m.cpu.seg[SS] = ss;
                m.cpu.set16(SP, sp);
            }
            m.cpu.far_jump(&m.mem, cs, ip).map_err(|e| format!("{e:?}"))?;
            return Ok(());
        }
        ("KERNEL", 131) => (0, (m.env_sel as u32) << 16),
        ("KERNEL", 132) => (0, 0x0425),
        ("KERNEL", 134) | ("KERNEL", 135) => {
            let a = m.pascal(&[4, 2]);
            (6, put_str(m, a[0], "C:\\", a[1] as usize) as u32)
        }
        ("KERNEL", 136) => (2, if m.pascal(&[2])[0] == 2 { 3 } else { 0 }),
        ("KERNEL", 169) => (2, 0x0080_0000),
        ("KERNEL", 184) => {
            let size = m.pascal(&[4])[0];
            let s = global_alloc(m, 0x40, size) as u32;
            (4, s | s << 16)
        }
        ("KERNEL", 185) => {
            let h = m.pascal(&[2])[0] as u16;
            m.free_block(h);
            (2, 0)
        }
        ("KERNEL", 186) => {
            let s = m.pascal(&[2])[0] as u16;
            (2, m.mem.base(s))
        }
        ("KERNEL", 199) => (2, m.pascal(&[2])[0]),
        ("KERNEL", 320) => (2, 1),
        ("KERNEL", 348) => {
            let a = m.pascal(&[4, 4, 4]);
            let mut n = a[2];
            let (mut d, mut s) = (a[0], a[1]);
            while n > 0 {
                let chunk = n.min(0x10000 - (d & 0xffff)).min(0x10000 - (s & 0xffff));
                let b = m.mem.read_bytes(m.mem.far(s), chunk as usize);
                let da = m.mem.far(d);
                m.mem.write_bytes(da, &b);
                n -= chunk;
                d = huge_add(d, chunk);
                s = huge_add(s, chunk);
            }
            (12, 0)
        }
        // ------------------------------------------------------------- USER
        ("USER", 176) => {
            let a = m.pascal(&[2, 2, 4, 2]);
            let s = m.module_by_handle(a[0] as u16).and_then(|i| m.modules[i].ne.string(a[1] as u16)).unwrap_or_default();
            let n = if a[3] > 0 { put_str(m, a[2], &s, a[3] as usize) } else { 0 };
            (10, n as u32)
        }
        ("USER", 1) => {
            let a = m.pascal(&[2, 4, 4, 2]);
            let (t, c) = (m.mem.cstr(a[1]), m.mem.cstr(a[2]));
            m.log.push(format!("MessageBox {c}: {t}"));
            (12, 1)
        }
        ("USER", 13) => (0, (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) & 0xffff_ffff) as u32),
        ("USER", 66) => (2, 0x100),
        ("USER", 68) => (4, 1),
        ("USER", 108) | ("USER", 109) => {
            let n = if key.1 == 109 { 12 } else { 10 };
            (n, 0)
        }
        ("USER", 113) | ("USER", 114) => (4, 0),
        ("USER", 431) | ("USER", 432) => {
            let p = m.pascal(&[4])[0];
            if p >> 16 == 0 {
                let c = p as u8;
                (4, if key.1 == 431 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() } as u32)
            } else {
                let a = m.mem.far(p);
                let mut k = 0;
                loop {
                    let c = m.mem.rb(a + k);
                    if c == 0 {
                        break;
                    }
                    m.mem.wb(a + k, if key.1 == 431 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() });
                    k += 1;
                }
                (4, p)
            }
        }
        ("USER", 433) | ("USER", 434) | ("USER", 435) | ("USER", 436) => {
            let c = m.pascal(&[2])[0] as u8;
            let v = match key.1 {
                433 => c.is_ascii_alphabetic(),
                434 => c.is_ascii_alphanumeric(),
                435 => c.is_ascii_uppercase(),
                _ => c.is_ascii_lowercase(),
            };
            (2, v as u32)
        }
        ("USER", 437) | ("USER", 438) => {
            let a = m.pascal(&[4, 2]);
            let b = m.mem.far(a[0]);
            for k in 0..a[1] {
                let c = m.mem.rb(b + k);
                m.mem.wb(b + k, if key.1 == 437 { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() });
            }
            (6, a[1])
        }
        // ------------------------------------------------------------- GDI
        ("GDI", 56) => (30, 0x200),
        ("GDI", 69) => (2, 1),
        ("GDI", 45) => (4, 0x200),
        ("GDI", 3) => (4, 1),
        ("GDI", 80) => {
            let a = m.pascal(&[2, 2]);
            (4, match a[1] {
                88 | 90 => 96,
                _ => 0,
            })
        }
        ("GDI", 350) => {
            let a = m.pascal(&[2, 2, 2, 4]);
            let buf = m.mem.far(a[3]);
            for (k, c) in (a[1]..=a[2].max(a[1])).enumerate() {
                // proportional widths of a 12-point font at 96 dpi
                let w = match c as u8 {
                    b'i' | b'l' | b'j' | b'.' | b',' | b'\'' | b'!' | b'|' => 4,
                    b' ' | b'f' | b't' | b'r' | b'I' => 5,
                    b'm' | b'w' | b'M' | b'W' => 13,
                    b'A'..=b'Z' => 10,
                    _ => 8,
                };
                m.mem.ww(buf + 2 * k as u32, w);
            }
            (10, 1)
        }
        // ------------------------------------------------------------- KEYBOARD
        ("KEYBOARD", 132) => (0, 437),
        ("KEYBOARD", 5) | ("KEYBOARD", 6) => {
            let a = m.pascal(&[4, 4]);
            let s = m.mem.cstr(a[0]);
            put_str(m, a[1], &s, s.len() + 1);
            (8, 1)
        }
        ("KEYBOARD", 134) | ("KEYBOARD", 135) => {
            let a = m.pascal(&[4, 4, 2]);
            let b = m.mem.read_bytes(m.mem.far(a[0]), a[2] as usize);
            let d = m.mem.far(a[1]);
            m.mem.write_bytes(d, &b);
            (10, 1)
        }
        ("KEYBOARD", 129) => (2, m.pascal(&[2])[0] & 0xff),
        _ => return Err(format!("unimplemented Windows function {}.{} {}", api.module, api.ordinal, api.name)),
    };
    if m.trace {
        m.log.push(format!("  -> {v:#x}"));
    }
    set_dxax(m, v);
    m.ret_far(bytes)
}

fn huge_add(p: u32, n: u32) -> u32 {
    let off = (p & 0xffff) + n;
    let sel = (p >> 16) + (off >> 16) * 8;
    (sel << 16) | (off & 0xffff)
}

// ----------------------------------------------------------------------------- local heap
// Kept inside the segment, as Windows did (a copy of the segment is a copy of its heap): word
// 6 of the segment points to the heap header {end}; blocks follow it, each with a 4-byte
// header {size including the header, flags: 1 used, 2 handle}. A moveable block's handle is the
// address of a 2-byte handle block holding the block's address.
const USED: u16 = 1;
const HANDLE: u16 = 2;

fn heap_of(m: &Machine, ds: u16) -> Option<(u32, u16, u16)> {
    let base = m.mem.base(ds);
    let hdr = m.mem.rw(base + 6);
    if hdr == 0 || !m.mem.valid(ds) {
        return None;
    }
    Some((base, hdr + 4, m.mem.rw(base + hdr as u32)))
}

fn local_init(m: &mut Machine, seg: u16, start: u16, end: u16) {
    let base = m.mem.base(seg);
    let start = (start + 3) & !3;
    let end = end & !3;
    m.mem.ww(base + 6, start);
    m.mem.ww(base + start as u32, end);
    m.mem.ww(base + start as u32 + 2, 0);
    // one free block spanning the heap
    let first = start + 4;
    m.mem.ww(base + first as u32, end - first);
    m.mem.ww(base + first as u32 + 2, 0);
}

/// (address of the block header, its size) of each block.
fn blocks(m: &Machine, base: u32, first: u16, end: u16) -> Vec<(u16, u16, u16)> {
    let mut v = Vec::new();
    let mut o = first;
    while o < end && v.len() < 20000 {
        let size = m.mem.rw(base + o as u32);
        let flags = m.mem.rw(base + o as u32 + 2);
        if size < 4 {
            break;
        }
        v.push((o, size, flags));
        o = o.saturating_add(size);
    }
    v
}

fn heap_alloc(m: &mut Machine, ds: u16, size: u16, flags: u16) -> Option<u16> {
    let (base, first, end) = heap_of(m, ds)?;
    let need = (size.max(2) as u32 + 4 + 3) as u16 & !3;
    let list = blocks(m, base, first, end);
    let mut k = 0;
    while k < list.len() {
        let (o, mut s, f) = list[k];
        if f & USED == 0 {
            // merge following free blocks
            let mut j = k + 1;
            while j < list.len() && list[j].2 & USED == 0 {
                s += list[j].1;
                j += 1;
            }
            if s >= need {
                if s - need >= 8 {
                    m.mem.ww(base + (o + need) as u32, s - need);
                    m.mem.ww(base + (o + need) as u32 + 2, 0);
                    s = need;
                }
                m.mem.ww(base + o as u32, s);
                m.mem.ww(base + o as u32 + 2, USED | flags);
                return Some(o + 4);
            }
            m.mem.ww(base + o as u32, s);
            k = j;
        } else {
            k += 1;
        }
    }
    None
}

fn heap_free(m: &mut Machine, ds: u16, p: u16) {
    if heap_of(m, ds).is_some() && p >= 4 {
        let a = m.mem.base(ds) + p as u32 - 4;
        m.mem.ww(a + 2, 0);
    }
}

fn local_size(m: &Machine, p: u16) -> u16 {
    let ds = m.cpu.seg[DS];
    if p < 4 || heap_of(m, ds).is_none() {
        return 0;
    }
    m.mem.rw(m.mem.base(ds) + p as u32 - 4) - 4
}

fn is_handle(m: &Machine, ds: u16, h: u16) -> bool {
    h >= 4 && heap_of(m, ds).is_some() && m.mem.rw(m.mem.base(ds) + h as u32 - 2) & HANDLE != 0
}

fn local_ptr(m: &Machine, h: u16) -> u16 {
    let ds = m.cpu.seg[DS];
    if is_handle(m, ds, h) {
        m.mem.rw(m.mem.lin(ds, h))
    } else {
        h
    }
}

fn local_alloc(m: &mut Machine, flags: u16, size: u16) -> u16 {
    let ds = m.cpu.seg[DS];
    let Some(p) = heap_alloc(m, ds, size, 0) else { return 0 };
    let base = m.mem.base(ds);
    if flags & 0x40 != 0 {
        for k in 0..size as u32 {
            m.mem.wb(base + p as u32 + k, 0);
        }
    }
    if flags & 2 != 0 {
        let Some(h) = heap_alloc(m, ds, 2, HANDLE) else { return p };
        m.mem.ww(base + h as u32, p);
        return h;
    }
    p
}

fn local_free(m: &mut Machine, h: u16) {
    let ds = m.cpu.seg[DS];
    let p = local_ptr(m, h);
    if p != h {
        heap_free(m, ds, h);
    }
    heap_free(m, ds, p);
}

fn local_realloc(m: &mut Machine, h: u16, size: u16, flags: u16) -> u16 {
    let ds = m.cpu.seg[DS];
    if flags & 0x80 != 0 {
        return h;
    }
    let p = local_ptr(m, h);
    let old = local_size(m, p);
    if size <= old {
        return h;
    }
    let base = m.mem.base(ds);
    let Some(np) = heap_alloc(m, ds, size, 0) else { return 0 };
    let b = m.mem.read_bytes(base + p as u32, old as usize);
    m.mem.write_bytes(base + np as u32, &b);
    if flags & 0x40 != 0 {
        for k in old as u32..size as u32 {
            m.mem.wb(base + np as u32 + k, 0);
        }
    }
    heap_free(m, ds, p);
    if p != h {
        m.mem.ww(base + h as u32, np);
        h
    } else {
        np
    }
}

// ----------------------------------------------------------------------------- global memory
fn global_alloc(m: &mut Machine, flags: u16, size: u32) -> u16 {
    let size = size.max(16);
    let Some(base) = m.mem.alloc_linear(size) else { return 0 };
    let n = size.div_ceil(0x10000) as usize;
    let sel = if n == 1 { m.mem.new_selector(base, size - 1) } else { m.mem.new_selectors(n, base, size) };
    let _ = flags;
    m.globals.insert(sel, (base, size, n));
    sel
}

fn global_realloc(m: &mut Machine, h: u16, size: u32, flags: u16) -> u16 {
    if flags & 0x80 != 0 {
        return h;
    }
    let Some(&(base, old, n)) = m.globals.get(&h) else {
        return if h == 0 { global_alloc(m, flags, size) } else { 0 };
    };
    let size = size.max(16);
    let need = size.div_ceil(0x10000) as usize;
    let Some(nb) = m.mem.alloc_linear(size) else { return 0 };
    let b = m.mem.read_bytes(base, old.min(size) as usize);
    m.mem.write_bytes(nb, &b);
    m.mem.free_linear(base, old);
    if need <= n {
        for k in 0..n {
            let d = &mut m.mem.desc[crate::mem::sel_index(h) + k];
            d.base = nb + (k as u32) * 0x10000;
            d.limit = size.saturating_sub((k as u32) * 0x10000).clamp(1, 0x10000) - 1;
        }
        m.globals.insert(h, (nb, size, n));
        h
    } else {
        for k in 0..n {
            m.mem.free_selector(h + 8 * k as u16);
        }
        m.globals.remove(&h);
        let sel = m.mem.new_selectors(need, nb, size);
        m.globals.insert(sel, (nb, size, need));
        sel
    }
}

// ----------------------------------------------------------------------------- resources
fn resource(m: &Machine, hinst: u16, hres: u16) -> Option<Vec<u8>> {
    let i = m.module_by_handle(hinst).or_else(|| m.modules.iter().position(|_| true))?;
    m.modules[i].ne.resources.get(hres.checked_sub(1)? as usize).map(|r| r.2.clone())
}

fn find_resource(m: &Machine, hinst: u16, name: u32, ty: u32) -> u32 {
    let Some(i) = m.module_by_handle(hinst) else { return 0 };
    let id = |p: u32| -> Option<u16> { (p >> 16 == 0).then_some(p as u16 | 0x8000) };
    let (n, t) = (id(name), id(ty));
    m.modules[i]
        .ne
        .resources
        .iter()
        .position(|(rt, rid, _)| t.is_none_or(|t| t == *rt) && n.is_none_or(|n| n == *rid))
        .map(|k| k as u32 + 1)
        .unwrap_or(0)
}

fn load_resource(m: &mut Machine, hinst: u16, hres: u16) -> u16 {
    match resource(m, hinst, hres) {
        Some(b) => m.alloc_bytes(&b),
        None => 0,
    }
}

// ----------------------------------------------------------------------------- files
fn open_file(m: &mut Machine, dos_path: &str, mode: u8, create: bool) -> Option<u16> {
    let p = m.host_path(dos_path);
    let f = if create {
        std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&p)
    } else {
        std::fs::OpenOptions::new().read(true).write(mode != 0).open(&p)
    };
    let f = match f {
        Ok(f) => f,
        Err(e) => {
            if m.trace {
                m.log.push(format!("open {dos_path} ({}): {e}", p.display()));
            }
            return None;
        }
    };
    let h = (5u16..).find(|h| !m.files.contains_key(h))?;
    if m.trace {
        m.log.push(format!("open {dos_path} -> {} as {h}", p.display()));
    }
    m.files.insert(h, f);
    Some(h)
}

fn file_read(m: &mut Machine, h: u16, buf: u32, n: u32) -> u32 {
    let Some(f) = m.files.get_mut(&h) else { return 0xffff };
    let mut b = vec![0u8; n as usize];
    let mut got = 0;
    while got < b.len() {
        match f.read(&mut b[got..]) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(_) => return 0xffff,
        }
    }
    // a huge buffer may cross 64 KB boundaries
    let mut p = buf;
    let mut done = 0usize;
    while done < got {
        let chunk = ((0x10000 - (p & 0xffff)) as usize).min(got - done);
        let a = m.mem.far(p);
        m.mem.write_bytes(a, &b[done..done + chunk]);
        done += chunk;
        p = huge_add(p, chunk as u32);
    }
    got as u32
}

fn file_write(m: &mut Machine, h: u16, buf: u32, n: u32) -> u32 {
    let mut b = Vec::with_capacity(n as usize);
    let mut p = buf;
    while (b.len() as u32) < n {
        let chunk = (0x10000 - (p & 0xffff)).min(n - b.len() as u32);
        b.extend(m.mem.read_bytes(m.mem.far(p), chunk as usize));
        p = huge_add(p, chunk);
    }
    let Some(f) = m.files.get_mut(&h) else { return 0xffff };
    if n == 0 {
        // a zero-length write truncates at the current position
        if let Ok(pos) = f.stream_position() {
            let _ = f.set_len(pos);
        }
        return 0;
    }
    match f.write_all(&b) {
        Ok(()) => n,
        Err(_) => 0xffff,
    }
}

fn file_seek(m: &mut Machine, h: u16, off: i64, whence: u8) -> Option<u64> {
    let f = m.files.get_mut(&h)?;
    let from = match whence {
        0 => SeekFrom::Start(off.max(0) as u64),
        1 => SeekFrom::Current(off),
        _ => SeekFrom::End(off),
    };
    f.seek(from).ok()
}

// ----------------------------------------------------------------------------- DOS
fn dos_err(m: &mut Machine, code: u16) {
    m.cpu.set16(AX, code);
    m.cpu.flags |= CF;
}

fn dos_ok(m: &mut Machine) {
    m.cpu.flags &= !CF;
}

/// INT 21h (and DOS3Call): the DOS functions file-handling code uses.
pub fn dos(m: &mut Machine) -> Result<(), String> {
    let ah = (m.cpu.r[AX] >> 8) as u8;
    let al = m.cpu.r[AX] as u8;
    let dsdx = ((m.cpu.seg[DS] as u32) << 16) | (m.cpu.r[DX] & 0xffff);
    let bx = m.cpu.r[BX] as u16;
    let cx = m.cpu.r[CX] as u16;
    if m.trace {
        m.log.push(format!("dos {ah:02x} al={al:02x} bx={bx} cx={cx}"));
    }
    dos_ok(m);
    match ah {
        0x0e => m.cpu.set(AX, 1, 26),
        0x19 => m.cpu.set(AX, 1, 2),
        0x1a => m.dta = ((m.cpu.seg[DS] as u32) << 16) | (m.cpu.r[DX] & 0xffff),
        0x2f => {
            let d = m.dta;
            m.cpu.seg[ES] = (d >> 16) as u16;
            m.cpu.set16(BX, d as u16);
        }
        0x2a | 0x2c => {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let (y, mo, d, wd) = civil(secs / 86400);
            if ah == 0x2a {
                m.cpu.set16(CX, y as u16);
                m.cpu.set16(DX, (mo << 8 | d) as u16);
                m.cpu.set(AX, 1, wd as u32);
            } else {
                let t = secs % 86400;
                m.cpu.set16(CX, ((t / 3600) << 8 | (t / 60 % 60)) as u16);
                m.cpu.set16(DX, ((t % 60) << 8) as u16);
            }
        }
        0x30 => m.cpu.set16(AX, 0x0005),
        0x33 => m.cpu.set(DX, 1, 0),
        0x36 => {
            m.cpu.set16(AX, 64);
            m.cpu.set16(BX, 0xffff);
            m.cpu.set16(CX, 512);
            m.cpu.set16(DX, 0xffff);
        }
        0x39 | 0x3a => {
            let p = m.host_path(&m.mem.cstr(dsdx));
            let r = if ah == 0x39 { std::fs::create_dir(&p) } else { std::fs::remove_dir(&p) };
            if r.is_err() {
                dos_err(m, 3);
            }
        }
        0x3b => {
            let s = m.mem.cstr(dsdx);
            let p = m.host_path(&s);
            if p.is_dir() {
                m.cwd = dos_name(m, p).trim_start_matches("C:\\").to_string();
            } else {
                dos_err(m, 3);
            }
        }
        0x3c | 0x5b => {
            let s = m.mem.cstr(dsdx);
            if ah == 0x5b && m.host_path(&s).exists() {
                dos_err(m, 0x50);
            } else {
                match open_file(m, &s, 2, true) {
                    Some(h) => m.cpu.set16(AX, h),
                    None => dos_err(m, 3),
                }
            }
        }
        0x3d => {
            let s = m.mem.cstr(dsdx);
            match open_file(m, &s, al & 3, false) {
                Some(h) => m.cpu.set16(AX, h),
                None => dos_err(m, 2),
            }
        }
        0x3e => {
            if m.files.remove(&bx).is_none() && bx > 4 {
                dos_err(m, 6);
            }
        }
        0x3f => {
            let buf = dsdx;
            if bx <= 2 {
                m.cpu.set16(AX, 0);
            } else {
                let n = file_read(m, bx, buf, cx as u32);
                if n == 0xffff {
                    dos_err(m, 6);
                } else {
                    m.cpu.set16(AX, n as u16);
                }
            }
        }
        0x40 => {
            if bx <= 2 {
                let s = m.mem.read_bytes(m.mem.far(dsdx), cx as usize);
                m.log.push(format!("console: {}", String::from_utf8_lossy(&s)));
                m.cpu.set16(AX, cx);
            } else {
                let n = file_write(m, bx, dsdx, cx as u32);
                if n == 0xffff {
                    dos_err(m, 5);
                } else {
                    m.cpu.set16(AX, n as u16);
                }
            }
        }
        0x41 => {
            let p = m.host_path(&m.mem.cstr(dsdx));
            if std::fs::remove_file(&p).is_err() {
                dos_err(m, 2);
            }
        }
        0x42 => {
            let off = ((cx as u32) << 16 | (m.cpu.r[DX] & 0xffff)) as i32 as i64;
            match file_seek(m, bx, off, al) {
                Some(p) => {
                    m.cpu.set16(AX, p as u16);
                    m.cpu.set16(DX, (p >> 16) as u16);
                }
                None => dos_err(m, 6),
            }
        }
        0x43 => {
            let p = m.host_path(&m.mem.cstr(dsdx));
            match std::fs::metadata(&p) {
                Ok(md) => m.cpu.set16(CX, if md.is_dir() { 0x10 } else { 0x20 }),
                Err(_) => dos_err(m, 2),
            }
        }
        0x44 => match al {
            0 => m.cpu.set16(DX, if bx <= 2 { 0x80 | 3 } else { 2 }),
            8 => m.cpu.set16(AX, 1),
            _ => m.cpu.set16(AX, 0),
        },
        0x45 => {
            let f = m.files.get(&bx).and_then(|f| f.try_clone().ok());
            match f {
                Some(f) => {
                    let h = (5u16..).find(|h| !m.files.contains_key(h)).unwrap();
                    m.files.insert(h, f);
                    m.cpu.set16(AX, h);
                }
                None => dos_err(m, 6),
            }
        }
        0x47 => {
            let cwd = m.cwd.clone();
            let a = ((m.cpu.seg[DS] as u32) << 16) | (m.cpu.r[SI] & 0xffff);
            put_str(m, a, &cwd, 64);
        }
        0x4e | 0x4f => {
            if ah == 0x4e {
                let pat = m.mem.cstr(dsdx);
                let host = m.host_path(&pat);
                let dir = host.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| m.drive_c.clone());
                let fpat = host.file_name().map(|f| f.to_string_lossy().to_ascii_uppercase()).unwrap_or_default();
                let mut v = Vec::new();
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().to_ascii_uppercase();
                        if wildcard(&fpat, &n) {
                            let md = e.metadata().ok();
                            v.push((n, md.as_ref().map(|d| d.len()).unwrap_or(0), md.map(|d| d.is_dir()).unwrap_or(false)));
                        }
                    }
                }
                v.sort();
                m.find = Some((v, 0));
            }
            let next = m.find.as_mut().and_then(|(v, i)| {
                let r = v.get(*i).cloned();
                *i += 1;
                r
            });
            match next {
                Some((n, size, dir)) => {
                    let a = m.mem.far(m.dta);
                    m.mem.wb(a + 21, if dir { 0x10 } else { 0x20 });
                    m.mem.wd(a + 26, size as u32);
                    let mut b: Vec<u8> = n.bytes().take(12).collect();
                    b.push(0);
                    m.mem.write_bytes(a + 30, &b);
                }
                None => dos_err(m, 0x12),
            }
        }
        0x56 => {
            let from = m.host_path(&m.mem.cstr(dsdx));
            let to_p = ((m.cpu.seg[ES] as u32) << 16) | (m.cpu.r[DI] & 0xffff);
            let to = m.host_path(&m.mem.cstr(to_p));
            if std::fs::rename(&from, &to).is_err() {
                dos_err(m, 5);
            }
        }
        0x57 => {
            if al == 0 {
                m.cpu.set16(CX, 0);
                m.cpu.set16(DX, 0x21);
            }
        }
        0x59 => m.cpu.set16(AX, 0),
        0x67 => {}
        _ => {
            m.log.push(format!("unimplemented DOS function {ah:02x}"));
            dos_err(m, 1);
        }
    }
    Ok(())
}

fn wildcard(pat: &str, name: &str) -> bool {
    let (pb, pe) = pat.split_once('.').unwrap_or((pat, ""));
    let (nb, ne) = name.split_once('.').unwrap_or((name, ""));
    let part = |p: &str, n: &str| -> bool {
        let p: Vec<char> = p.chars().collect();
        let n: Vec<char> = n.chars().collect();
        let mut i = 0;
        for (k, &c) in p.iter().enumerate() {
            if c == '*' {
                return true;
            }
            if c == '?' {
                i = k + 1;
                continue;
            }
            if n.get(k) != Some(&c) {
                return false;
            }
            i = k + 1;
        }
        i >= n.len()
    };
    part(pb, nb) && part(pe, ne)
}

/// Days since 1970 -> (year, month, day, weekday).
fn civil(days: u64) -> (u32, u32, u32, u32) {
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (mo <= 2) as i64;
    (y as u32, mo as u32, d as u32, ((days + 4) % 7) as u32)
}

impl Machine {
    pub fn module_by_name_pub(&self, name: &str) -> Option<usize> {
        let stem = name.rsplit(['\\', '/', ':']).next().unwrap_or(name);
        let stem = stem.split('.').next().unwrap_or(stem);
        self.modules.iter().position(|m| m.ne.name.eq_ignore_ascii_case(stem))
    }
}
