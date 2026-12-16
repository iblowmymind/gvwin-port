//! Page-level storage for a virtual disk. Pages are 512 bytes; Mesa words are stored
//! little-endian (as GVWMAIN keeps them in memory).
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const PAGE: usize = 512;

pub trait PageStore {
    /// Number of pages.
    fn pages(&self) -> u64;
    fn read_page(&mut self, n: u64, buf: &mut [u8; PAGE]) -> io::Result<()>;
    fn write_page(&mut self, n: u64, buf: &[u8; PAGE]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A plain GVWIN001.DSK file (what GVWMAIN and the original Setup use).
pub struct RawDisk {
    file: File,
    pages: u64,
}

impl RawDisk {
    /// Create (or truncate) a disk of `pages` zero pages. The file is extended with set_len, so
    /// on file systems with sparse files the zero pages take no space.
    pub fn create(path: &Path, pages: u64) -> io::Result<RawDisk> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.set_len(pages * PAGE as u64)?;
        Ok(RawDisk { file, pages })
    }
    pub fn open(path: &Path) -> io::Result<RawDisk> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let pages = file.metadata()?.len() / PAGE as u64;
        Ok(RawDisk { file, pages })
    }
}

impl PageStore for RawDisk {
    fn pages(&self) -> u64 {
        self.pages
    }
    fn read_page(&mut self, n: u64, buf: &mut [u8; PAGE]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(n * PAGE as u64))?;
        self.file.read_exact(buf)
    }
    fn write_page(&mut self, n: u64, buf: &[u8; PAGE]) -> io::Result<()> {
        if n >= self.pages {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "page beyond the end of the disk",
            ));
        }
        self.file.seek(SeekFrom::Start(n * PAGE as u64))?;
        self.file.write_all(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        // to the medium: on UEFI the firmware's FAT driver caches writes until then
        self.file.sync_data()
    }
}

/// Little-endian field access inside a page buffer (byte offsets as in NATIVINS).
pub trait Fields {
    fn w16(&mut self, off: usize, v: u16);
    fn w32(&mut self, off: usize, v: u32);
    fn r16(&self, off: usize) -> u16;
    fn r32(&self, off: usize) -> u32;
}
impl Fields for [u8] {
    fn w16(&mut self, off: usize, v: u16) {
        self[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn w32(&mut self, off: usize, v: u32) {
        self[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn r16(&self, off: usize) -> u16 {
        u16::from_le_bytes([self[off], self[off + 1]])
    }
    fn r32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self[off..off + 4].try_into().unwrap())
    }
}

/// A dynamically allocated disk ("GVWDSK" container): the logical size is fixed, but storage
/// is only allocated for 64-page blocks that have been written with non-zero data.
///
/// Layout (little-endian): 0 magic `GVWDSK\0\x01`, 8 block pages (u32), 12 reserved (u32),
/// 16 logical pages (u64), 24 table offset (u64, 4096); the table holds one u64 file offset
/// per block (0 = not allocated, reads as zeros); blocks follow, 4096-byte aligned.
pub struct DynamicDisk {
    file: File,
    pages: u64,
    block_pages: u64,
    table_off: u64,
    table: Vec<u64>,
    end: u64,
}

pub const DYNAMIC_MAGIC: &[u8; 8] = b"GVWDSK\0\x01";
const BLOCK_PAGES: u64 = 64;

impl DynamicDisk {
    pub fn create(path: &Path, pages: u64) -> io::Result<DynamicDisk> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        let nblocks = pages.div_ceil(BLOCK_PAGES);
        let table_off = 4096u64;
        let mut hdr = vec![0u8; 4096];
        hdr[..8].copy_from_slice(DYNAMIC_MAGIC);
        hdr[8..12].copy_from_slice(&(BLOCK_PAGES as u32).to_le_bytes());
        hdr[16..24].copy_from_slice(&pages.to_le_bytes());
        hdr[24..32].copy_from_slice(&table_off.to_le_bytes());
        file.write_all(&hdr)?;
        file.write_all(&vec![0u8; nblocks as usize * 8])?;
        let end = (table_off + nblocks * 8).div_ceil(4096) * 4096;
        file.set_len(end)?;
        Ok(DynamicDisk {
            file,
            pages,
            block_pages: BLOCK_PAGES,
            table_off,
            table: vec![0; nblocks as usize],
            end,
        })
    }
    pub fn open(path: &Path) -> io::Result<DynamicDisk> {
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let mut hdr = [0u8; 32];
        file.read_exact(&mut hdr)?;
        if &hdr[..8] != DYNAMIC_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a GVWDSK container",
            ));
        }
        let block_pages = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as u64;
        let pages = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
        let table_off = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
        let nblocks = pages.div_ceil(block_pages) as usize;
        let mut raw = vec![0u8; nblocks * 8];
        file.seek(SeekFrom::Start(table_off))?;
        file.read_exact(&mut raw)?;
        let table: Vec<u64> = raw
            .chunks_exact(8)
            .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let end = file.metadata()?.len().div_ceil(4096) * 4096;
        Ok(DynamicDisk {
            file,
            pages,
            block_pages,
            table_off,
            table,
            end,
        })
    }
    /// Bytes of storage in use.
    pub fn allocated_bytes(&self) -> u64 {
        self.table.iter().filter(|&&o| o != 0).count() as u64 * self.block_pages * PAGE as u64
    }
}

