//! Minimal read-only ISO 9660 reader (plus gzip unwrapping) so the GVWin CD images can be
//! used directly, on any OS, without mounting them.
use std::io::{Read, Seek, SeekFrom};

const SECTOR: u64 = 2048;

#[derive(Clone, Debug)]
pub struct IsoEntry {
    /// Path relative to the CD root, '/'-separated, version suffix (";1") removed, upper case.
    pub path: String,
    pub is_dir: bool,
    pub extent: u32,
    pub size: u32,
}

pub struct IsoImage<R: Read + Seek> {
    r: R,
    pub entries: Vec<IsoEntry>,
}

/// Open an image file; `.gz` images are inflated into memory first.
pub fn open_path(path: &std::path::Path) -> std::io::Result<IsoImage<std::io::Cursor<Vec<u8>>>> {
    let data = std::fs::read(path)?;
    let data = if data.len() > 2 && data[0] == 0x1f && data[1] == 0x8b {
        gunzip(&data)?
    } else {
        data
    };
    IsoImage::new(std::io::Cursor::new(data))
}

pub fn gunzip(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(bad("not a gzip file"));
    }
    let flg = data[3];
    let mut p = 10usize;
    if flg & 4 != 0 {
        let xlen = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
        p += 2 + xlen;
    }
    for bit in [8u8, 16] {
        if flg & bit != 0 {
            while p < data.len() && data[p] != 0 {
                p += 1;
            }
            p += 1;
        }
    }
    if flg & 2 != 0 {
        p += 2;
    }
    miniz_oxide::inflate::decompress_to_vec(&data[p..data.len() - 8])
        .map_err(|e| bad(&format!("inflate: {e:?}")))
}

impl<R: Read + Seek> IsoImage<R> {
    pub fn new(mut r: R) -> std::io::Result<Self> {
        let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
        let mut pvd = [0u8; 2048];
        r.seek(SeekFrom::Start(16 * SECTOR))?;
        r.read_exact(&mut pvd)?;
        if pvd[0] != 1 || &pvd[1..6] != b"CD001" {
            return Err(bad("no ISO 9660 primary volume descriptor"));
        }
        let root = &pvd[156..156 + 34];
        let extent = u32::from_le_bytes(root[2..6].try_into().unwrap());
        let size = u32::from_le_bytes(root[10..14].try_into().unwrap());
        let mut img = IsoImage {
            r,
            entries: Vec::new(),
        };
        img.walk(extent, size, "", 0)?;
        Ok(img)
    }

    fn walk(&mut self, extent: u32, size: u32, prefix: &str, depth: u32) -> std::io::Result<()> {
        if depth > 16 {
            return Ok(());
        }
        let mut buf = vec![0u8; size as usize];
        self.r.seek(SeekFrom::Start(extent as u64 * SECTOR))?;
        self.r.read_exact(&mut buf)?;
        let mut off = 0usize;
        let mut subdirs = Vec::new();
        while off < buf.len() {
            let len = buf[off] as usize;
            if len == 0 {
                // records do not cross sector boundaries
                off = (off / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            let rec = &buf[off..off + len];
            off += len;
            let nlen = rec[32] as usize;
            let name = &rec[33..33 + nlen];
            if name == [0] || name == [1] {
                continue;
            }
            let mut n = String::from_utf8_lossy(name).to_uppercase();
            if let Some(i) = n.find(';') {
                n.truncate(i);
            }
            if n.ends_with('.') {
                n.pop();
            }
            let e = IsoEntry {
                path: if prefix.is_empty() {
                    n
                } else {
                    format!("{prefix}/{n}")
                },
                is_dir: rec[25] & 2 != 0,
                extent: u32::from_le_bytes(rec[2..6].try_into().unwrap()),
                size: u32::from_le_bytes(rec[10..14].try_into().unwrap()),
            };
            if e.is_dir {
                subdirs.push(e.clone());
            }
            self.entries.push(e);
        }
        for d in subdirs {
            self.walk(d.extent, d.size, &d.path, depth + 1)?;
        }
        Ok(())
    }

    pub fn read(&mut self, e: &IsoEntry) -> std::io::Result<Vec<u8>> {
        let mut v = vec![0u8; e.size as usize];
        self.r.seek(SeekFrom::Start(e.extent as u64 * SECTOR))?;
        self.r.read_exact(&mut v)?;
        Ok(v)
    }

    /// Extract every file below the root into `dst`, expanding SZDD files in place (keeping
    /// their compressed names, as the real names are only known from the INF/PACKDESC files).
    pub fn extract_all(&mut self, dst: &std::path::Path, expand: bool) -> std::io::Result<usize> {
        let files: Vec<IsoEntry> = self.entries.iter().filter(|e| !e.is_dir).cloned().collect();
        for e in &files {
            let data = self.read(e)?;
            let p = dst.join(&e.path);
            if let Some(par) = p.parent() {
                std::fs::create_dir_all(par)?;
            }
            let data = if expand {
                crate::szdd::expand(&data).unwrap_or(data)
            } else {
                data
            };
            std::fs::write(p, data)?;
        }
        Ok(files.len())
    }
}
