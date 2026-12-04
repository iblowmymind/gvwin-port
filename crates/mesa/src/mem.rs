//! Real and virtual memory of the Guam Mesa processor, as implemented by GVWMAIN.EXE
//! (MVMACCES.C): a page map of `virtual_pages` entries with PrincOps map flags, real memory of
//! `real_pages` pages, plus separate display memory that MAPDISPLAY maps into virtual space.
//! See docs/gvwmain-re.md "Memory".

use crate::consts::*;

/// Marker in `page_real` for an unmapped (vacant) page.
const NO_PAGE: u32 = u32::MAX;

pub struct Memory {
    /// Real memory followed by display memory; 256 words per page.
    pub words: Vec<u16>,
    pub real_pages: u32,
    pub virtual_pages: u32,
    /// virtual page -> real page (index into `words` / 256), or NO_PAGE
    page_real: Vec<u32>,
    /// virtual page -> PrincOps map flags (referenced 1, dirty 2, protected 4; vacant = 6)
    page_flags: Vec<u8>,
    /// first real page of display memory (== real_pages) and its size in pages
    pub display_first_real: u32,
    pub display_pages: u32,
    /// first virtual page at which the display is mapped (Pilot's view), if mapped
    pub display_first_virtual: Option<u32>,
    /// number of IORegion pages at the end of the first 64K segment
    pub io_pages: u32,
}

/// A page fault / write protect fault detected during translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemFault {
    Page(u32),
    WriteProtect(u32),
}

impl Memory {
    /// Build memory with GVWMAIN's initial map (see `docs/gvwmain-re.md`): IORegion = the last
    /// `io_pages` pages of the first segment, backed by real pages 0..io_pages; the rest of the
    /// first segment by real pages io_pages..256; identity above.
    pub fn new(real_pages: u32, virtual_pages: u32, display_pages: u32, io_pages: u32) -> Memory {
        let real_pages = real_pages.max(512);
        let virtual_pages = virtual_pages.max(real_pages);
        let total = (real_pages + display_pages) as usize * WORDS_PER_PAGE as usize;
        let mut m = Memory {
            words: vec![0; total],
            real_pages,
            virtual_pages,
            page_real: vec![NO_PAGE; virtual_pages as usize],
            page_flags: vec![MF_VACANT as u8; virtual_pages as usize],
            display_first_real: real_pages,
            display_pages,
            display_first_virtual: None,
            io_pages,
        };
        let io_first_vp = 0x100 - io_pages;
        for i in 0..io_pages {
            m.set_map_raw(io_first_vp + i, i, MF_CLEAR);
        }
        for vp in 0..io_first_vp {
            m.set_map_raw(vp, io_pages + vp, MF_CLEAR);
        }
        for p in 0x100..real_pages {
            m.set_map_raw(p, p, MF_CLEAR);
        }
        m
    }

    /// Everything a snapshot needs: words, map, flags, display virtual page.
    pub fn raw_state(&self) -> (&[u16], &[u32], &[u8], Option<u32>) {
        (&self.words, &self.page_real, &self.page_flags, self.display_first_virtual)
    }
    /// Restore what `raw_state` returned (same configuration only).
    pub fn set_raw_state(&mut self, words: Vec<u16>, map: Vec<u32>, flags: Vec<u8>, dfv: Option<u32>) -> Result<(), String> {
        if words.len() != self.words.len() || map.len() != self.page_real.len() || flags.len() != self.page_flags.len() {
            return Err("memory configuration differs from the snapshot".into());
        }
        self.words = words;
        self.page_real = map;
        self.page_flags = flags;
        self.display_first_virtual = dfv;
        Ok(())
    }

    /// Virtual long-pointer address of the IORegion.
    pub fn io_region_va(&self) -> u32 {
        (0x100 - self.io_pages) * WORDS_PER_PAGE
    }

    fn set_map_raw(&mut self, vp: u32, rp: u32, flags: u16) {
        if (vp as usize) < self.page_real.len() {
            self.page_real[vp as usize] = rp;
            self.page_flags[vp as usize] = (flags & MF_MASK) as u8;
        }
    }

    #[inline]
    pub fn is_vacant(flags: u16) -> bool {
        flags & MF_MASK == MF_VACANT
    }

