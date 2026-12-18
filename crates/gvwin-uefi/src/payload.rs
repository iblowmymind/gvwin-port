//! First boot: as the packaged desktop builds do (src/frontend/userdata.rs), an installation is
//! unpacked from `gvwin-data.tar.xz` when the GVWin directory holds none. The bare-metal zip
//! puts the archive beside the `EFI` folder, so copying both onto an ESP is the whole setup.
//!
//! The archive is a ustar / GNU tar compressed with xz. The virtual disk is written as a GVWDSK
//! container (only blocks with data take space), so even a small ESP holds the 1 GB disk.
use std::io::Read;
use std::path::{Path, PathBuf};

pub const PAYLOAD_NAME: &str = "gvwin-data.tar.xz";

/// `name` in `dir`, any letter case.
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    // the name as it is first: FAT matches it in any case; listing the directory is for
    // case-sensitive hosts (and needs the absolute path on UEFI, see `dir_entries`)
    let exact = dir.join(name);
    if exact.exists() {
        return Some(exact);
    }
    crate::payload::dir_entries(dir).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)).map(|e| e.path())
}

/// `std::fs::read_dir`, which on UEFI opens a directory only by its full device path
/// (`PciRoot(..)/\GVWIN`; `\GVWIN` gives "Volume Not Found", though files open that way).
pub fn dir_entries(dir: &Path) -> std::io::Result<std::fs::ReadDir> {
    std::fs::read_dir(std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

/// True when `dir` holds settings (config.toml, or GVWIN.INI from an older archive) and the
/// disk they name.
pub fn installed(dir: &Path) -> bool {
    gvwin::frontend::settings::installed_disk(dir).is_some() && !dir.join(MARKER).exists()
}

/// Present in the directory while an archive is being unpacked into it: an archive that was
/// cut short leaves its settings and disk (they come first), and the next boot must not take
/// that for an installation. Files already complete are kept when unpacking starts again.
const MARKER: &str = "UNPACKING.TXT";

/// The archive: at the root of the boot volume, in the GVWin directory or beside the program.
pub fn find(dir: &Path) -> Option<PathBuf> {
    let mut c = vec![PathBuf::from("\\").join(PAYLOAD_NAME), dir.join(PAYLOAD_NAME)];
    if let Ok(d) = std::env::current_dir() {
        c.push(d.join(PAYLOAD_NAME));
    }
    c.into_iter().find(|p| p.is_file())
}

/// Octal (or GNU base-256) number field of a tar header.
fn number(f: &[u8]) -> u64 {
    if f[0] & 0x80 != 0 {
        // more than 64 bits saturates (and is refused by the size check)
        return f[1..].iter().fold(0u64, |n, &b| if n >> 56 != 0 { u64::MAX } else { n << 8 | b as u64 });
    }
    f.iter().skip_while(|&&b| b == b' ').take_while(|&&b| (b'0'..=b'7').contains(&b)).fold(0u64, |n, &b| n * 8 + (b - b'0') as u64)
}

/// A tar header's checksum (bytes 148..156) matches its contents (summed with the field as
/// spaces; old tars summed signed bytes).
fn header_ok(h: &[u8; 512]) -> bool {
    let want = number(&h[148..156]);
    let (mut unsigned, mut signed) = (0u64, 0i64);
    for (i, &b) in h.iter().enumerate() {
        let b = if (148..156).contains(&i) { b' ' } else { b };
        unsigned += b as u64;
        signed += b as i8 as i64;
    }
    want == unsigned || want as i64 == signed
}

/// The largest long-name / pax header entry read into memory.
const MAX_META: u64 = 1 << 20;
/// The largest file size taken from a header (a corrupt size field is refused, not obeyed).
const MAX_SIZE: u64 = 1 << 40;
/// The xz decoder's memory limit (KiB): the archive is made with presets far below it.
const XZ_MEM_LIMIT_KB: u32 = 512 * 1024;

fn cstr(f: &[u8]) -> String {
    String::from_utf8_lossy(&f[..f.iter().position(|&b| b == 0).unwrap_or(f.len())]).into_owned()
}

/// Where unpacked data goes.
enum Sink {
    Skip,
    /// a raw disk or a container, decided by its first bytes
    DiskOrFile(PathBuf, u64),
    File(std::fs::File),
    Disk(pilotfs::DynamicDisk, u64),
}

/// The temporary name a file is unpacked under: a file that is there is complete.
fn part_name(leaf: &str) -> String {
    format!("{leaf}.part")
}

/// Unpack `archive` into `dir`, keeping files already there. `progress` gets the compressed
/// bytes read so far.
pub fn unpack(archive: &Path, dir: &Path, mut progress: impl FnMut(u64)) -> Result<usize, String> {
    use std::io::Write;
    let fail = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(dir).map_err(|e| fail(dir, e))?;
    let file = std::fs::File::open(archive).map_err(|e| fail(archive, e))?;
    let marker = dir.join(MARKER);
    std::fs::write(&marker, "GVWin is being set up from gvwin-data.tar.xz here; it starts again on the next boot.\r\n")
        .map_err(|e| fail(&marker, e))?;
    let read = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let counted = Counted { inner: file, n: read.clone(), buf: vec![0; 1 << 20], at: 0, len: 0 };
    let mut xz = Xz(lzma_rust2::XzReader::new_mem_limit(counted, false, XZ_MEM_LIMIT_KB));
    let bad = |what: &str| format!("{}: {what} (the archive is damaged or incomplete; copy it again)", archive.display());
    let mut hdr = [0u8; 512];
    let mut long_name: Option<String> = None;
    let mut written = 0;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        // the archive ends with zero blocks; running out of data before them is truncation
        xz.read_exact(&mut hdr).map_err(|e| bad(&format!("{e}")))?;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        if !header_ok(&hdr) {
            return Err(bad("a tar header's checksum is wrong"));
        }
        let size = number(&hdr[124..136]);
        if size > MAX_SIZE {
            return Err(bad("a tar header gives an impossible size"));
        }
        let kind = hdr[156];
        let mut name = cstr(&hdr[..100]);
        if &hdr[257..262] == b"ustar" && hdr[345] != 0 {
            name = format!("{}/{name}", cstr(&hdr[345..500]));
        }
        let padded = size.div_ceil(512) * 512;
        // GNU long names and pax headers carry the next entry's name
        if kind == b'L' || kind == b'x' {
            if padded > MAX_META {
                return Err(bad("a long-name header is too large"));
            }
            let mut data = vec![0u8; padded as usize];
            xz.read_exact(&mut data).map_err(|e| bad(&format!("{e}")))?;
            let data = &data[..size as usize];
            long_name = if kind == b'L' {
                Some(cstr(data))
            } else {
                String::from_utf8_lossy(data).lines().find_map(|l| l.split_once(" path=").map(|(_, p)| p.to_string()))
            };
            continue;
        }
        let name = long_name.take().unwrap_or(name);
        let rel: Vec<&str> = name.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
        let safe = !rel.is_empty() && !rel.contains(&"..");
        let mut dest = dir.to_path_buf();
        for part in rel.iter().take(rel.len().saturating_sub(1)) {
            dest.push(part);
        }
        let leaf = rel.last().copied().unwrap_or("");
        let mut sink = Sink::Skip;
        if safe && (kind == b'0' || kind == 0) {
            std::fs::create_dir_all(&dest).map_err(|e| fail(&dest, e))?;
            if find_ci(&dest, leaf).is_none() {
                let path = dest.join(part_name(leaf));
                let _ = std::fs::remove_file(&path);
                sink = if leaf.to_ascii_uppercase().ends_with(".DSK") && size % 512 == 0 && size > 0 {
                    Sink::DiskOrFile(path, size / 512)
                } else {
                    Sink::File(std::fs::File::create(&path).map_err(|e| fail(&path, e))?)
                };
                written += 1;
                eprintln!("unpack: {}", dest.join(leaf).display());
            }
        } else if safe && kind == b'5' {
            dest.push(leaf);
            std::fs::create_dir_all(&dest).map_err(|e| fail(&dest, e))?;
        }
        let mut left = padded;
        let mut data_left = size;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            // (a read error here is the archive's: the file itself was opened and is being read)
            xz.read_exact(&mut buf[..n]).map_err(|e| bad(&format!("{e}")))?;
            left -= n as u64;
            let take = data_left.min(n as u64) as usize;
            data_left -= take as u64;
            if let Sink::DiskOrFile(path, pages) = &sink {
                // a raw disk becomes a container; a container is kept as it is
                sink = if buf[..take].starts_with(pilotfs::page::DYNAMIC_MAGIC) {
                    Sink::File(std::fs::File::create(path).map_err(|e| fail(path, e))?)
                } else {
                    Sink::Disk(pilotfs::DynamicDisk::create(path, *pages).map_err(|e| fail(path, e))?, 0)
                };
            }
            match &mut sink {
                Sink::Skip | Sink::DiskOrFile(..) => {}
                Sink::File(f) => f.write_all(&buf[..take]).map_err(|e| fail(&dest, e))?,
                Sink::Disk(d, page) => {
                    use pilotfs::PageStore;
                    for chunk in buf[..take].chunks_exact(512) {
                        d.write_page(*page, chunk.try_into().unwrap()).map_err(|e| fail(&dest, e))?;
                        *page += 1;
                    }
                }
            }
            progress(read.get());
        }
        let done = !matches!(sink, Sink::Skip);
        match sink {
            Sink::File(f) => f.sync_all().map_err(|e| fail(&dest, e))?,
            Sink::Disk(mut d, _) => pilotfs::PageStore::flush(&mut d).map_err(|e| fail(&dest, e))?,
            Sink::Skip | Sink::DiskOrFile(..) => {}
        }
        if done {
            // (nothing is there: find_ci said so; UEFI's rename refuses an existing target)
            std::fs::rename(dest.join(part_name(leaf)), dest.join(leaf)).map_err(|e| fail(&dest, e))?;
        }
    }
    std::fs::remove_file(&marker).map_err(|e| fail(&marker, e))?;
    Ok(written)
}

