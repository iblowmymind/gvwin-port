//! A writer for FAT32 file systems, optionally inside a GPT disk with one EFI system partition:
//! what `gvesp` uses to make a bootable image for bare-metal GVWin (crates/gvwin-uefi) without
//! mkfs / mtools. Files are laid out contiguously; long names get VFAT entries.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// A file or directory to put on the volume.
#[derive(Clone, Debug)]
pub enum Node {
    Dir {
        name: String,
        children: Vec<Node>,
    },
    File {
        name: String,
        source: PathBuf,
        size: u64,
    },
    /// A file whose contents are given.
    Data {
        name: String,
        data: Vec<u8>,
    },
}

impl Node {
    pub fn name(&self) -> &str {
        match self {
            Node::Dir { name, .. } | Node::File { name, .. } | Node::Data { name, .. } => name,
        }
    }
    fn size(&self) -> u64 {
        match self {
            Node::Dir { .. } => 0,
            Node::File { size, .. } => *size,
            Node::Data { data, .. } => data.len() as u64,
        }
    }
    /// A host file (its size is read now).
    pub fn file(name: &str, source: impl Into<PathBuf>) -> io::Result<Node> {
        let source = source.into();
        let size = std::fs::metadata(&source)?.len();
        Ok(Node::File {
            name: name.to_string(),
            source,
            size,
        })
    }
    /// The directory `path` within `children`, created if missing.
    pub fn dir_mut<'a>(children: &'a mut Vec<Node>, name: &str) -> &'a mut Vec<Node> {
        let i = match children
            .iter()
            .position(|n| matches!(n, Node::Dir { name: d, .. } if d.eq_ignore_ascii_case(name)))
        {
            Some(i) => i,
            None => {
                children.push(Node::Dir {
                    name: name.to_string(),
                    children: Vec::new(),
                });
                children.len() - 1
            }
        };
        match &mut children[i] {
            Node::Dir { children, .. } => children,
            _ => unreachable!(),
        }
    }
}

const SECTOR: u64 = 512;
const RESERVED: u64 = 32;
/// FAT32 needs at least this many clusters (fewer would be read as FAT16).
const MIN_CLUSTERS: u64 = 65_525 + 16;
/// The partition starts 1 MiB into the disk.
const PART_START: u64 = 2048;

pub const ESP_TYPE: [u8; 16] = guid(
    0xC12A7328,
    0xF81F,
    0x11D2,
    [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B],
);

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// The 8.3 form of `name` if it is a valid upper-case short name.
fn plain_short(name: &str) -> Option<[u8; 11]> {
    let (base, ext) = match name.rsplit_once('.') {
        Some((b, e)) => (b, e),
        None => (name, ""),
    };
    let ok = |s: &str, max: usize| {
        !s.is_empty()
            && s.len() <= max
            && s.bytes().all(|c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&c)
            })
    };
    if !ok(base, 8) || !(ext.is_empty() || ok(ext, 3)) || name == "." || name == ".." {
        return None;
    }
    let mut s = [b' '; 11];
    s[..base.len()].copy_from_slice(base.as_bytes());
    s[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    Some(s)
}

/// A generated short name BASE~N.EXT for a long name.
fn numbered_short(name: &str, n: usize) -> [u8; 11] {
    let clean = |s: &str| -> Vec<u8> {
        s.bytes()
            .filter(|c| c.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(c))
            .map(|c| c.to_ascii_uppercase())
            .collect()
    };
    let (base, ext) = match name.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() => (clean(b), clean(e)),
        _ => (clean(name), Vec::new()),
    };
    let tail = format!("~{n}");
    let keep = (8 - tail.len()).min(base.len().max(1));
    let mut s = [b' '; 11];
    let mut b: Vec<u8> = base.into_iter().take(keep).collect();
    if b.is_empty() {
        b.push(b'_');
    }
    b.extend_from_slice(tail.as_bytes());
    s[..b.len()].copy_from_slice(&b);
    for (i, &c) in ext.iter().take(3).enumerate() {
        s[8 + i] = c;
    }
    s
}

fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, &c| (sum >> 1 | (sum & 1) << 7).wrapping_add(c))
}