    /// SM: set map entry. A vacant flag value unmaps the page. Returns false if the real page
    /// does not exist (GVWMAIN maps any real page value; we refuse out-of-range pages).
    pub fn set_map(&mut self, vp: u32, rp: u32, flags: u16) -> bool {
        if vp >= self.virtual_pages {
            return false;
        }
        if Self::is_vacant(flags) {
            self.page_real[vp as usize] = NO_PAGE;
            self.page_flags[vp as usize] = MF_VACANT as u8;
            return true;
        }
        if rp >= self.real_pages + self.display_pages {
            return false;
        }
        self.page_real[vp as usize] = rp;
        self.page_flags[vp as usize] = (flags & MF_MASK) as u8;
        true
    }

    /// GMF semantics: (flags, real page). Vacant pages report real page 0.
    pub fn get_map(&self, vp: u32) -> (u16, u32) {
        if vp >= self.virtual_pages {
            return (MF_VACANT, 0);
        }
        let f = self.page_flags[vp as usize] as u16;
        let r = self.page_real[vp as usize];
        (f, if r == NO_PAGE { 0 } else { r })
    }

    /// Translate a virtual word address for reading; sets the referenced flag.
    #[inline(always)]
    pub fn read_addr(&mut self, va: u32) -> Result<usize, MemFault> {
        let vp = (va >> 8) as usize;
        if vp >= self.page_real.len() {
            return Err(MemFault::Page(va));
        }
        let f = self.page_flags[vp];
        if f == MF_VACANT as u8 {
            return Err(MemFault::Page(va));
        }
        if f & MF_REFERENCED as u8 == 0 {
            self.page_flags[vp] = f | MF_REFERENCED as u8;
        }
        Ok(((self.page_real[vp] as usize) << 8) | (va as usize & 0xFF))
    }

    /// Translate a virtual word address for writing; sets referenced+dirty.
    #[inline(always)]
    pub fn write_addr(&mut self, va: u32) -> Result<usize, MemFault> {
        let vp = (va >> 8) as usize;
        if vp >= self.page_real.len() {
            return Err(MemFault::Page(va));
        }
        let f = self.page_flags[vp];
        if f == MF_VACANT as u8 {
            return Err(MemFault::Page(va));
        }
        if f & MF_PROTECTED as u8 != 0 {
            return Err(MemFault::WriteProtect(va));
        }
        if f & 3 != 3 {
            self.page_flags[vp] = f | (MF_REFERENCED | MF_DIRTY) as u8;
        }
        Ok(((self.page_real[vp] as usize) << 8) | (va as usize & 0xFF))
    }

    #[inline(always)]
    pub fn read(&mut self, va: u32) -> Result<u16, MemFault> {
        let a = self.read_addr(va)?;
        Ok(self.words[a])
    }

    #[inline(always)]
    pub fn write(&mut self, va: u32, w: u16) -> Result<(), MemFault> {
        let a = self.write_addr(va)?;
        self.words[a] = w;
        Ok(())
    }

    /// Read without touching flags (debugging, agents reading their FCBs). None if unmapped.
    pub fn peek(&self, va: u32) -> Option<u16> {
        let vp = (va >> 8) as usize;
        if vp >= self.page_real.len() || self.page_flags[vp] == MF_VACANT as u8 {
            return None;
        }
        Some(self.words[((self.page_real[vp] as usize) << 8) | (va as usize & 0xFF)])
    }

    /// Write without fault checks (agents writing into Mesa memory, like GVWMAIN's 0xd005
    /// helper); returns false if unmapped. Sets referenced+dirty.
    pub fn poke(&mut self, va: u32, w: u16) -> bool {
        let vp = (va >> 8) as usize;
        if vp >= self.page_real.len() || self.page_flags[vp] == MF_VACANT as u8 {
            return false;
        }
        self.page_flags[vp] |= (MF_REFERENCED | MF_DIRTY) as u8;
        self.words[((self.page_real[vp] as usize) << 8) | (va as usize & 0xFF)] = w;
        true
    }

    pub fn peek_long(&self, va: u32) -> Option<u32> {
        Some(self.peek(va)? as u32 | ((self.peek(va + 1)? as u32) << 16))
    }

    pub fn poke_long(&mut self, va: u32, v: u32) -> bool {
        self.poke(va, v as u16) && self.poke(va + 1, (v >> 16) as u16)
    }