/// The archive file, read in large pieces, counting what was read.
struct Counted {
    inner: std::fs::File,
    n: std::rc::Rc<std::cell::Cell<u64>>,
    buf: Vec<u8>,
    at: usize,
    len: usize,
}

impl Counted {
    fn fill(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.len {
            self.len = self.inner.read(&mut self.buf)?;
            self.at = 0;
            self.n.set(self.n.get() + self.len as u64);
        }
        let k = b.len().min(self.len - self.at);
        b[..k].copy_from_slice(&self.buf[self.at..self.at + k]);
        self.at += k;
        Ok(k)
    }
}

#[cfg(not(target_os = "uefi"))]
impl Read for Counted {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.fill(b)
    }
}

#[cfg(target_os = "uefi")]
impl lzma_rust2::Read for Counted {
    fn read(&mut self, b: &mut [u8]) -> lzma_rust2::Result<usize> {
        self.fill(b).map_err(|_| lzma_rust2::Error::InvalidData("cannot read the archive"))
    }
}

/// The decompressed tar stream, with std's error type on every target.
struct Xz(lzma_rust2::XzReader<Counted>);

impl Xz {
    fn read_exact(&mut self, b: &mut [u8]) -> std::io::Result<()> {
        #[cfg(not(target_os = "uefi"))]
        return Read::read_exact(&mut self.0, b);
        #[cfg(target_os = "uefi")]
        return lzma_rust2::Read::read_exact(&mut self.0, b).map_err(|e| std::io::Error::other(format!("{e:?}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_and_makes_the_disk_dynamic() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!("gvwin-uefi-payload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mut disk = vec![0u8; 512 * 1000];
        disk[512 * 700] = 7;
        let long = "a-rather-long-directory-name-to-need-a-gnu-long-name-entry-in-the-tar-archive-x/FONT.TTF";
        let mut t = tar::Builder::new(Vec::new());
        for (name, data) in [("GVWIN.INI", b"[Disk]\r\nDiskPath=C:\\GVWIN001.DSK\r\n".as_slice()), ("GVWIN001.DSK", &disk), (long, b"font")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            t.append_data(&mut h, name, data).unwrap();
        }
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6)).unwrap();
        w.write_all(&t.into_inner().unwrap()).unwrap();
        let archive = tmp.join(PAYLOAD_NAME);
        std::fs::write(&archive, w.finish().unwrap()).unwrap();
        let dir = tmp.join("GVWIN");
        assert!(!installed(&dir));
        assert_eq!(unpack(&archive, &dir, |_| {}).unwrap(), 3);
        assert!(installed(&dir));
        assert_eq!(std::fs::read(dir.join(long)).unwrap(), b"font");
        let mut d = pilotfs::open_disk(&dir.join("GVWIN001.DSK")).unwrap();
        assert_eq!(d.pages(), 1000);
        let mut p = [0u8; 512];
        d.read_page(700, &mut p).unwrap();
        assert_eq!(p[0], 7);
        assert!(std::fs::metadata(dir.join("GVWIN001.DSK")).unwrap().len() < 200_000);
        // a disk that is a container already is kept as it is
        let dyn_src = tmp.join("dyn.dsk");
        {
            let mut d = pilotfs::DynamicDisk::create(&dyn_src, 2000).unwrap();
            pilotfs::PageStore::write_page(&mut d, 1500, &[9u8; 512]).unwrap();
        }
        let bytes = std::fs::read(&dyn_src).unwrap();
        let mut t = tar::Builder::new(Vec::new());
        for (name, data) in [("GVWIN.INI", b"[Disk]\r\nDiskPath=OTHER.DSK\r\n".as_slice()), ("OTHER.DSK", &bytes)] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            t.append_data(&mut h, name, data).unwrap();
        }
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        w.write_all(&t.into_inner().unwrap()).unwrap();
        let archive2 = tmp.join("two.tar.xz");
        std::fs::write(&archive2, w.finish().unwrap()).unwrap();
        let dir2 = tmp.join("TWO");
        unpack(&archive2, &dir2, |_| {}).unwrap();
        assert_eq!(std::fs::read(dir2.join("OTHER.DSK")).unwrap(), bytes);
        // a second run keeps what is there
        assert_eq!(unpack(&archive, &dir, |_| {}).unwrap(), 0);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    fn xz(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut w = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn damaged_archives_are_errors() {
        let tmp = std::env::temp_dir().join(format!("gvwin-uefi-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let mut t = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(3000);
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        t.append_data(&mut h, "A.TXT", &[1u8; 3000][..]).unwrap();
        let whole = t.into_inner().unwrap();
        let archive = tmp.join("a.tar.xz");
        // cut in the middle of the file's data: truncated
        std::fs::write(&archive, xz(&whole[..2048])).unwrap();
        assert!(unpack(&archive, &tmp.join("T"), |_| {}).unwrap_err().contains("damaged"));
        // the compressed stream cut short (a copy that did not finish)
        let packed = xz(&whole);
        std::fs::write(&archive, &packed[..packed.len() / 2]).unwrap();
        assert!(unpack(&archive, &tmp.join("X"), |_| {}).unwrap_err().contains("damaged"));
        // a header byte changed: the checksum catches it
        let mut bad = whole.clone();
        bad[130] = b'7';
        std::fs::write(&archive, xz(&bad)).unwrap();
        assert!(unpack(&archive, &tmp.join("C"), |_| {}).unwrap_err().contains("checksum"));
        // the whole archive is fine
        std::fs::write(&archive, xz(&whole)).unwrap();
        assert_eq!(unpack(&archive, &tmp.join("OK"), |_| {}).unwrap(), 1);
        // a directory an archive was cut short in is not an installation, until a whole
        // archive has been unpacked into it
        // (the last file does not compress and spans several LZMA2 chunks, so that cutting
        // the archive cuts it and leaves the first files decodable)
        let mut x = 0x2545_f491u32;
        let noise: Vec<u8> = (0..400_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let mut t = tar::Builder::new(Vec::new());
        for (name, data) in [("config.toml", &b"[machine]\ndisk = \"D.DSK\"\n"[..]), ("D.DSK", &[0u8; 1024][..]), ("Z.TXT", &noise[..])] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            t.append_data(&mut h, name, data).unwrap();
        }
        let full = t.into_inner().unwrap();
        let packed = xz(&full);
        let d = tmp.join("R");
        std::fs::write(&archive, &packed[..packed.len() * 3 / 4]).unwrap();
        assert!(unpack(&archive, &d, |_| {}).is_err());
        assert!(d.join("config.toml").exists() && !installed(&d));
        std::fs::write(&archive, &packed).unwrap();
        unpack(&archive, &d, |_| {}).unwrap();
        assert!(installed(&d));
        assert_eq!(std::fs::read(d.join("Z.TXT")).unwrap(), noise);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn numbers() {
        assert_eq!(number(&[0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]), u64::MAX);
        assert_eq!(number(b"00000001750\0"), 1000);
        assert_eq!(number(b"     17 \0\0\0\0"), 15);
        assert_eq!(number(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]), 256);
    }
}
