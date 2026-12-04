//! Real and virtual memory of the mesa engine, including the display memory
//! located behind the real memory.
//!
//! Ported from Dwarf's `Mem.java` (Copyright (c) 2017, Dr. Hans-Walter Latz,
//! BSD-3-Clause), restricted to the Guam machine type.
//!
//! The memory itself does not know about traps: accesses that would trap
//! return a [`MemFault`], which the CPU turns into the PrincOps trap or fault.
//! Agents use the non-trapping convenience accessors ([`Mem::read_word`],
//! [`Mem::write_word`], ...), after checking [`Mem::is_readable`] /
//! [`Mem::is_writable`] where the target is not guaranteed to be mapped.

use crate::defs::*;

/// Reason why a virtual memory access could not be performed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemFault {
    /// address outside virtual memory or in virtual page 0 (=> pointer trap)
    Pointer,
    /// page not mapped (=> page fault); the value is the (page aligned) faulting address
    Page(u32),
    /// write to a protected page (=> write protect fault); value as for `Page`
    WriteProtect(u32),
}

/// Configuration of the display memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayConfig {
    pub display_type: DisplayType,
    /// visible pixels per scan line (must be a multiple of 16)
    pub width: u32,
    /// number of scan lines
    pub height: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        DisplayConfig { display_type: DisplayType::Monochrome, width: 1024, height: 640 }
    }
}

const INVALID_PAGE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy)]
struct PageCache {
    vpage: u32, // virtual address of page start, INVALID_PAGE if invalid
    rbase: u32, // real address of the page start
}

impl PageCache {
    const fn new() -> Self {
        PageCache { vpage: INVALID_PAGE, rbase: 0 }
    }
}

// half of the first bank is reserved for IO devices (Guam IORegion)
const IOAREA_PAGECOUNT: u32 = PAGES_PER_SEGMENT / 2;
const IOAREA_START_VPAGE: u32 = PAGES_PER_SEGMENT - IOAREA_PAGECOUNT;

/// virtual address (LONG POINTER) of the IO area (FCB table of the agents)
pub const IO_AREA: u32 = IOAREA_START_VPAGE * WORDS_PER_PAGE;

const FIELD_MASKS: [u16; 16] = [
    0x0001, 0x0003, 0x0007, 0x000f, 0x001f, 0x003f, 0x007f, 0x00ff, 0x01ff, 0x03ff, 0x07ff, 0x0fff,
    0x1fff, 0x3fff, 0x7fff, 0xffff,
];

/// Extract a field from a word, `spec8` being the PrincOps FieldSpec (pos:4, size-1:4).
/// Returns `None` for an invalid field spec (PrincOps ERROR).
#[inline]
pub fn read_field(source: u16, spec8: u32) -> Option<u16> {
    let pos = (spec8 >> 4) & 0x0F;
    let len = spec8 & 0x0F;
    let total = pos + len + 1;
    if total > WORD_BITS {
        return None;
    }
    let shift = WORD_BITS - total;
    Some((source >> shift) & FIELD_MASKS[len as usize])
}

/// Replace a field in a word, see [`read_field`].
#[inline]
pub fn write_field(source: u16, spec8: u32, data: u16) -> Option<u16> {
    let pos = (spec8 >> 4) & 0x0F;
    let len = spec8 & 0x0F;
    let total = pos + len + 1;
    if total > WORD_BITS {
        return None;
    }
    let shift = WORD_BITS - total;
    let mask = FIELD_MASKS[len as usize];
    let data = (data & mask) << shift;
    let mask = mask << shift;
    Some((source & !mask) | data)
}

#[inline]
pub fn is_protected(flags: u16) -> bool {
    (flags & MAPFLAGS_PROTECTED) != 0
}
#[inline]
pub fn is_dirty(flags: u16) -> bool {
    (flags & MAPFLAGS_DIRTY) != 0
}
#[inline]
pub fn is_referenced(flags: u16) -> bool {
    (flags & MAPFLAGS_REFERENCED) != 0
}
#[inline]
pub fn is_vacant(flags: u16) -> bool {
    is_protected(flags) && is_dirty(flags) && !is_referenced(flags)
}

