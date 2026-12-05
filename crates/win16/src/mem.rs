//! Linear memory and the selector table (a local descriptor table: selector = index * 8 + 7,
//! as Windows 3.1 handed them out).
pub const MEM_SIZE: usize = 32 << 20;

#[derive(Clone, Copy, Debug, Default)]
pub struct Desc {
    pub base: u32,
    pub limit: u32,
    pub present: bool,
}

pub struct Mem {
    pub data: Vec<u8>,
    pub desc: Vec<Desc>,
    /// next free linear address (allocations are never moved)
    top: u32,
    /// freed linear ranges (base, size) for reuse
    free: Vec<(u32, u32)>,
}

pub fn sel_index(sel: u16) -> usize {
    (sel >> 3) as usize
}

impl Mem {
    pub fn new() -> Mem {
        // selector index 0 is the null selector
        Mem { data: vec![0; MEM_SIZE], desc: vec![Desc::default()], top: 0x10000, free: Vec::new() }
    }

    /// Reserve linear memory (16-byte aligned), zeroed.
    pub fn alloc_linear(&mut self, size: u32) -> Option<u32> {
        let size = (size.max(16) + 15) & !15;
        if let Some(i) = self.free.iter().position(|&(_, s)| s >= size) {
            let (b, s) = self.free.remove(i);
            if s > size {
                self.free.push((b + size, s - size));
            }
            self.data[b as usize..(b + size) as usize].fill(0);
            return Some(b);
        }
        let b = self.top;
        if (b + size) as usize > self.data.len() {
            return None;
        }
        self.top += size;
        Some(b)
    }

    pub fn free_linear(&mut self, base: u32, size: u32) {
        let size = (size.max(16) + 15) & !15;
        self.free.push((base, size));
    }

    /// A new selector for `base..base+limit` (limit = size - 1).
    pub fn new_selector(&mut self, base: u32, limit: u32) -> u16 {
        if let Some(i) = self.desc.iter().skip(1).position(|d| !d.present) {
            self.desc[i + 1] = Desc { base, limit, present: true };
            return ((i + 1) * 8 + 7) as u16;
        }
        self.desc.push(Desc { base, limit, present: true });
        ((self.desc.len() - 1) * 8 + 7) as u16
    }

    /// `n` consecutive selectors (huge blocks: each __AHINCR = 8 apart, 64 KB further on).
    pub fn new_selectors(&mut self, n: usize, base: u32, size: u32) -> u16 {
        let first = self.desc.len();
        for i in 0..n {
            let b = base + (i as u32) * 0x10000;
            let left = size.saturating_sub((i as u32) * 0x10000);
            self.desc.push(Desc { base: b, limit: left.clamp(1, 0x10000) - 1, present: true });
        }
        (first * 8 + 7) as u16
    }

    pub fn free_selector(&mut self, sel: u16) {
        if let Some(d) = self.desc.get_mut(sel_index(sel)) {
            d.present = false;
        }
    }

    pub fn base(&self, sel: u16) -> u32 {
        self.desc.get(sel_index(sel)).map(|d| d.base).unwrap_or(0)
    }

    pub fn valid(&self, sel: u16) -> bool {
        sel_index(sel) != 0 && self.desc.get(sel_index(sel)).is_some_and(|d| d.present)
    }

    pub fn lin(&self, sel: u16, off: u16) -> u32 {
        self.base(sel).wrapping_add(off as u32)
    }

    #[inline]
    pub fn rb(&self, a: u32) -> u8 {
        *self.data.get(a as usize).unwrap_or(&0)
    }
    #[inline]
    pub fn wb(&mut self, a: u32, v: u8) {
        if let Some(b) = self.data.get_mut(a as usize) {
            *b = v;
        }
    }
    #[inline]
    pub fn rw(&self, a: u32) -> u16 {
        self.rb(a) as u16 | (self.rb(a.wrapping_add(1)) as u16) << 8
    }
    #[inline]
    pub fn ww(&mut self, a: u32, v: u16) {
        self.wb(a, v as u8);
        self.wb(a.wrapping_add(1), (v >> 8) as u8);
    }
    #[inline]
    pub fn rd(&self, a: u32) -> u32 {
        self.rw(a) as u32 | (self.rw(a.wrapping_add(2)) as u32) << 16
    }
    #[inline]
    pub fn wd(&mut self, a: u32, v: u32) {
        self.ww(a, v as u16);
        self.ww(a.wrapping_add(2), (v >> 16) as u16);
    }
    pub fn rq(&self, a: u32) -> u64 {
        self.rd(a) as u64 | (self.rd(a + 4) as u64) << 32
    }
    pub fn wq(&mut self, a: u32, v: u64) {
        self.wd(a, v as u32);
        self.wd(a + 4, (v >> 32) as u32);
    }

    /// Far pointer seg:off -> linear.
    pub fn far(&self, p: u32) -> u32 {
        self.lin((p >> 16) as u16, p as u16)
    }

    /// NUL-terminated string at a far pointer.
    pub fn cstr(&self, p: u32) -> String {
        if p == 0 {
            return String::new();
        }
        let mut a = self.far(p);
        let mut s = Vec::new();
        while s.len() < 4096 {
            let c = self.rb(a);
            if c == 0 {
                break;
            }
            s.push(c);
            a += 1;
        }
        s.iter().map(|&c| c as char).collect()
    }

    pub fn read_bytes(&self, a: u32, n: usize) -> Vec<u8> {
        let a = a as usize;
        self.data.get(a..a + n).map(|s| s.to_vec()).unwrap_or_default()
    }

    pub fn write_bytes(&mut self, a: u32, b: &[u8]) {
        let a = a as usize;
        if let Some(s) = self.data.get_mut(a..a + b.len()) {
            s.copy_from_slice(b);
        }
    }
}

impl Default for Mem {
    fn default() -> Self {
        Mem::new()
    }
}
