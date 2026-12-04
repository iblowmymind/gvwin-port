//! MakeVolume (NATIVINS 0x5108) and the logical-volume builder (0x5464).
//!
//! The new disk is all zeros except for: the two physical-volume roots (pages 0 and 5, from
//! GVWBASE.DAT pages 0 and 1, with the LV table filled in), and the two logical volumes
//! "Scavenger" (at page 10) and "User" (after it), each laid out by `build_lv`.
use crate::page::{Fields, PageStore, PAGE};
use std::io;

/// Errors with the NATIVINS longjmp/return codes.
#[derive(Debug)]
pub enum Error {
    Code(u32, &'static str),
    Io(io::Error),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Code(c, s) => write!(f, "NATIVINS error {c}: {s}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}

type Page = [u8; PAGE];

/// GVWBASE.DAT: the 10 template pages shipped with Setup.
pub struct Base<'a> {
    data: &'a [u8],
    pos: usize,
}
impl<'a> Base<'a> {
    pub fn new(data: &'a [u8]) -> Base<'a> {
        Base { data, pos: 0 }
    }
    /// fread of one page (short reads leave zeros and report the count, like the C runtime)
    fn read(&mut self, p: &mut Page) -> usize {
        let n = PAGE.min(self.data.len().saturating_sub(self.pos));
        p.fill(0);
        p[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        n
    }
}

/// Layout numbers MakeVolume derives from the requested size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub scavenger_pages: u32,
    pub user_pages: u32,
    pub total_pages: u32,
}

/// Size computation of NATIVINS 0x5108.
pub fn geometry(megabytes: u32) -> Geometry {
    let user = (megabytes << 20) >> 9;
    let scav = if (megabytes as i32) < 40 { 4000 } else { 7500 };
    let total = scav + user;
    let rounded = ((total + 0x2c) >> 5) << 5;
    let user = user + (rounded - (total + 13));
    Geometry { scavenger_pages: scav, user_pages: user, total_pages: rounded }
}

/// The largest size (MB) whose disk GVWMAIN can address (65535 cylinders of 32 pages).
pub fn max_megabytes() -> u32 {
    (1..=4095).rev().find(|&mb| geometry(mb).total_pages <= 65535 * 32).unwrap()
}

/// MakeVolume(disk, base, MB, incremental) with Setup's final argument 1 (no cache mode).
/// `disk` must already hold `geometry(mb).total_pages` zero pages.
pub fn make_volume(disk: &mut dyn PageStore, base: &[u8], megabytes: u32, incremental: bool) -> Result<Geometry, Error> {
    let g = geometry(megabytes);
    let (scav, user) = (g.scavenger_pages, g.user_pages);
    let mut base = Base::new(base);
    let mut pv0: Page = [0; PAGE];
    let mut pv1: Page = [0; PAGE];
    let n = base.read(&mut pv0) + base.read(&mut pv1);
    if n != 0x400 || pv0.r16(0) != 0xa28a || pv1.r16(0) != 0xa28a {
        return Err(Error::Code(4, "GVWBASE.DAT: bad physical volume roots"));
    }
    for pv in [&mut pv0, &mut pv1] {
        pv.w16(0x9c, 0);
        pv.w32(0x94, 0);
        pv.w16(0x80, 2);
        pv.w32(0xac, 0);
        pv.w32(0xb0, 10);
        pv.w32(0xa8, scav);
        pv.w32(0xb4, scav);
        pv.w32(0xc2, user);
        pv.w32(0xc6, 0);
        pv.w32(0xca, 10 + scav + 1);
        pv.w32(0xce, user);
    }
    let zero: Page = [0; PAGE];
    disk.write_page(0, &pv0)?;
    for p in 1..5 {
        disk.write_page(p, &zero)?;
    }
    disk.write_page(5, &pv1)?;
    for p in 6..10 {
        disk.write_page(p, &zero)?;
    }
    build_lv(disk, 10, scav, &mut base, incremental)?;
    build_lv(disk, 10 + scav + 1, user, &mut base, incremental)?;
    disk.flush()?;
    Ok(g)
}

/// NATIVINS 0x92b0 / 0x9234 write pages with the words byte-swapped (bit maps are built as
/// MSB-first byte streams and stored as Mesa words).
fn swap_words(p: &mut [u8]) {
    for w in p.chunks_exact_mut(2) {
        w.swap(0, 1);
    }
}

/// Set `count` bits starting at bit `start` (MSB first), NATIVINS 0x5c5c.
fn set_bits(buf: &mut [u8], start: u32, count: u32) {
    for b in start..start + count {
        buf[(b / 8) as usize] |= 0x80 >> (b % 8);
    }
}

/// Logical volume builder, NATIVINS 0x5464.
fn build_lv(disk: &mut dyn PageStore, start: u32, size: u32, base: &mut Base, incremental: bool) -> Result<(), Error> {
    let n30: u32 = 3;
    let n2c: u32 = if size > 0x4e20 { 12 } else { 4 };
    let n24: u32 = n2c.max(2 * n30 + 1);
    let mut root: Page = [0; PAGE];
    let mut marker: Page = [0; PAGE];
    if base.read(&mut root) + base.read(&mut marker) != 0x400 || root.r16(0) != 0xb2cb || marker.r16(0) != 0xd34d {
        return Err(Error::Code(4, "GVWBASE.DAT: bad logical volume root"));
    }
    let mut c: Page = [0; PAGE];
    let mut d: Page = [0; PAGE];
    if base.read(&mut c) + base.read(&mut d) != 0x400 || c.r16(0) != 0x6596 || c.r16(0) != d.r16(0) {
        return Err(Error::Code(4, "GVWBASE.DAT: bad volume map pages"));
    }
    let mut p3: Page = [0; PAGE];
    let mut p4: Page = [0; PAGE];
    let mut z: Page = [0; PAGE];
    let n28: u32 = (((size / 100 + 5) * 3) / 10 + 10).max(3);
    let n48 = 2 * n30 + n28 + n24 + n2c + 1;
    let n50 = (size + 0xfff) >> 12;
    let a = if incremental { n50 + 1 } else { (size >> 1).wrapping_sub(n48) };
    let b = a + n48;
    p3.w32(0, 0x14);
    p3.w16(4, 0x40);
    p3.w32(8, a);
    p3.w16(0xc, n48 as u16);
    p4.w32(0, 0x14);
    p4.w16(4, 0x40);
    p4.w32(8, b);
    p4.w16(0xc, n48 as u16);
    let ebx = b - n2c;
    for m in [&mut c, &mut d] {
        m.w16(0x10, 0);
        m.w16(0xe, n28 as u16);
        m.w16(0x12, n30 as u16);
        m.w32(0x14, n2c);
        m.w32(0x18, n24);
        m.w16(0x1c, 0);
        m.w32(0x20, 0);
        m.w32(0x24, a + n24 + 1);
        m.w32(0x28, n30 + a + n24 + 1);
        m.w32(0x2c, ebx);
        m.w32(0x30, a + 1);
        m.w32(0xae, n30 + n24 + b + 1);
        m.w32(0xb2, n24 + b + 1);
        m.w32(0xb6, n48 + ebx);
        m.w32(0xba, b + 1);
    }
    root.w32(0xb6, a);
    marker.w32(0x9e, a);
    root.w32(0xba, b);
    marker.w32(0xa2, b);
    root[0xfc] = 0;
    root[0xfd] = 0;
    marker[0xa6] = 0;
    marker[0xa7] = 0;
    root.w32(0xb2, 1);
    root.w32(0xfe, 0);
    root.w32(0xae, size.wrapping_sub(n48 + 1 + n48 + n50));

    // two copies of the volume file map / allocation descriptors
    let mut cur = a;
    for i in 0..2 {
        disk.write_page((cur + start) as u64, if i == 0 { &c } else { &d })?;
        cur += 1;
        for k in 0..n24 {
            disk.write_page((cur + start + k) as u64, &z)?;
        }
        cur += n24;
        disk.write_page((cur + start) as u64, &p3)?;
        for k in 0..n30 - 1 {
            disk.write_page((cur + 1 + start + k) as u64, &z)?;
        }
        cur += n30;
        disk.write_page((cur + start) as u64, &p4)?;
        for k in 0..n30 - 1 {
            disk.write_page((cur + 1 + start + k) as u64, &z)?;
        }
        cur += n30;
        z.w16(0, 0);
        z.w16(2, 2);
        for k in 0..n28 {
            disk.write_page((cur + start + k) as u64, &z)?;
        }
        cur += n28;
        z.w32(0, 2);
        for k in 0..n2c {
            disk.write_page((cur + start + k) as u64, &z)?;
        }
        cur += n2c;
        z.w32(0, 0);
    }

    // volume allocation map: pages start+1 .. start+n50
    let mut vam: Page = [0; PAGE];
    set_bits(&mut vam, 0, n50 + 1);
    swap_words(&mut vam);
    disk.write_page((start + 1) as u64, &vam)?;
    if n50 > 1 {
        let zero: Page = [0; PAGE];
        for k in 0..n50 - 1 {
            disk.write_page((start + 2 + k) as u64, &zero)?;
        }
    }
    let first = a >> 12;
    let last = (2 * n48 - 1 + a) >> 12;
    let count = last - first + 1;
    let mut map = vec![0u8; count as usize * PAGE];
    if first == 0 {
        set_bits(&mut map, 0, n50 + 1);
    }
    set_bits(&mut map, a - (first << 12), 2 * n48);
    swap_words(&mut map);
    for k in 0..count {
        let p: &Page = map[k as usize * PAGE..(k as usize + 1) * PAGE].try_into().unwrap();
        disk.write_page((start + 1 + first + k) as u64, p)?;
    }

    root.w32(0x3a, size);
    root.w16(0xac, 0);
    root.w32(0xae, size.wrapping_sub(n48 + 1 + n48 + n50));
    root.w32(0xb2, 1);
    root.w32(0xfe, 0);
    root.w32(0x10e, 0);
    disk.write_page(start as u64, &root)?;
    disk.write_page((start + size) as u64, &marker)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        assert_eq!(geometry(1020).total_pages, 2_096_480);
        assert_eq!(max_megabytes(), 1020);
    }
}