/// The real memory, the virtual memory map and the display memory.
pub struct Mem {
    // real memory (followed by the display memory)
    words: Vec<u16>,
    // map virtual-page => real page base address (word index into `words`)
    page_map: Vec<u32>,
    // map virtual-page => page flags
    page_flags: Vec<u16>,

    last_virtual_address: u32,
    last_virtual_page: u32,
    last_real_page: u32,

    // display
    display_type: DisplayType,
    effective_pixels_per_line: u32,
    display_pixel_width: u32,
    display_pixel_height: u32,
    display_first_real_page: u32,
    display_page_size: u32,
    display_first_mapped_virtual_page: u32,
    v_display_from: u32,
    v_display_to: u32,
    pixels_per_word: u32,
    display_words_per_line: u32,

    // translation caches
    c_lp_read: PageCache,
    c_lp_write: PageCache,
    c_mds_read: PageCache,
    c_mds_write: PageCache,
    c_code_read: PageCache,
}

impl Mem {
    /// Create the memory for a Guam machine.
    ///
    /// `real_pages` is clamped to `MIN_REAL_PAGES..=MAX_REAL_PAGES`,
    /// `virtual_pages` to `real_pages..=MAX_VIRTUAL_PAGES`; both are rounded
    /// up to a multiple of 256 pages (one segment).
    pub fn new(real_pages: u32, virtual_pages: u32, display: DisplayConfig) -> Result<Mem, String> {
        if display.width % 16 != 0 {
            return Err("display width must be a multiple of 16".into());
        }
        if display.width == 0 || display.height == 0 {
            return Err("display width and height must not be 0".into());
        }
        if display.display_type == DisplayType::FourBitPlaneColor {
            return Err("unsupported display type FourBitPlaneColor".into());
        }
        let round = |p: u32| p.div_ceil(PAGES_PER_SEGMENT) * PAGES_PER_SEGMENT;
        let real_pages = round(real_pages.clamp(MIN_REAL_PAGES, MAX_REAL_PAGES));
        let virtual_pages = round(virtual_pages.clamp(real_pages, MAX_VIRTUAL_PAGES));

        // Pilot/BWS uses a multiple of 512 pixels per line for byte color
        let effective_pixels_per_line = if display.display_type == DisplayType::Monochrome {
            display.width
        } else {
            display.width.div_ceil(512) * 512
        };
        let display_words = (effective_pixels_per_line * display.display_type.bit_depth())
            .div_ceil(WORD_BITS)
            * display.height;
        let display_page_size = display_words.div_ceil(WORDS_PER_PAGE);

        let word_count = (real_pages + display_page_size) * WORDS_PER_PAGE;
        let mut mem = Mem {
            words: vec![0u16; word_count as usize],
            page_map: vec![0u32; (virtual_pages + display_page_size) as usize],
            page_flags: vec![0u16; (virtual_pages + display_page_size) as usize],
            last_virtual_address: virtual_pages * WORDS_PER_PAGE - 1,
            last_virtual_page: virtual_pages - 1,
            last_real_page: real_pages - 1,
            display_type: display.display_type,
            effective_pixels_per_line,
            display_pixel_width: display.width,
            display_pixel_height: display.height,
            display_first_real_page: real_pages,
            display_page_size,
            display_first_mapped_virtual_page: 0,
            v_display_from: 0,
            v_display_to: 0,
            pixels_per_word: 1,
            display_words_per_line: 1,
            c_lp_read: PageCache::new(),
            c_lp_write: PageCache::new(),
            c_mds_read: PageCache::new(),
            c_mds_write: PageCache::new(),
            c_code_read: PageCache::new(),
        };
        mem.create_initial_page_mapping();
        if display.display_type == DisplayType::Monochrome {
            mem.initialize_display_memory();
        } else {
            mem.initialize_color_display_memory();
        }
        Ok(mem)
    }