    /// MAPDISPLAY (ESC 0x8a) as GVWMAIN does it: real block k (of `per_block` pages, starting at
    /// real page `rp`) is mapped at virtual pages `vp - k*per_block ..`; Pilot sees the display
    /// bitmap linearly from `vp + per_block - total`.
    pub fn map_display(&mut self, vp: u32, rp: u32, total: u32, per_block: u32) {
        if per_block == 0 {
            return;
        }
        let mut remaining = total as i64;
        let mut block_vp = vp as i64;
        let mut r = rp;
        while remaining > 0 {
            for i in 0..per_block {
                let v = block_vp + i as i64;
                if v >= 0 {
                    self.set_map(v as u32, r, MF_CLEAR);
                }
                r += 1;
            }
            remaining -= per_block as i64;
            block_vp -= per_block as i64;
        }
        let first = vp as i64 + per_block as i64 - total as i64;
        self.display_first_virtual = if first >= 0 { Some(first as u32) } else { None };
    }

    /// Copy the display as Pilot sees it (virtual order) into `out` (words per line given).
    pub fn display_words(&self, out: &mut Vec<u16>) {
        out.clear();
        let n = (self.display_pages * WORDS_PER_PAGE) as usize;
        match self.display_first_virtual {
            Some(fv) => {
                for p in 0..self.display_pages {
                    let vp = (fv + p) as usize;
                    let rp = if vp < self.page_real.len() { self.page_real[vp] } else { NO_PAGE };
                    if rp == NO_PAGE {
                        out.extend(std::iter::repeat(0).take(256));
                    } else {
                        let b = (rp as usize) << 8;
                        out.extend_from_slice(&self.words[b..b + 256]);
                    }
                }
            }
            None => {
                let b = (self.display_first_real as usize) << 8;
                out.extend_from_slice(&self.words[b..b + n]);
            }
        }
    }

    /// Fill the display bitmap (real pages) with a word value.
    pub fn fill_display(&mut self, v: u16) {
        let b = (self.display_first_real as usize) << 8;
        let n = (self.display_pages * WORDS_PER_PAGE) as usize;
        self.words[b..b + n].fill(v);
    }

    /// Test/germ helper: write a word with flags preserved (like Dwarf's germ loader).
    pub fn load_word(&mut self, va: u32, w: u16) -> bool {
        let vp = (va >> 8) as usize;
        if vp >= self.page_real.len() || self.page_flags[vp] == MF_VACANT as u8 {
            return false;
        }
        self.words[((self.page_real[vp] as usize) << 8) | (va as usize & 0xFF)] = w;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_map() {
        let m = Memory::new(8192, 65536, 16, 16);
        // IORegion: virtual 0xF0..0xFF -> real 0..15
        assert_eq!(m.get_map(0xF0), (MF_CLEAR, 0));
        assert_eq!(m.get_map(0xFF), (MF_CLEAR, 15));
        assert_eq!(m.get_map(0), (MF_CLEAR, 16));
        assert_eq!(m.get_map(0x100), (MF_CLEAR, 0x100));
        assert_eq!(m.get_map(8192).0, MF_VACANT);
    }
    #[test]
    fn flags_and_faults() {
        let mut m = Memory::new(1024, 32768, 0, 16);
        m.write(0x1234, 7).unwrap();
        assert_eq!(m.get_map(0x12).0, MF_REFERENCED | MF_DIRTY);
        let rp = m.get_map(0x12).1;
        m.set_map(0x12, rp, MF_PROTECTED);
        assert_eq!(m.write(0x1234, 1), Err(MemFault::WriteProtect(0x1234)));
        assert_eq!(m.read(0x1234), Ok(7));
        assert_eq!(m.read(5000 << 8), Err(MemFault::Page(5000 << 8)));
    }
    #[test]
    fn display_blocks() {
        let mut m = Memory::new(1024, 32768, 4, 16);
        m.map_display(3000, 1024, 4, 2);
        // block 0 (real 1024,1025) at virtual 3000,3001; block 1 at 2998,2999
        assert_eq!(m.get_map(3000).1, 1024);
        assert_eq!(m.get_map(2998).1, 1026);
        assert_eq!(m.display_first_virtual, Some(2998));
    }
}
