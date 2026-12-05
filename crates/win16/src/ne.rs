//! New Executable (NE) files: the parts a 16-bit DLL needs to be loaded and called.

#[derive(Clone, Debug)]
pub struct Segment {
    pub data: Vec<u8>,
    pub flags: u16,
    /// size in memory
    pub alloc: u32,
    pub relocs: Vec<Reloc>,
}

#[derive(Clone, Copy, Debug)]
pub struct Reloc {
    /// 0 low byte, 2 selector, 3 far pointer, 5 offset
    pub src: u8,
    /// 0 internal, 1 import by ordinal, 2 import by name, 3 OS fixup; bit 2 additive
    pub kind: u8,
    pub offset: u16,
    pub a: u16,
    pub b: u16,
}

#[derive(Clone, Debug)]
pub struct Ne {
    pub name: String,
    pub segments: Vec<Segment>,
    /// 1-based segment of the automatic data (0: none)
    pub autodata: u16,
    pub heap: u16,
    pub stack: u16,
    pub entry_cs: u16,
    pub entry_ip: u16,
    pub flags: u16,
    pub modules: Vec<String>,
    /// imported names table (raw), indexed by Reloc::b for import-by-name
    imp_names: Vec<u8>,
    /// ordinal -> (segment 1-based, offset)
    pub entries: std::collections::HashMap<u16, (u16, u16)>,
    /// ordinals of exports that use the module's data segment (entry flag 2)
    pub shared_data: Vec<u16>,
    /// resident and non-resident names -> ordinal (upper case)
    pub names: std::collections::HashMap<String, u16>,
    /// (type id, resource id) -> data
    pub resources: Vec<(u16, u16, Vec<u8>)>,
}

fn rd16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn pstr(d: &[u8], o: usize) -> String {
    let n = d[o] as usize;
    d[o + 1..o + 1 + n].iter().map(|&c| c as char).collect()
}