    /// (Re-)create the initial Guam virtual memory map:
    /// the IO area (virtual pages 128..256) is mapped to real pages 0..128,
    /// virtual pages 0..128 to real pages 128..256, all other real pages
    /// to the same virtual page, the rest of virtual memory is vacant.
    pub fn create_initial_page_mapping(&mut self) {
        self.invalidate_caches();
        let mut real_page = 0u32;
        let mut vpage = IOAREA_START_VPAGE;
        while real_page < IOAREA_PAGECOUNT {
            self.page_map[vpage as usize] = real_page * WORDS_PER_PAGE;
            self.page_flags[vpage as usize] = MAPFLAGS_CLEAR;
            real_page += 1;
            vpage += 1;
        }
        vpage = 0;
        while real_page < PAGES_PER_SEGMENT {
            self.page_map[vpage as usize] = real_page * WORDS_PER_PAGE;
            self.page_flags[vpage as usize] = MAPFLAGS_CLEAR;
            real_page += 1;
            vpage += 1;
        }
        for i in PAGES_PER_SEGMENT..=self.last_real_page {
            self.page_map[i as usize] = i * WORDS_PER_PAGE;
            self.page_flags[i as usize] = MAPFLAGS_CLEAR;
        }
        for i in (self.last_real_page + 1)..=self.last_virtual_page {
            self.page_map[i as usize] = 0;
            self.page_flags[i as usize] = MAPFLAGS_VACANT;
        }
    }

    // pattern showing that the display was not yet initialized by Pilot
    fn initialize_display_memory(&mut self) {
        const TEMPLATE: [u16; 16] = [
            0b1000000000000001,
            0b0100000000000010,
            0b0010000000000100,
            0b0001000000001000,
            0b0000100000010000,
            0b0000010000100000,
            0b0000001001000000,
            0b0000000110000000,
            0b0000000110000000,
            0b0000001001000000,
            0b0000010000100000,
            0b0000100000010000,
            0b0001000000001000,
            0b0010000000000100,
            0b0100000000000010,
            0b1000000000000001,
        ];
        let mut w = (self.display_first_real_page * WORDS_PER_PAGE) as usize;
        let words_per_line = self.display_pixel_width / WORD_BITS;
        let mut ti = 0;
        for _ in 0..self.display_pixel_height {
            for _ in 0..words_per_line {
                self.words[w] = TEMPLATE[ti];
                w += 1;
            }
            ti = (ti + 1) % TEMPLATE.len();
        }
    }

    fn initialize_color_display_memory(&mut self) {
        const TEMPLATE: [u16; 128] = [
            0x0100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0001, //
            0x0001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0100, //
            0x0000, 0x0100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0001, 0x0000, //
            0x0000, 0x0001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0100, 0x0000, //
            0x0000, 0x0000, 0x0100, 0x0000, 0x0000, 0x0001, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0001, 0x0000, 0x0000, 0x0100, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0000, 0x0100, 0x0001, 0x0000, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0000, 0x0001, 0x0100, 0x0000, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0000, 0x0001, 0x0100, 0x0000, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0000, 0x0100, 0x0001, 0x0000, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0001, 0x0000, 0x0000, 0x0100, 0x0000, 0x0000, //
            0x0000, 0x0000, 0x0100, 0x0000, 0x0000, 0x0001, 0x0000, 0x0000, //
            0x0000, 0x0001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0100, 0x0000, //
            0x0000, 0x0100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0001, 0x0000, //
            0x0001, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0100, //
            0x0100, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0001, //
        ];
        let mut w = (self.display_first_real_page * WORDS_PER_PAGE) as usize;
        let words_per_line = self.effective_pixels_per_line / 2;
        let mut tl = 0usize;
        for _ in 0..self.display_pixel_height {
            for _ in 0..words_per_line {
                w += 1; // Dwarf: displayWord is incremented before the modulo is taken
                self.words[w - 1] = TEMPLATE[tl + (w % 8)];
            }
            tl += 8;
            if tl >= TEMPLATE.len() {
                tl = 0;
            }
        }
    }

    /*
     * geometry
     */

    /// number of addressable virtual pages
    pub fn virtual_pages(&self) -> u32 {
        self.last_virtual_page + 1
    }

