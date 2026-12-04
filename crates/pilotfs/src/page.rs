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
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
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
        self.file.seek(SeekFrom::Start(n * PAGE as u64))?;
        self.file.write_all(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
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