/// The directory entries for one name: VFAT entries (if needed) then the short entry
/// (cluster and size filled in by the caller).
fn name_entries(name: &str, short: [u8; 11], long: bool) -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    if long {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        units.push(0);
        while !units.len().is_multiple_of(13) {
            units.push(0xffff);
        }
        let n = units.len() / 13;
        let sum = lfn_checksum(&short);
        for i in (0..n).rev() {
            let mut e = [0u8; 32];
            e[0] = (i + 1) as u8 | if i == n - 1 { 0x40 } else { 0 };
            e[11] = 0x0f;
            e[13] = sum;
            let part = &units[i * 13..i * 13 + 13];
            for (k, &u) in part.iter().enumerate() {
                let off = match k {
                    0..=4 => 1 + 2 * k,
                    5..=10 => 14 + 2 * (k - 5),
                    _ => 28 + 2 * (k - 11),
                };
                e[off..off + 2].copy_from_slice(&u.to_le_bytes());
            }
            out.push(e);
        }
    }
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(&short);
    out.push(e);
    out
}

/// DOS date and time of the files.
fn dos_stamp() -> (u16, u16) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil-from-days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let date = (((y - 1980).clamp(0, 127) as u16) << 9) | ((m as u16) << 5) | d as u16;
    let time =
        (((rem / 3600) as u16) << 11) | ((((rem / 60) % 60) as u16) << 5) | ((rem % 60) / 2) as u16;
    (date, time)
}

pub struct Layout {
    pub cluster_bytes: u64,
    pub data_clusters: u64,
    pub fat_sectors: u64,
    pub volume_sectors: u64,
}

impl Layout {
    fn new(used_clusters_at: impl Fn(u64) -> u64, free_bytes: u64) -> Layout {
        let mut cluster_bytes = 512;
        // Microsoft's defaults: 512-byte clusters up to 260 MB, 4 KB to 8 GB, then larger
        loop {
            let used = used_clusters_at(cluster_bytes);
            let approx = used * cluster_bytes + free_bytes;
            let want = if approx <= 260 << 20 {
                512
            } else if approx <= 8 << 30 {
                4096
            } else if approx <= 16 << 30 {
                8192
            } else {
                16384
            };
            if want == cluster_bytes {
                let data_clusters = (used + free_bytes.div_ceil(cluster_bytes)).max(MIN_CLUSTERS);
                let fat_sectors = ((data_clusters + 2) * 4).div_ceil(SECTOR);
                let volume_sectors =
                    RESERVED + 2 * fat_sectors + data_clusters * (cluster_bytes / SECTOR);
                return Layout {
                    cluster_bytes,
                    data_clusters,
                    fat_sectors,
                    volume_sectors,
                };
            }
            cluster_bytes = want;
        }
    }
    fn data_start(&self) -> u64 {
        (RESERVED + 2 * self.fat_sectors) * SECTOR
    }
    fn cluster_offset(&self, c: u32) -> u64 {
        self.data_start() + (c as u64 - 2) * self.cluster_bytes
    }
}

/// Directory entries a name takes (VFAT entries plus the short entry).
fn entries_for(name: &str) -> u64 {
    if plain_short(name).is_some() {
        1
    } else {
        1 + (name.encode_utf16().count() + 1).div_ceil(13) as u64
    }
}

/// Clusters of a directory's own entries.
fn dir_clusters(children: &[Node], cb: u64, root: bool) -> u64 {
    // the root holds the volume label, the others "." and ".."
    let n = if root { 1 } else { 2 } + children.iter().map(|c| entries_for(c.name())).sum::<u64>();
    (n * 32).div_ceil(cb).max(1)
}

/// Clusters a tree needs (directories and files) with clusters of `cb` bytes.
fn clusters_needed(children: &[Node], cb: u64, root: bool) -> u64 {
    let below: u64 = children
        .iter()
        .map(|c| match c {
            Node::Dir { children, .. } => clusters_needed(children, cb, false),
            _ => c.size().div_ceil(cb),
        })
        .sum();
    below + dir_clusters(children, cb, root)
}

struct Writer<'a> {
    out: &'a mut File,
    /// byte offset of the volume in the output
    base: u64,
    layout: &'a Layout,
    fat: Vec<u32>,
    next: u32,
    stamp: (u16, u16),
    label: [u8; 11],
}