    /// number of real pages available for mapping (without display memory)
    pub fn real_pages(&self) -> u32 {
        self.last_real_page + 1
    }

    /*
     * map handling
     */

    fn invalidate_caches(&mut self) {
        self.c_lp_read = PageCache::new();
        self.c_lp_write = PageCache::new();
        self.c_mds_read = PageCache::new();
        self.c_mds_write = PageCache::new();
        self.c_code_read = PageCache::new();
    }

    fn invalidate_caches_for(&mut self, vpage: u32) {
        let base = vpage << 8;
        for c in [
            &mut self.c_lp_read,
            &mut self.c_lp_write,
            &mut self.c_mds_read,
            &mut self.c_mds_write,
            &mut self.c_code_read,
        ] {
            if c.vpage == base {
                *c = PageCache::new();
            }
        }
    }

    /// SM / SMF: set the mapping for a virtual page. Errors correspond to a
    /// PrincOps `ERROR` (invalid virtual or real page).
    pub fn set_map(&mut self, virtual_page: u32, real_page: u32, flags: u16) -> Result<(), String> {
        self.set_map_ext(virtual_page, real_page, flags, false)
    }

    fn set_map_ext(&mut self, vp: u32, rp: u32, flags: u16, is_display_mem: bool) -> Result<(), String> {
        if vp > self.last_virtual_page {
            return Err(format!("SM / setMap :: virtualPageNo out of range: {vp}"));
        }
        self.invalidate_caches_for(vp);
        let vpi = vp as usize;
        if is_vacant(flags) {
            self.page_map[vpi] = 0;
        } else if is_display_mem
            && rp >= self.last_real_page
            && rp <= self.last_real_page + self.display_page_size
        {
            self.page_map[vpi] = rp << ADDRESSBITS_IN_PAGE;
        } else if rp > self.last_real_page {
            self.page_flags[vpi] = MAPFLAGS_VACANT;
            self.page_map[vpi] = 0;
            return Err(format!("SM / setMap :: realPageNo out of range: {rp}"));
        } else {
            self.page_map[vpi] = rp << ADDRESSBITS_IN_PAGE;
        }
        self.page_flags[vpi] = flags;
        Ok(())
    }

    /// GMF: map flags of a virtual page (vacant if outside virtual memory)
    pub fn vpage_flags(&self, vp: u32) -> u16 {
        if vp > self.last_virtual_page {
            return MAPFLAGS_VACANT;
        }
        self.page_flags[vp as usize]
    }

    /// GMF: real page of a virtual page (0 if outside virtual memory)
    pub fn vpage_real_page(&self, vp: u32) -> u32 {
        if vp > self.last_virtual_page {
            return 0;
        }
        self.page_map[vp as usize] >> ADDRESSBITS_IN_PAGE
    }

    /// Set the flags of a mapped page, returning the old flags (used for germ loading).
    pub fn set_vpage_flags(&mut self, vp: u32, new_flags: u16) -> u16 {
        if vp > self.last_virtual_page {
            return MAPFLAGS_VACANT;
        }
        let curr = self.page_flags[vp as usize];
        if !is_vacant(curr) {
            self.page_flags[vp as usize] = new_flags;
            self.invalidate_caches_for(vp);
        }
        curr
    }

    /// can the long pointer be read (i.e. is the page mapped)?
    pub fn is_readable(&self, lp: u32) -> bool {
        !is_vacant(self.vpage_flags(lp >> ADDRESSBITS_IN_PAGE))
    }

    /// can the long pointer be written (i.e. is the page not write protected)?
    pub fn is_writable(&self, lp: u32) -> bool {
        !is_protected(self.vpage_flags(lp >> ADDRESSBITS_IN_PAGE))
    }