impl PageStore for DynamicDisk {
    fn pages(&self) -> u64 {
        self.pages
    }
    fn read_page(&mut self, n: u64, buf: &mut [u8; PAGE]) -> io::Result<()> {
        if n >= self.pages {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "page beyond the disk",
            ));
        }
        let off = self.table[(n / self.block_pages) as usize];
        if off == 0 {
            buf.fill(0);
            return Ok(());
        }
        self.file
            .seek(SeekFrom::Start(off + (n % self.block_pages) * PAGE as u64))?;
        self.file.read_exact(buf)
    }
    fn write_page(&mut self, n: u64, buf: &[u8; PAGE]) -> io::Result<()> {
        if n >= self.pages {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "page beyond the disk",
            ));
        }
        let b = (n / self.block_pages) as usize;
        if self.table[b] == 0 {
            if buf.iter().all(|&x| x == 0) {
                return Ok(());
            }
            let off = self.end;
            self.end += self.block_pages * PAGE as u64;
            self.file.set_len(self.end)?;
            self.table[b] = off;
            self.file
                .seek(SeekFrom::Start(self.table_off + b as u64 * 8))?;
            self.file.write_all(&off.to_le_bytes())?;
        }
        self.file.seek(SeekFrom::Start(
            self.table[b] + (n % self.block_pages) * PAGE as u64,
        ))?;
        self.file.write_all(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_data()
    }
}

/// Open a disk in either format (detected from the first bytes).
pub fn open_disk(path: &Path) -> io::Result<Box<dyn PageStore>> {
    let mut magic = [0u8; 8];
    let n = File::open(path)?.read(&mut magic)?;
    if n == 8 && &magic == DYNAMIC_MAGIC {
        Ok(Box::new(DynamicDisk::open(path)?))
    } else {
        Ok(Box::new(RawDisk::open(path)?))
    }
}

/// Copy every page of `from` into `to` (zero pages are skipped for dynamic targets).
pub fn copy_pages(from: &mut dyn PageStore, to: &mut dyn PageStore) -> io::Result<()> {
    let mut buf = [0u8; PAGE];
    for n in 0..from.pages().min(to.pages()) {
        from.read_page(n, &mut buf)?;
        to.write_page(n, &buf)?;
    }
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamic_roundtrip() {
        let p = std::env::temp_dir().join(format!("gvwdsk-test-{}.dsk", std::process::id()));
        {
            let mut d = DynamicDisk::create(&p, 1000).unwrap();
            let mut pg = [0u8; PAGE];
            pg[0] = 7;
            d.write_page(500, &pg).unwrap();
            d.write_page(3, &[0u8; PAGE]).unwrap();
            assert_eq!(d.allocated_bytes(), 64 * 512);
        }
        let mut d = open_disk(&p).unwrap();
        assert_eq!(d.pages(), 1000);
        let mut pg = [1u8; PAGE];
        d.read_page(500, &mut pg).unwrap();
        assert_eq!(pg[0], 7);
        d.read_page(10, &mut pg).unwrap();
        assert!(pg.iter().all(|&b| b == 0));
        std::fs::remove_file(p).unwrap();
    }
}