impl Writer<'_> {
    fn alloc(&mut self, clusters: u64) -> u32 {
        if clusters == 0 {
            return 0;
        }
        let first = self.next;
        for i in 0..clusters as u32 {
            self.fat[(first + i) as usize] = if i as u64 + 1 == clusters {
                0x0fff_ffff
            } else {
                first + i + 1
            };
        }
        self.next += clusters as u32;
        first
    }

    fn write_at(&mut self, off: u64, data: &[u8]) -> io::Result<()> {
        self.out.seek(SeekFrom::Start(self.base + off))?;
        self.out.write_all(data)
    }

    /// Lay out and write directory `children` (its own clusters `own`, parent `parent`).
    fn dir(&mut self, children: &[Node], own: u32, parent: u32, root: bool) -> io::Result<()> {
        let cb = self.layout.cluster_bytes;
        let mut entries: Vec<[u8; 32]> = Vec::new();
        if root {
            // the volume label (what the firmware and DOS report as the label)
            let mut e = [0u8; 32];
            e[..11].copy_from_slice(&self.label);
            e[11] = 0x08;
            self.stamp_entry(&mut e, 0, 0);
            entries.push(e);
        } else {
            for (name, c) in [(*b".          ", own), (*b"..         ", parent)] {
                let mut e = [0u8; 32];
                e[..11].copy_from_slice(&name);
                e[11] = 0x10;
                self.stamp_entry(&mut e, c, 0);
                entries.push(e);
            }
        }
        let mut shorts: Vec<[u8; 11]> = Vec::new();
        let mut subdirs = Vec::new();
        for node in children {
            let (short, long) = match plain_short(node.name()) {
                Some(s) if !shorts.contains(&s) => (s, false),
                _ => {
                    let mut n = 1;
                    loop {
                        let s = numbered_short(node.name(), n);
                        if !shorts.contains(&s) {
                            break (s, true);
                        }
                        n += 1;
                    }
                }
            };
            shorts.push(short);
            let mut es = name_entries(node.name(), short, long);
            let last = es.last_mut().unwrap();
            let (cluster, size) = match node {
                Node::Dir { children: sub, .. } => {
                    let c = self.alloc(dir_clusters(sub, cb, false));
                    last[11] = 0x10;
                    subdirs.push((sub, c));
                    (c, 0)
                }
                _ => {
                    let c = self.alloc(node.size().div_ceil(cb));
                    last[11] = 0x20;
                    self.write_file(node, c)?;
                    (c, node.size() as u32)
                }
            };
            self.stamp_entry(last, cluster, size);
            entries.extend(es);
        }
        let mut bytes: Vec<u8> = entries.concat();
        bytes.resize(bytes.len().div_ceil(cb as usize).max(1) * cb as usize, 0);
        self.write_at(self.layout.cluster_offset(own), &bytes)?;
        for (sub, c) in subdirs {
            self.dir(sub, c, if root { 0 } else { own }, false)?;
        }
        Ok(())
    }

    fn stamp_entry(&self, e: &mut [u8; 32], cluster: u32, size: u32) {
        let (date, time) = self.stamp;
        e[14..16].copy_from_slice(&time.to_le_bytes());
        e[16..18].copy_from_slice(&date.to_le_bytes());
        e[18..20].copy_from_slice(&date.to_le_bytes());
        e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        e[22..24].copy_from_slice(&time.to_le_bytes());
        e[24..26].copy_from_slice(&date.to_le_bytes());
        e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
    }

    fn write_file(&mut self, node: &Node, cluster: u32) -> io::Result<()> {
        if cluster == 0 {
            return Ok(());
        }
        let off = self.layout.cluster_offset(cluster);
        match node {
            Node::Data { data, .. } => self.write_at(off, data),
            Node::File { source, size, .. } => {
                let mut f = File::open(source)?;
                self.out.seek(SeekFrom::Start(self.base + off))?;
                let mut buf = vec![0u8; 1 << 20];
                let mut left = *size;
                while left > 0 {
                    let n = f.read(&mut buf[..left.min(1 << 20) as usize])?;
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            format!("{}: shorter than expected", source.display()),
                        ));
                    }
                    // zero runs are left as holes (the output was extended with zeros)
                    if buf[..n].iter().any(|&b| b != 0) {
                        self.out.write_all(&buf[..n])?;
                    } else {
                        self.out.seek(SeekFrom::Current(n as i64))?;
                    }
                    left -= n as u64;
                }
                Ok(())
            }
            Node::Dir { .. } => Ok(()),
        }
    }
}