    /// Translate a virtual address to a real address, updating the map flags.
    pub fn get_real_address(&mut self, lp: u32, for_write: bool) -> Result<u32, MemFault> {
        if lp > self.last_virtual_address {
            return Err(MemFault::Pointer);
        }
        let page = (lp >> ADDRESSBITS_IN_PAGE) as usize;
        if page == 0 {
            return Err(MemFault::Pointer);
        }
        let mut flags = self.page_flags[page];
        if flags == MAPFLAGS_VACANT {
            return Err(MemFault::Page(lp));
        }
        if for_write {
            if is_protected(flags) {
                return Err(MemFault::WriteProtect(lp));
            }
            flags |= MAPFLAGS_REFERENCED | MAPFLAGS_DIRTY;
        } else {
            flags |= MAPFLAGS_REFERENCED;
        }
        self.page_flags[page] = flags;
        Ok(self.page_map[page] + (lp & 0xFF))
    }

    /// Debug read: no map flag changes, 0xFFFF if unmapped.
    pub fn raw_read(&self, lp: u32) -> u16 {
        if lp > self.last_virtual_address {
            return 0xFFFF;
        }
        let page = (lp >> ADDRESSBITS_IN_PAGE) as usize;
        if is_vacant(self.page_flags[page]) {
            return 0xFFFF;
        }
        self.words[(self.page_map[page] + (lp & 0xFF)) as usize]
    }

    /*
     * trap-aware accessors used by the CPU (with page caches)
     */

    #[inline(always)]
    pub(crate) fn read_lp(&mut self, lp: u32) -> Result<u16, MemFault> {
        let vp = lp & 0xFFFF_FF00;
        if vp != self.c_lp_read.vpage {
            self.c_lp_read.rbase = self.get_real_address(vp, false)?;
            self.c_lp_read.vpage = vp;
        }
        Ok(self.words[(self.c_lp_read.rbase | (lp & 0xFF)) as usize])
    }