impl Ne {
    pub fn parse(d: &[u8]) -> Result<Ne, String> {
        if d.len() < 0x40 || &d[0..2] != b"MZ" {
            return Err("not an MZ executable".into());
        }
        let ne = u32::from_le_bytes(d[0x3c..0x40].try_into().unwrap()) as usize;
        if d.get(ne..ne + 2) != Some(b"NE") {
            return Err("not a New Executable".into());
        }
        let h = |o: usize| rd16(d, ne + o);
        let (ent_off, ent_len) = (h(4) as usize, h(6) as usize);
        let flags = h(0xc);
        let autodata = h(0xe);
        let heap = h(0x10);
        let stack = h(0x12);
        let (ip, cs) = (h(0x14), h(0x16));
        let nseg = h(0x1c) as usize;
        let nmod = h(0x1e) as usize;
        let nrn_len = h(0x20) as usize;
        let seg_off = ne + h(0x22) as usize;
        let res_off = ne + h(0x24) as usize;
        let resn_off = ne + h(0x26) as usize;
        let mod_off = ne + h(0x28) as usize;
        let imp_off = ne + h(0x2a) as usize;
        let nrn_off = u32::from_le_bytes(d[ne + 0x2c..ne + 0x30].try_into().unwrap()) as usize;
        let align = h(0x32);
        let mut segments = Vec::new();
        for i in 0..nseg {
            let o = seg_off + 8 * i;
            let (sec, len, fl, minalloc) = (rd16(d, o) as usize, rd16(d, o + 2) as usize, rd16(d, o + 4), rd16(d, o + 6));
            let foff = sec << align;
            let len = if len == 0 && sec != 0 { 0x10000 } else { len };
            let data = if sec == 0 { Vec::new() } else { d.get(foff..foff + len).ok_or("truncated segment")?.to_vec() };
            let alloc = if minalloc == 0 { 0x10000 } else { minalloc as u32 }.max(data.len() as u32);
            let mut relocs = Vec::new();
            if fl & 0x100 != 0 && sec != 0 {
                let p = foff + len;
                let n = rd16(d, p) as usize;
                for k in 0..n {
                    let r = p + 2 + 8 * k;
                    relocs.push(Reloc { src: d[r], kind: d[r + 1], offset: rd16(d, r + 2), a: rd16(d, r + 4), b: rd16(d, r + 6) });
                }
            }
            segments.push(Segment { data, flags: fl, alloc, relocs });
        }
        let modules = (0..nmod).map(|i| pstr(d, imp_off + rd16(d, mod_off + 2 * i) as usize)).collect();
        let imp_names = d[imp_off..(ne + h(4) as usize).max(imp_off)].to_vec();
        // entry table
        let mut entries = std::collections::HashMap::new();
        let mut shared_data = Vec::new();
        let mut p = ne + ent_off;
        let end = p + ent_len;
        let mut ord = 1u16;
        while p < end {
            let n = d[p] as usize;
            if n == 0 {
                break;
            }
            let t = d[p + 1];
            p += 2;
            for _ in 0..n {
                match t {
                    0 => {}
                    0xff => {
                        entries.insert(ord, (d[p + 3] as u16, rd16(d, p + 4)));
                        if d[p] & 2 != 0 {
                            shared_data.push(ord);
                        }
                        p += 6;
                    }
                    s => {
                        entries.insert(ord, (s as u16, rd16(d, p + 1)));
                        if d[p] & 2 != 0 {
                            shared_data.push(ord);
                        }
                        p += 3;
                    }
                }
                ord += 1;
            }
        }
        // names
        let mut names = std::collections::HashMap::new();
        let mut name = String::new();
        let mut read_names = |mut q: usize, limit: usize, first_is_module: bool| {
            let mut first = first_is_module;
            while q < limit && d[q] != 0 {
                let s = pstr(d, q);
                q += 1 + s.len();
                let o = rd16(d, q);
                q += 2;
                if first {
                    if name.is_empty() {
                        name = s.clone();
                    }
                    first = false;
                } else {
                    names.insert(s.to_ascii_uppercase(), o);
                }
            }
        };
        read_names(resn_off, mod_off, true);
        if nrn_off != 0 {
            read_names(nrn_off, (nrn_off + nrn_len).min(d.len()), true);
        }
        // resources
        let mut resources = Vec::new();
        if res_off < ne + h(0x26) as usize {
            let shift = rd16(d, res_off);
            let mut q = res_off + 2;
            loop {
                let ty = rd16(d, q);
                if ty == 0 {
                    break;
                }
                let n = rd16(d, q + 2) as usize;
                q += 8;
                for _ in 0..n {
                    let (o, l, id) = ((rd16(d, q) as usize) << shift, (rd16(d, q + 2) as usize) << shift, rd16(d, q + 6));
                    if let Some(b) = d.get(o..o + l) {
                        resources.push((ty, id, b.to_vec()));
                    }
                    q += 12;
                }
            }
        }
        Ok(Ne { name, segments, autodata, heap, stack, entry_cs: cs, entry_ip: ip, flags, modules, imp_names, entries, shared_data, names, resources })
    }

    /// The name of an import-by-name reference.
    pub fn import_name(&self, off: u16) -> String {
        let o = off as usize;
        if o >= self.imp_names.len() {
            return String::new();
        }
        let n = self.imp_names[o] as usize;
        self.imp_names[o + 1..(o + 1 + n).min(self.imp_names.len())].iter().map(|&c| c as char).collect()
    }

    /// String `id` of the RT_STRING resources.
    pub fn string(&self, id: u16) -> Option<String> {
        let block = (id >> 4) + 1;
        let (_, _, data) = self.resources.iter().find(|(t, r, _)| *t == 0x8006 && (*r & 0x7fff) == block)?;
        let mut p = 0;
        for k in 0..16 {
            let n = *data.get(p)? as usize;
            if k == (id & 15) as usize {
                return Some(data.get(p + 1..p + 1 + n)?.iter().map(|&c| c as char).collect());
            }
            p += 1 + n;
        }
        None
    }
}