/// Write a FAT32 volume holding `root` with `free_bytes` to spare: a whole disk with a GPT and
/// one EFI system partition when `gpt`, else just the volume ("superfloppy").
pub fn write_image(
    out: &mut File,
    root: &[Node],
    free_bytes: u64,
    label: &str,
    gpt: bool,
) -> io::Result<Layout> {
    let layout = Layout::new(|cb| clusters_needed(root, cb, true), free_bytes);
    let vol_bytes = layout.volume_sectors * SECTOR;
    let (base, disk_sectors) = if gpt {
        let total = (PART_START + layout.volume_sectors + 33).div_ceil(2048) * 2048;
        (PART_START * SECTOR, total)
    } else {
        (0, layout.volume_sectors)
    };
    out.set_len(0)?;
    out.set_len(disk_sectors * SECTOR)?;
    let mut l = [b' '; 11];
    for (i, c) in label.bytes().take(11).enumerate() {
        l[i] = c.to_ascii_uppercase();
    }
    let mut w = Writer {
        label: l,
        out,
        base,
        layout: &layout,
        fat: vec![0; (layout.data_clusters + 2) as usize],
        next: 2,
        stamp: dos_stamp(),
    };
    w.fat[0] = 0x0fff_fff8;
    w.fat[1] = 0x0fff_ffff;
    let root_clusters = dir_clusters(root, layout.cluster_bytes, true);
    let root_cluster = w.alloc(root_clusters);
    w.dir(root, root_cluster, 0, true)?;
    let used = w.next as u64 - 2;
    // boot sector, FS information sector and their backups
    let volume_id = crc32(&w.stamp.0.to_le_bytes()) ^ (vol_bytes as u32);
    let mut bs = [0u8; 512];
    bs[..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    bs[3..11].copy_from_slice(b"MSWIN4.1");
    bs[11..13].copy_from_slice(&512u16.to_le_bytes());
    bs[13] = (layout.cluster_bytes / SECTOR) as u8;
    bs[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
    bs[16] = 2;
    bs[21] = 0xf8;
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[28..32].copy_from_slice(&(if gpt { PART_START as u32 } else { 0 }).to_le_bytes());
    bs[32..36].copy_from_slice(&(layout.volume_sectors as u32).to_le_bytes());
    bs[36..40].copy_from_slice(&(layout.fat_sectors as u32).to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes());
    bs[48..50].copy_from_slice(&1u16.to_le_bytes());
    bs[50..52].copy_from_slice(&6u16.to_le_bytes());
    bs[64] = 0x80;
    bs[66] = 0x29;
    bs[67..71].copy_from_slice(&volume_id.to_le_bytes());
    bs[71..82].copy_from_slice(&l);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xaa;
    let mut fsi = [0u8; 512];
    fsi[..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsi[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsi[488..492].copy_from_slice(&((layout.data_clusters - used) as u32).to_le_bytes());
    fsi[492..496].copy_from_slice(&(w.next).to_le_bytes());
    fsi[508..512].copy_from_slice(&0xaa55_0000u32.to_le_bytes());
    for at in [0u64, 6] {
        w.write_at(at * SECTOR, &bs)?;
        w.write_at((at + 1) * SECTOR, &fsi)?;
        let mut s2 = [0u8; 512];
        s2[510] = 0x55;
        s2[511] = 0xaa;
        w.write_at((at + 2) * SECTOR, &s2)?;
    }
    let fat: Vec<u8> = w.fat.iter().flat_map(|v| v.to_le_bytes()).collect();
    for i in 0..2 {
        w.write_at((RESERVED + i * layout.fat_sectors) * SECTOR, &fat)?;
    }
    if gpt {
        write_gpt(
            w.out,
            disk_sectors,
            PART_START,
            PART_START + layout.volume_sectors - 1,
            volume_id,
        )?;
    }
    Ok(layout)
}

fn write_gpt(
    out: &mut File,
    disk_sectors: u64,
    first: u64,
    last: u64,
    seed: u32,
) -> io::Result<()> {
    let mut mbr = [0u8; 512];
    let p = &mut mbr[446..462];
    p[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    p[4] = 0xee;
    p[5..8].copy_from_slice(&[0xff, 0xff, 0xff]);
    p[8..12].copy_from_slice(&1u32.to_le_bytes());
    p[12..16].copy_from_slice(&((disk_sectors - 1).min(0xffff_ffff) as u32).to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    // GUIDs: version 4 layout from a hash of the volume id and the time
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0) as u64;
    let id = |salt: u32| -> [u8; 16] {
        let mut g = [0u8; 16];
        for (i, chunk) in g.chunks_mut(4).enumerate() {
            let v = crc32(
                &[
                    seed.to_le_bytes(),
                    salt.to_le_bytes(),
                    (t as u32 ^ i as u32).to_le_bytes(),
                    ((t >> 32) as u32).to_le_bytes(),
                ]
                .concat(),
            );
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        g[7] = (g[7] & 0x0f) | 0x40;
        g[8] = (g[8] & 0x3f) | 0x80;
        g
    };
    let mut entries = vec![0u8; 128 * 128];
    entries[..16].copy_from_slice(&ESP_TYPE);
    entries[16..32].copy_from_slice(&id(1));
    entries[32..40].copy_from_slice(&first.to_le_bytes());
    entries[40..48].copy_from_slice(&last.to_le_bytes());
    for (i, u) in "EFI System Partition".encode_utf16().enumerate() {
        entries[56 + 2 * i..58 + 2 * i].copy_from_slice(&u.to_le_bytes());
    }
    let entries_crc = crc32(&entries);
    let disk_guid = id(2);
    let header = |me: u64, other: u64, table: u64| -> [u8; 512] {
        let mut h = [0u8; 512];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&me.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(disk_sectors - 34).to_le_bytes());
        h[56..72].copy_from_slice(&disk_guid);
        h[72..80].copy_from_slice(&table.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let c = crc32(&h[..92]);
        h[16..20].copy_from_slice(&c.to_le_bytes());
        h
    };
    let last_lba = disk_sectors - 1;
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&mbr)?;
    out.write_all(&header(1, last_lba, 2))?;
    out.write_all(&entries)?;
    out.seek(SeekFrom::Start((last_lba - 32) * SECTOR))?;
    out.write_all(&entries)?;
    out.write_all(&header(last_lba, 1, last_lba - 32))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        assert_eq!(&plain_short("GVWIN.INI").unwrap(), b"GVWIN   INI");
        assert_eq!(&plain_short("BOOTX64.EFI").unwrap(), b"BOOTX64 EFI");
        assert_eq!(&plain_short("EFI").unwrap(), b"EFI        ");
        assert!(plain_short("gvwin.ini").is_none());
        assert!(plain_short("GVWIN001.my.DSK").is_none());
        assert_eq!(&numbered_short("GVWIN001.my.DSK", 1), b"GVWIN0~1DSK");
        assert_eq!(&numbered_short("readme", 2), b"README~2   ");
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn volume_layout_is_fat32() {
        let dir = std::env::temp_dir().join(format!("gvesp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("esp.img");
        let mut f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&img)
            .unwrap();
        let mut root = Vec::new();
        Node::dir_mut(&mut root, "EFI").push(Node::Dir {
            name: "BOOT".into(),
            children: vec![Node::Data {
                name: "BOOTX64.EFI".into(),
                data: vec![0x4d, 0x5a, 1, 2],
            }],
        });
        Node::dir_mut(&mut root, "GVWIN").push(Node::Data {
            name: "a long file name.txt".into(),
            data: b"hello".to_vec(),
        });
        let l = write_image(&mut f, &root, 1 << 20, "GVWIN", true).unwrap();
        assert!(l.data_clusters >= MIN_CLUSTERS);
        let mut buf = vec![0u8; 512];
        f.seek(SeekFrom::Start(PART_START * 512)).unwrap();
        f.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[82..90], b"FAT32   ");
        assert_eq!(&buf[510..512], &[0x55, 0xaa]);
        // the GPT header checks out
        f.seek(SeekFrom::Start(512)).unwrap();
        f.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..8], b"EFI PART");
        let mut h = buf[..92].to_vec();
        let stored = u32::from_le_bytes(h[16..20].try_into().unwrap());
        h[16..20].fill(0);
        assert_eq!(crc32(&h), stored);
        // root directory: EFI, GVWIN; the file's data where its entry says
        let cb = l.cluster_bytes;
        let root_off = PART_START * 512 + l.data_start();
        f.seek(SeekFrom::Start(root_off)).unwrap();
        let mut rd = vec![0u8; 96];
        f.read_exact(&mut rd).unwrap();
        assert_eq!(&rd[..11], b"GVWIN      ");
        assert_eq!(rd[11], 0x08);
        let rd = rd[32..].to_vec();
        assert_eq!(&rd[..11], b"EFI        ");
        assert_eq!(&rd[32..43], b"GVWIN      ");
        let gv = u16::from_le_bytes([rd[32 + 26], rd[32 + 27]]) as u64;
        f.seek(SeekFrom::Start(root_off + (gv - 2) * cb)).unwrap();
        let mut gd = vec![0u8; 32 * 5];
        f.read_exact(&mut gd).unwrap();
        // ".", "..", then two VFAT entries and the short entry
        assert_eq!(gd[64 + 11], 0x0f);
        assert_eq!(&gd[128..139], b"ALONGF~1TXT");
        let c = u16::from_le_bytes([gd[128 + 26], gd[128 + 27]]) as u64;
        f.seek(SeekFrom::Start(root_off + (c - 2) * cb)).unwrap();
        let mut d = [0u8; 5];
        f.read_exact(&mut d).unwrap();
        assert_eq!(&d, b"hello");
        drop(f);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