    #[inline(always)]
    pub(crate) fn write_lp(&mut self, lp: u32, value: u16) -> Result<(), MemFault> {
        let vp = lp & 0xFFFF_FF00;
        if vp != self.c_lp_write.vpage {
            self.c_lp_write.rbase = self.get_real_address(vp, true)?;
            self.c_lp_write.vpage = vp;
        }
        self.words[(self.c_lp_write.rbase | (lp & 0xFF)) as usize] = value;
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn read_mds_lp(&mut self, lp: u32) -> Result<u16, MemFault> {
        let vp = lp & 0xFFFF_FF00;
        if vp != self.c_mds_read.vpage {
            self.c_mds_read.rbase = self.get_real_address(vp, false)?;
            self.c_mds_read.vpage = vp;
        }
        Ok(self.words[(self.c_mds_read.rbase | (lp & 0xFF)) as usize])
    }

    #[inline(always)]
    pub(crate) fn write_mds_lp(&mut self, lp: u32, value: u16) -> Result<(), MemFault> {
        let vp = lp & 0xFFFF_FF00;
        if vp != self.c_mds_write.vpage {
            self.c_mds_write.rbase = self.get_real_address(vp, true)?;
            self.c_mds_write.vpage = vp;
        }
        self.words[(self.c_mds_write.rbase | (lp & 0xFF)) as usize] = value;
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn read_code_lp(&mut self, lp: u32) -> Result<u16, MemFault> {
        let vp = lp & 0xFFFF_FF00;
        if vp != self.c_code_read.vpage {
            self.c_code_read.rbase = self.get_real_address(vp, false)?;
            self.c_code_read.vpage = vp;
        }
        Ok(self.words[(self.c_code_read.rbase | (lp & 0xFF)) as usize])
    }

    /*
     * non-trapping accessors for agents and machine setup
     */

    /// Read a word; returns the fault if the address is not readable.
    pub fn try_read_word(&mut self, lp: u32) -> Result<u16, MemFault> {
        self.read_lp(lp)
    }

    /// Write a word; returns the fault if the address is not writable.
    pub fn try_write_word(&mut self, lp: u32, value: u16) -> Result<(), MemFault> {
        self.write_lp(lp, value)
    }

    /// Read a word (setting the referenced flag), 0 if the address is not readable.
    pub fn read_word(&mut self, lp: u32) -> u16 {
        self.read_lp(lp).unwrap_or(0)
    }

    /// Write a word (setting referenced/dirty flags), ignored if not writable.
    pub fn write_word(&mut self, lp: u32, value: u16) {
        let _ = self.write_lp(lp, value);
    }

    /// Read a double word (low word at `lp`, high word at `lp + 1`).
    pub fn read_dbl_word(&mut self, lp: u32) -> u32 {
        let low = self.read_word(lp) as u32;
        let high = self.read_word(lp.wrapping_add(1)) as u32;
        (high << 16) | low
    }

    /// Write a double word (low word at `lp`, high word at `lp + 1`).
    pub fn write_dbl_word(&mut self, lp: u32, value: u32) {
        self.write_word(lp, value as u16);
        self.write_word(lp.wrapping_add(1), (value >> 16) as u16);
    }

    /// Read `out.len()` words starting at `lp` (0 for unreadable words).
    pub fn read_words(&mut self, lp: u32, out: &mut [u16]) {
        for (i, w) in out.iter_mut().enumerate() {
            *w = self.read_word(lp.wrapping_add(i as u32));
        }
    }

    /// Write the words starting at `lp` (unwritable words are skipped).
    pub fn write_words(&mut self, lp: u32, data: &[u16]) {
        for (i, w) in data.iter().enumerate() {
            self.write_word(lp.wrapping_add(i as u32), *w);
        }
    }

    /// Direct access to real memory (real word address), e.g. for DMA-like agents.
    pub fn real_words(&self) -> &[u16] {
        &self.words
    }

    /// Mutable direct access to real memory; does not change map flags.
    pub fn real_words_mut(&mut self) -> &mut [u16] {
        &mut self.words
    }

    /*
     * display mapping and access
     */

    /// Map the display memory into virtual memory starting at `to_virtual_page`.
    pub fn map_display_memory(&mut self, to_virtual_page: u32) -> Result<(), String> {
        let real_disp_mem = self.last_real_page + 1;
        for i in 0..self.display_page_size {
            self.set_map_ext(to_virtual_page + i, real_disp_mem + i, MAPFLAGS_CLEAR, true)?;
        }
        self.display_first_mapped_virtual_page = to_virtual_page;
        self.v_display_from = to_virtual_page * WORDS_PER_PAGE;
        self.v_display_to = (to_virtual_page + self.display_page_size) * WORDS_PER_PAGE;
        self.pixels_per_word = if self.display_type == DisplayType::ByteColor { 2 } else { 16 };
        self.display_words_per_line = self.effective_pixels_per_line / self.pixels_per_word;
        Ok(())
    }

    pub fn is_in_display_memory(&self, vaddr: u32) -> bool {
        vaddr >= self.v_display_from && vaddr < self.v_display_to
    }

    /// display y coordinate for a virtual address + pixel offset (None if not in display memory)
    pub fn display_y(&self, vaddr: u32, pixel_offset: u32) -> Option<u32> {
        if !self.is_in_display_memory(vaddr) {
            return None;
        }
        let w = (vaddr - self.v_display_from) + pixel_offset / self.pixels_per_word;
        Some(w / self.display_words_per_line)
    }

    /// display x coordinate for a virtual address + pixel offset (None if not in display memory)
    pub fn display_x(&self, vaddr: u32, pixel_offset: u32) -> Option<u32> {
        if !self.is_in_display_memory(vaddr) {
            return None;
        }
        let w = (vaddr - self.v_display_from) + pixel_offset / self.pixels_per_word;
        let w = w % self.display_words_per_line;
        Some(w * self.pixels_per_word + pixel_offset % self.pixels_per_word)
    }

    /// the display memory words (real memory behind the mappable real pages)
    pub fn display_words(&self) -> &[u16] {
        let start = (self.display_first_real_page * WORDS_PER_PAGE) as usize;
        let end = start + (self.display_page_size * WORDS_PER_PAGE) as usize;
        &self.words[start..end]
    }

    /// first virtual page where the display is mapped (0 = not yet mapped)
    pub fn display_virtual_page(&self) -> u32 {
        self.display_first_mapped_virtual_page
    }

    /// first real page of the display memory
    pub fn display_real_page(&self) -> u32 {
        self.display_first_real_page
    }

    /// number of pages of the display memory
    pub fn display_page_size(&self) -> u32 {
        self.display_page_size
    }

    pub fn display_type(&self) -> DisplayType {
        self.display_type
    }

    pub fn display_pixel_width(&self) -> u32 {
        self.display_pixel_width
    }

    pub fn display_pixel_height(&self) -> u32 {
        self.display_pixel_height
    }

    /// pixels per scan line in memory (for byte color rounded up to a multiple of 512)
    pub fn display_pixels_per_line(&self) -> u32 {
        self.effective_pixels_per_line
    }

    /// words per scan line in display memory
    pub fn display_words_per_line(&self) -> u32 {
        (self.effective_pixels_per_line * self.display_type.bit_depth()).div_ceil(WORD_BITS)
    }

    /// mark all display pages as dirty (e.g. after a color table change)
    pub fn set_display_memory_dirty(&mut self) {
        if self.display_first_mapped_virtual_page == 0 {
            return;
        }
        for i in 0..self.display_page_size {
            self.set_vpage_flags(self.display_first_mapped_virtual_page + i, MAPFLAGS_DIRTY);
        }
    }

    /// Fill `dirty` with one flag per display page telling if the page was
    /// written since the last call (all pages are dirty if the display is not
    /// mapped), then reset the flags of the display pages.
    pub fn take_display_dirty_pages(&mut self, dirty: &mut Vec<bool>) {
        dirty.clear();
        let first = self.display_first_mapped_virtual_page;
        if first == 0 {
            dirty.resize(self.display_page_size as usize, true);
            return;
        }
        for i in 0..self.display_page_size {
            dirty.push(is_dirty(self.page_flags[(first + i) as usize]));
        }
        self.reset_display_pages_flags();
    }

    /// Reset the flags of all display pages (they will be marked dirty again
    /// on the next write).
    pub fn reset_display_pages_flags(&mut self) {
        let first = self.display_first_mapped_virtual_page;
        if first == 0 {
            return;
        }
        for i in 0..self.display_page_size {
            let vp = first + i;
            self.page_flags[vp as usize] = MAPFLAGS_CLEAR;
            self.invalidate_caches_for(vp);
        }
    }

    /// Find where the display real memory is mapped into virtual memory
    /// (e.g. after a world-swap), marking the display pages dirty.
    pub fn locate_real_display_memory_in_vm_map(&mut self) -> bool {
        let base = self.display_first_real_page * WORDS_PER_PAGE;
        self.display_first_mapped_virtual_page = 0;
        for page in 1..self.page_map.len() {
            if self.page_map[page] == base && !is_vacant(self.page_flags[page]) {
                self.display_first_mapped_virtual_page = page as u32;
                for i in 0..self.display_page_size {
                    self.page_flags[page + i as usize] |= MAPFLAGS_DIRTY;
                }
                self.invalidate_caches();
                return true;
            }
        }
        false
    }

    /// debugging helper: textual dump of map entries
    pub fn dump_vm_map(&self, first_page: u32, count: u32) -> String {
        let mut s = String::new();
        for page in first_page..first_page.saturating_add(count) {
            if page as usize >= self.page_map.len() {
                s.push_str(&format!("page 0x{page:06X} -> out of VM\n"));
                continue;
            }
            let flags = self.page_flags[page as usize] & MAPFLAGS_MASK;
            if flags == MAPFLAGS_VACANT {
                s.push_str(&format!("page 0x{page:06X} -> vacant\n"));
            } else {
                s.push_str(&format!(
                    "page 0x{:06X} -> real 0x{:06X} {}{}{}\n",
                    page,
                    self.page_map[page as usize],
                    if flags & MAPFLAGS_PROTECTED != 0 { "R/O" } else { "r/w" },
                    if flags & MAPFLAGS_REFERENCED != 0 { " ref'ed" } else { "" },
                    if flags & MAPFLAGS_DIRTY != 0 { " dirty" } else { "" }
                ));
            }
        }
        s
    }
}
