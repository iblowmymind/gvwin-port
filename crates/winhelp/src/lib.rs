//! Reader for Windows 3.x Help files (.HLP), the format of GVWin's on-line help (GVWIN.HLP,
//! GVSYSMSG.HLP). GVWin showed them with the Windows WinHelp engine; this crate decodes them so
//! the port can show them in its bundled WinHelp viewer.
//!
//! Format (WinHelp 3.0/3.1): a small file system of internal files located through a B+tree
//! directory. `|SYSTEM` has the version and title, `|TOPIC` the topics as a chain of TOPICLINK
//! records in 4 KB blocks (LZ77 compressed), `|Phrases` the phrase table used to compress text,
//! `|CONTEXT` maps context-string hashes to topics, `|CTXOMAP` maps context numbers (WinHelp
//! HELP_CONTEXT) to topics, `|FONT` the fonts, `|bmN` the pictures (SHG/MRB), `|KWBTREE` /
//! `|KWDATA` the keyword index.
use std::collections::HashMap;

pub mod picture;
pub use picture::Picture;

#[derive(Debug)]
pub struct Error(pub String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
type R<T> = Result<T, Error>;
fn err<T>(s: impl Into<String>) -> R<T> {
    Err(Error(s.into()))
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    if o + 2 > b.len() {
        return 0;
    }
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    u16_at(b, o) as i16
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    if o + 4 > b.len() {
        return 0;
    }
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn cstr(b: &[u8], o: usize) -> (String, usize) {
    let end = b[o.min(b.len())..].iter().position(|&c| c == 0).map(|p| o + p).unwrap_or(b.len());
    (latin1(&b[o.min(end)..end]), end + 1)
}
/// WinHelp text is in the Windows ANSI code page (cp1252); map it to Unicode.
pub fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| cp1252(c)).collect()
}
fn cp1252(c: u8) -> char {
    const HI: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
        0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
        0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    if (0x80..0xA0).contains(&c) {
        char::from_u32(HI[(c - 0x80) as usize] as u32).unwrap_or('?')
    } else {
        c as char
    }
}

/// Cursor over a byte slice with WinHelp's compressed integer encodings.
pub(crate) struct Rd<'a> {
    pub b: &'a [u8],
    pub p: usize,
}
impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Rd { b, p: 0 }
    }
    pub fn left(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }
    pub fn u8(&mut self) -> u8 {
        let v = self.b.get(self.p).copied().unwrap_or(0);
        self.p += 1;
        v
    }
    pub fn u16(&mut self) -> u16 {
        let v = u16_at(self.b, self.p);
        self.p += 2;
        v
    }
    pub fn i16(&mut self) -> i16 {
        self.u16() as i16
    }
    pub fn u32(&mut self) -> u32 {
        let v = u32_at(self.b, self.p);
        self.p += 4;
        v
    }
    /// compressed unsigned short: 1 byte (bit 0 clear) or 2 bytes, value >> 1
    pub fn cu16(&mut self) -> u16 {
        let b0 = self.b.get(self.p).copied().unwrap_or(0);
        if b0 & 1 != 0 {
            self.u16() >> 1
        } else {
            self.p += 1;
            (b0 >> 1) as u16
        }
    }
    pub fn ci16(&mut self) -> i16 {
        let b0 = self.b.get(self.p).copied().unwrap_or(0);
        if b0 & 1 != 0 {
            ((self.u16() >> 1) as i32 - 0x4000) as i16
        } else {
            self.p += 1;
            (b0 >> 1) as i16 - 0x40
        }
    }
    pub fn cu32(&mut self) -> u32 {
        let w0 = u16_at(self.b, self.p);
        if w0 & 1 != 0 {
            self.u32() >> 1
        } else {
            self.p += 2;
            (w0 >> 1) as u32
        }
    }
    pub fn ci32(&mut self) -> i32 {
        let w0 = u16_at(self.b, self.p);
        if w0 & 1 != 0 {
            (self.u32() >> 1) as i32 - 0x4000_0000
        } else {
            self.p += 2;
            (w0 >> 1) as i32 - 0x4000
        }
    }
    pub fn cstr(&mut self) -> String {
        let (s, n) = cstr(self.b, self.p);
        self.p = n;
        s
    }
}

/// WinHelp's LZ77: a flag byte for each 8 items, LSB first; 0 = literal byte, 1 = 16-bit
/// back-reference (12 bits distance - 1, 4 bits length - 3).
pub fn lz77(src: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(limit.min(1 << 20));
    let mut i = 0;
    while i < src.len() && out.len() < limit {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if i >= src.len() || out.len() >= limit {
                break;
            }
            if flags & (1 << bit) != 0 {
                if i + 1 >= src.len() {
                    i = src.len();
                    break;
                }
                let w = u16::from_le_bytes([src[i], src[i + 1]]) as usize;
                i += 2;
                let dist = (w & 0x0fff) + 1;
                let len = (w >> 12) + 3;
                for _ in 0..len {
                    let c = if dist <= out.len() { out[out.len() - dist] } else { b' ' };
                    out.push(c);
                }
            } else {
                out.push(src[i]);
                i += 1;
            }
        }
    }
    out
}

/// Run-length decoding used by pictures: n < 0x80 repeats the next byte n times, n >= 0x80
/// copies n - 0x80 literal bytes.
pub fn rle(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let n = src[i] as usize;
        i += 1;
        if n & 0x80 != 0 {
            let k = (n & 0x7f).min(src.len() - i);
            out.extend_from_slice(&src[i..i + k]);
            i += k;
        } else if i < src.len() {
            out.extend(std::iter::repeat(src[i]).take(n));
            i += 1;
        }
    }
    out
}

/// Hash of a context string (topic id) as the help compiler computes it (for macros that
/// name topics by string: JumpId, PopupId).
pub fn context_hash(s: &str) -> u32 {
    s.bytes().fold(0u32, |h, c| h.wrapping_mul(43).wrapping_add(hash_char(c) as u32))
}
fn hash_char(c: u8) -> i32 {
    match c {
        b'!' => 0x0b,
        b'.' => 0x0c,
        b'0' => 0x0a,
        b'1'..=b'9' => (c - b'0') as i32,
        0x3a..=0x60 => (c - 0x30) as i32,
        b'a'..=b'z' => (c - 0x50) as i32,
        0..=0x2f => (c as i32 + 0xd0) as u8 as i8 as i32,
        _ => c as i8 as i32,
    }
}

// ------------------------------------------------------------------ container

pub struct HlpFile {
    data: Vec<u8>,
    files: HashMap<String, usize>,
    pub version_minor: u16,
    pub title: String,
    pub copyright: String,
    /// topic offset of the contents topic (|SYSTEM record 3), if given
    pub contents: Option<u32>,
    flags: u16,
    phrases: Vec<String>,
    pub fonts: Vec<Font>,
    pub topics: Vec<Topic>,
    context: HashMap<u32, u32>,
    ctxomap: HashMap<u32, u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Font {
    pub face: String,
    /// size in half points
    pub half_points: u8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub small_caps: bool,
    pub family: u8,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    /// jump to the topic with this context hash (in `file` if given)
    Jump { hash: u32, file: Option<String> },
    /// show the topic in a popup
    Popup { hash: u32, file: Option<String> },
    /// run a help macro
    Macro(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text(String),
    Font(u16),
    LineBreak,
    Tab,
    /// picture `|bmN` (or the N-th embedded one): 0 = in line, 1 = left, 2 = right
    Picture { number: u16, align: u8 },
    LinkStart(Link),
    LinkEnd,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    /// 0 left, 1 right, 2 centre
    pub align: u8,
    pub space_above: i16,
    pub space_below: i16,
    pub line_spacing: i16,
    pub left_indent: i16,
    pub right_indent: i16,
    pub first_indent: i16,
    pub tabs: Vec<i16>,
    pub box_border: bool,
    /// in the non-scrolling region at the top of the topic
    pub non_scroll: bool,
    /// the table column this paragraph is in, if any
    pub column: Option<(u16, i16, i16)>,
    /// first paragraph of a table cell
    pub cell_start: bool,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Default)]
pub struct Topic {
    pub title: String,
    pub macros: Vec<String>,
    /// TOPICOFFSET of the topic start (block << 15 | character offset)
    pub offset: u32,
    pub paragraphs: Vec<Paragraph>,
    /// browse sequence neighbours (topic offsets)
    pub browse_prev: Option<u32>,
    pub browse_next: Option<u32>,
}

impl HlpFile {
    pub fn open(path: impl AsRef<std::path::Path>) -> R<HlpFile> {
        let data = std::fs::read(path.as_ref()).map_err(|e| Error(format!("{}: {e}", path.as_ref().display())))?;
        HlpFile::parse(data)
    }

    pub fn parse(data: Vec<u8>) -> R<HlpFile> {
        if u32_at(&data, 0) != 0x0003_5F3F {
            return err("not a Windows help file");
        }
        let dir = u32_at(&data, 4) as usize;
        let mut h = HlpFile {
            data,
            files: HashMap::new(),
            version_minor: 0,
            title: String::new(),
            copyright: String::new(),
            contents: None,
            flags: 0,
            phrases: Vec::new(),
            fonts: Vec::new(),
            topics: Vec::new(),
            context: HashMap::new(),
            ctxomap: HashMap::new(),
        };
        let dirdata = h.internal_at(dir)?.to_vec();
        for (k, v) in btree_leaves(&dirdata, |b, p| {
            let (s, n) = cstr(b, p);
            (s, n)
        })? {
            h.files.insert(k, u32_at(&dirdata, v) as usize);
        }
        h.read_system()?;
        h.read_phrases();
        h.read_fonts();
        h.read_context();
        h.read_topics()?;
        Ok(h)
    }

    /// Names of the internal files.
    pub fn file_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.files.keys().map(|s| s.as_str()).collect();
        v.sort();
        v
    }

    fn internal_at(&self, off: usize) -> R<&[u8]> {
        if off + 9 > self.data.len() {
            return err("bad internal file offset");
        }
        let used = u32_at(&self.data, off + 4) as usize;
        let start = off + 9;
        Ok(&self.data[start..(start + used).min(self.data.len())])
    }

    /// Contents of an internal file.
    pub fn file(&self, name: &str) -> Option<&[u8]> {
        let off = *self.files.get(name)?;
        self.internal_at(off).ok()
    }

    fn read_system(&mut self) -> R<()> {
        let s = self.file("|SYSTEM").ok_or(Error("no |SYSTEM".into()))?.to_vec();
        if u16_at(&s, 0) != 0x036C {
            return err("bad |SYSTEM");
        }
        self.version_minor = u16_at(&s, 2);
        self.flags = u16_at(&s, 10);
        if self.version_minor <= 16 {
            self.title = cstr(&s, 12).0;
            self.flags = 0;
            return Ok(());
        }
        let mut p = 12;
        while p + 4 <= s.len() {
            let ty = u16_at(&s, p);
            let len = u16_at(&s, p + 2) as usize;
            let d = &s[p + 4..(p + 4 + len).min(s.len())];
            match ty {
                1 => self.title = cstr(d, 0).0,
                2 => self.copyright = cstr(d, 0).0,
                3 => self.contents = Some(u32_at(d, 0)),
                _ => {}
            }
            p += 4 + len;
        }
        Ok(())
    }

    fn compressed(&self) -> bool {
        self.version_minor > 16 && self.flags != 0
    }
    fn block_size(&self) -> usize {
        if self.version_minor <= 16 || self.flags == 8 {
            2048
        } else {
            4096
        }
    }

    fn read_phrases(&mut self) {
        let Some(p) = self.file("|Phrases").map(|s| s.to_vec()) else { return };
        let n = u16_at(&p, 0) as usize;
        let (offs_at, text) = if self.version_minor <= 16 {
            (4, p.clone())
        } else {
            (8, Vec::new())
        };
        let mut offs = Vec::with_capacity(n + 1);
        for i in 0..=n {
            offs.push(u16_at(&p, offs_at + 2 * i) as usize);
        }
        let text = if self.version_minor <= 16 {
            text
        } else {
            // offsets are relative to the offset table; the phrase text follows it (LZ77)
            let start = offs_at + 2 * (n + 1);
            let size = u32_at(&p, 4) as usize;
            let mut t = vec![0u8; offs_at + 2 * (n + 1)];
            t.extend(lz77(&p[start.min(p.len())..], size));
            let _ = &mut t;
            // re-base: offsets count from the start of the offset table
            let mut full = vec![0u8; offs_at];
            full.extend_from_slice(&p[offs_at..start.min(p.len())]);
            full.extend(lz77(&p[start.min(p.len())..], size));
            full
        };
        let base = offs_at;
        for i in 0..n {
            let a = base + offs[i];
            let b = base + offs[i + 1];
            if a <= b && b <= text.len() {
                self.phrases.push(latin1(&text[a..b]));
            } else {
                self.phrases.push(String::new());
            }
        }
    }

    /// Expand phrase-compressed text (LinkData2).
    fn expand(&self, src: &[u8]) -> Vec<u8> {
        if self.phrases.is_empty() {
            return src.to_vec();
        }
        let mut out = Vec::with_capacity(src.len() * 2);
        let mut i = 0;
        while i < src.len() {
            let c = src[i];
            i += 1;
            if c == 0 || c > 15 || i >= src.len() {
                out.push(c);
                continue;
            }
            let idx = 256 * (c as usize - 1) + src[i] as usize;
            i += 1;
            if let Some(ph) = self.phrases.get(idx / 2) {
                out.extend(ph.chars().map(|ch| unicode_to_ansi(ch)));
                if idx & 1 != 0 {
                    out.push(b' ');
                }
            }
        }
        out
    }

    fn read_fonts(&mut self) {
        let Some(f) = self.file("|FONT").map(|s| s.to_vec()) else { return };
        let nfaces = u16_at(&f, 0) as usize;
        let ndesc = u16_at(&f, 2) as usize;
        let face_off = u16_at(&f, 4) as usize;
        let desc_off = u16_at(&f, 6) as usize;
        let face_len = if nfaces > 0 { (desc_off - face_off) / nfaces } else { 0 };
        let faces: Vec<String> =
            (0..nfaces).map(|i| cstr(&f[..(face_off + (i + 1) * face_len).min(f.len())], face_off + i * face_len).0).collect();
        for i in 0..ndesc {
            let d = desc_off + i * 11;
            if d + 11 > f.len() {
                break;
            }
            let attr = f[d];
            let face = u16_at(&f, d + 3) as usize;
            self.fonts.push(Font {
                face: faces.get(face).cloned().unwrap_or_default(),
                half_points: f[d + 1],
                family: f[d + 2],
                bold: attr & 1 != 0,
                italic: attr & 2 != 0,
                underline: attr & 4 != 0,
                strikeout: attr & 8 != 0,
                small_caps: attr & 0x20 != 0,
                color: [f[d + 5], f[d + 6], f[d + 7]],
            });
        }
    }

    fn read_context(&mut self) {
        if let Some(c) = self.file("|CONTEXT").map(|s| s.to_vec()) {
            if let Ok(v) = btree_leaves(&c, |b, p| (u32_at(b, p), p + 4)) {
                for (hash, at) in v {
                    self.context.insert(hash, u32_at(&c, at));
                }
            }
        }
        if let Some(c) = self.file("|CTXOMAP").map(|s| s.to_vec()) {
            let n = u16_at(&c, 0) as usize;
            for i in 0..n {
                self.ctxomap.insert(u32_at(&c, 2 + 8 * i), u32_at(&c, 6 + 8 * i));
            }
        }
    }

    /// Topic for a TOPICOFFSET: the last topic starting at or before it.
    pub fn topic_at(&self, offset: u32) -> Option<usize> {
        let mut best = None;
        for (i, t) in self.topics.iter().enumerate() {
            if t.offset <= offset {
                best = Some(i);
            } else {
                break;
            }
        }
        best
    }
    /// Topic for a context-string hash (jumps and popups).
    pub fn topic_by_hash(&self, hash: u32) -> Option<usize> {
        self.topic_at(*self.context.get(&hash)?)
    }
    /// Topic for a context number (WinHelp HELP_CONTEXT, the [MAP] section).
    pub fn topic_by_number(&self, n: u32) -> Option<usize> {
        self.topic_at(*self.ctxomap.get(&n)?)
    }
    /// The contents (index) topic.
    pub fn contents_topic(&self) -> usize {
        self.contents.and_then(|o| self.topic_at(o)).unwrap_or(0)
    }

    /// Keyword index: (keyword, topics), sorted as in the file.
    pub fn keywords(&self) -> Vec<(String, Vec<usize>)> {
        let (Some(bt), Some(data)) = (self.file("|KWBTREE"), self.file("|KWDATA")) else { return Vec::new() };
        let Ok(leaves) = btree_leaves(bt, |b, p| {
            let (s, n) = cstr(b, p);
            (s, n)
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (word, at) in leaves {
            let count = u16_at(bt, at) as usize;
            let off = u32_at(bt, at + 2) as usize;
            let mut topics = Vec::new();
            for k in 0..count {
                if let Some(t) = self.topic_at(u32_at(data, off + 4 * k)) {
                    if !topics.contains(&t) {
                        topics.push(t);
                    }
                }
            }
            out.push((word, topics));
        }
        out
    }

    /// A picture by number (`|bmN`).
    pub fn picture(&self, n: u16) -> Option<Picture> {
        let f = self.file(&format!("|bm{n}")).or_else(|| self.file(&format!("bm{n}")))?;
        picture::decode(f)
    }

    // -------------------------------------------------------------- topics
    fn read_topics(&mut self) -> R<()> {
        let t = self.file("|TOPIC").ok_or(Error("no |TOPIC".into()))?.to_vec();
        let bs = self.block_size();
        let decomp = if self.compressed() { 0x4000 } else { bs };
        // concatenated block contents; block k starts at starts[k] in `buf`; a TOPICPOS
        // (block << 14 | offset) where offset counts the 12-byte block header
        let mut buf = Vec::new();
        let mut starts = Vec::new();
        let mut first_links = Vec::new();
        let nblocks = t.len().div_ceil(bs);
        for k in 0..nblocks {
            let blk = &t[k * bs..((k + 1) * bs).min(t.len())];
            if blk.len() < 12 {
                break;
            }
            first_links.push(u32_at(blk, 4));
            starts.push(buf.len());
            if self.compressed() {
                buf.extend(lz77(&blk[12..], decomp - 12));
            } else {
                buf.extend_from_slice(&blk[12..]);
            }
        }
        let shift = if self.compressed() { 14 } else if bs == 2048 { 11 } else { 12 };
        let pos_to_idx = |pos: u32| -> Option<usize> {
            let block = (pos >> shift) as usize;
            let off = (pos & ((1 << shift) - 1)) as usize;
            if block >= starts.len() || off < 12 {
                return None;
            }
            Some(starts[block] + off - 12)
        };
        let idx_to_block = |idx: usize| -> usize {
            match starts.binary_search(&idx) {
                Ok(b) => b,
                Err(b) => b.saturating_sub(1),
            }
        };
        let mut pos = match first_links.first() {
            Some(&p) => p,
            None => return Ok(()),
        };
        let v30 = self.version_minor <= 16;
        let mut idx = if v30 { 0 } else { pos_to_idx(pos).unwrap_or(0) };
        let mut cur: Option<Topic> = None;
        let mut char_block = usize::MAX;
        let mut chars: u32 = 0;
        let mut guard = 0;
        while idx + 21 <= buf.len() && guard < 1_000_000 {
            guard += 1;
            let block_size = u32_at(&buf, idx) as usize;
            let data_len2 = u32_at(&buf, idx + 4) as usize;
            let next = u32_at(&buf, idx + 12);
            let data_len1 = u32_at(&buf, idx + 16) as usize;
            let rtype = buf[idx + 20];
            if block_size < 21 || data_len1 < 21 || idx + block_size > buf.len() {
                break;
            }
            let ld1 = &buf[idx + 21..idx + data_len1.min(block_size)];
            let ld2raw = &buf[idx + data_len1.min(block_size)..idx + block_size];
            let ld2 = if data_len2 > ld2raw.len() { self.expand(ld2raw) } else { ld2raw.to_vec() };
            // TOPICOFFSET bookkeeping: characters counted per topic block
            let blk = idx_to_block(idx);
            if blk != char_block {
                char_block = blk;
                chars = 0;
            }
            let here = ((blk as u32) << 15) | chars;
            match rtype {
                2 => {
                    if let Some(t) = cur.take() {
                        self.topics.push(t);
                    }
                    let mut r = Rd::new(ld1);
                    let _size = r.u32();
                    let bprev = r.u32();
                    let bnext = r.u32();
                    let mut topic = Topic { offset: here, ..Default::default() };
                    topic.browse_prev = (bprev != u32::MAX && bprev != 0).then_some(bprev);
                    topic.browse_next = (bnext != u32::MAX && bnext != 0).then_some(bnext);
                    let mut parts = ld2.split(|&c| c == 0);
                    topic.title = latin1(parts.next().unwrap_or(&[]));
                    for m in parts {
                        if !m.is_empty() {
                            topic.macros.push(latin1(m));
                        }
                    }
                    cur = Some(topic);
                }
                0x20 | 0x23 | 0x01 => {
                    if std::env::var_os("WINHELP_DEBUG").is_some() {
                        eprintln!("rec {rtype:#x} @{here:#x} ld1 {:02x?}\n   ld2 {:?}", ld1, latin1(&ld2));
                    }
                    let paras = self.parse_text(rtype, ld1, &ld2);
                    if let Some(t) = cur.as_mut() {
                        t.paragraphs.extend(paras);
                    }
                    chars = chars.wrapping_add(data_len2 as u32);
                }
                _ => {}
            }
            if v30 {
                idx += block_size;
            } else {
                if next == u32::MAX || next == 0 || next == pos {
                    break;
                }
                pos = next;
                match pos_to_idx(pos) {
                    Some(i) => idx = i,
                    None => break,
                }
            }
        }
        if let Some(t) = cur.take() {
            self.topics.push(t);
        }
        Ok(())
    }

    fn parse_text(&self, rtype: u8, ld1: &[u8], ld2: &[u8]) -> Vec<Paragraph> {
        let mut out = Vec::new();
        let mut r = Rd::new(ld1);
        let mut text = ld2.split(|&c| c == 0).map(latin1);
        let mut cols: Vec<(i16, i16)> = Vec::new();
        if rtype == 0x01 {
            // WinHelp 3.0 text record
            let _ = r.cu32();
        } else {
            let _topic_size = r.cu32();
            let _topic_len = r.cu16();
        }
        if rtype == 0x23 {
            let ncols = r.u8() as usize;
            let ttype = r.u8();
            if ttype == 0 || ttype == 2 {
                let _ = r.i16();
            }
            for _ in 0..ncols {
                let gap = r.i16();
                let width = r.i16();
                cols.push((gap, width));
            }
        }
        let mut guard = 0;
        // one paragraph-info block per record (per table cell); every 0x82 inside ends a
        // paragraph and starts the next with the same formatting; 0xff ends the record / cell
        'cells: while r.left() > 0 && guard < 10_000 {
            guard += 1;
            let mut para = Paragraph::default();
            if rtype == 0x23 {
                let col = r.i16();
                if col == -1 {
                    break;
                }
                let _ = r.u16();
                let _ = r.u8();
                let (a, b) = cols.get(col as usize).copied().unwrap_or((0, 0));
                para.column = Some((col as u16, a.min(b), a.max(b)));
                para.cell_start = true;
            }
            let _ = r.u8();
            let _ = r.u8();
            let _id = r.u16();
            let bits = r.u16();
            if bits & 0x0001 != 0 {
                let _ = r.ci32();
            }
            if bits & 0x0002 != 0 {
                para.space_above = r.ci16();
            }
            if bits & 0x0004 != 0 {
                para.space_below = r.ci16();
            }
            if bits & 0x0008 != 0 {
                para.line_spacing = r.ci16();
            }
            if bits & 0x0010 != 0 {
                para.left_indent = r.ci16();
            }
            if bits & 0x0020 != 0 {
                para.right_indent = r.ci16();
            }
            if bits & 0x0040 != 0 {
                para.first_indent = r.ci16();
            }
            if bits & 0x0100 != 0 {
                let border = r.u8();
                para.box_border = border & 1 != 0;
                let _ = r.i16();
            }
            if bits & 0x0200 != 0 {
                let n = r.ci16().max(0);
                for _ in 0..n {
                    let stop = r.cu16();
                    if stop & 0x4000 != 0 {
                        let _ = r.cu16();
                    }
                    para.tabs.push((stop & 0x3fff) as i16);
                }
            }
            para.align = if bits & 0x0800 != 0 {
                2
            } else if bits & 0x0400 != 0 {
                1
            } else {
                0
            };
            let template = Paragraph { items: Vec::new(), cell_start: false, ..para.clone() };
            // text pieces alternate with formatting commands
            loop {
                if let Some(s) = text.next() {
                    if !s.is_empty() {
                        para.items.push(Item::Text(s));
                    }
                }
                if r.left() == 0 {
                    if !para.items.is_empty() {
                        out.push(para);
                    }
                    break 'cells;
                }
                let cmd = r.u8();
                match cmd {
                    0xff => {
                        if !para.items.is_empty() {
                            out.push(para);
                        }
                        if rtype == 0x23 {
                            continue 'cells;
                        }
                        break 'cells;
                    }
                    0x20 => {
                        let _ = r.u32();
                    }
                    0x21 => {
                        let _ = r.u16();
                    }
                    0x80 => para.items.push(Item::Font(r.u16())),
                    0x81 => para.items.push(Item::LineBreak),
                    0x82 => {
                        let done = std::mem::replace(&mut para, template.clone());
                        out.push(done);
                    }
                    0x83 => para.items.push(Item::Tab),
                    0x86 | 0x87 | 0x88 => {
                        let ptype = r.u8();
                        let size = r.cu32() as usize;
                        if ptype == 0x22 {
                            let _hotspots = r.cu16();
                        }
                        let start = r.p;
                        let kind = u16_at(r.b, start);
                        let number = u16_at(r.b, start + 2);
                        r.p = start + size;
                        if (ptype == 0x22 || ptype == 0x03) && (kind == 0 || kind == 1) {
                            para.items.push(Item::Picture { number, align: cmd - 0x86 });
                        }
                    }
                    0x89 => para.items.push(Item::LinkEnd),
                    0x8b => para.items.push(Item::Text("\u{a0}".into())),
                    0x8c => para.items.push(Item::Text("\u{2011}".into())),
                    0xc8 | 0xcc => {
                        let len = r.u16() as usize;
                        let s = cstr(&r.b[..(r.p + len).min(r.b.len())], r.p).0;
                        r.p += len;
                        para.items.push(Item::LinkStart(Link::Macro(s)));
                    }
                    0xe0 | 0xe1 => {
                        // 3.0: TOPICOFFSET target
                        let off = r.u32();
                        let link = if cmd == 0xe0 { Link::Popup { hash: off, file: None } } else { Link::Jump { hash: off, file: None } };
                        para.items.push(Item::LinkStart(link));
                    }
                    0xe2 | 0xe3 | 0xe6 | 0xe7 => {
                        let hash = r.u32();
                        let link = if cmd & 1 == 0 { Link::Popup { hash, file: None } } else { Link::Jump { hash, file: None } };
                        para.items.push(Item::LinkStart(link));
                    }
                    0xea | 0xeb | 0xee | 0xef => {
                        let len = r.u16() as usize;
                        let end = r.p + len;
                        let ty = r.u8();
                        let hash = r.u32();
                        let mut file = None;
                        if ty == 1 {
                            let _wnd = r.u8();
                        } else if ty == 4 || ty == 6 {
                            let f = r.cstr();
                            if ty == 6 {
                                let _w = r.cstr();
                            }
                            file = Some(f);
                        }
                        r.p = end;
                        let link = if cmd & 1 == 0 { Link::Popup { hash, file } } else { Link::Jump { hash, file } };
                        para.items.push(Item::LinkStart(link));
                    }
                    _ => {
                        if !para.items.is_empty() {
                            out.push(para);
                        }
                        break 'cells;
                    }
                }
            }
        }
        out
    }
}

/// Unicode text to the Windows ANSI code page (cp1252); unmappable characters become '?'.
pub fn to_ansi(s: &str) -> Vec<u8> {
    s.chars().map(unicode_to_ansi).collect()
}

fn unicode_to_ansi(c: char) -> u8 {
    let u = c as u32;
    if u < 0x80 || (0xa0..0x100).contains(&u) {
        return u as u8;
    }
    (0x80u8..0xa0).find(|&b| cp1252(b) == c).unwrap_or(b'?')
}

/// All (key, value position) pairs of a WinHelp B+tree, in order. `key` parses a key at a
/// position and returns it with the position after it; the value follows the key.
fn btree_leaves<K>(b: &[u8], key: impl Fn(&[u8], usize) -> (K, usize)) -> R<Vec<(K, usize)>> {
    if u16_at(b, 0) != 0x293B {
        return err("bad B+tree");
    }
    let page_size = u16_at(b, 4) as usize;
    let structure = String::from_utf8_lossy(&b[6..22]).trim_end_matches('\0').to_string();
    let root = i16_at(b, 26);
    let nlevels = i16_at(b, 32);
    let header = 38;
    let page = |n: i16| -> usize { header + n as usize * page_size };
    // descend to the first leaf
    let mut p = root;
    for _ in 1..nlevels {
        p = i16_at(b, page(p) + 4);
    }
    let value_len = |s: &str| -> usize {
        // value part of the structure string (after the key letter)
        let mut n = 0;
        for c in s.chars().skip(1) {
            n += match c {
                '2' => 2,
                '4' | 'L' => 4,
                _ => 0,
            };
        }
        n
    };
    let vlen = value_len(&structure);
    let mut out = Vec::new();
    let mut guard = 0;
    while p != -1 && guard < 100_000 {
        guard += 1;
        let base = page(p);
        if base + 8 > b.len() {
            break;
        }
        let n = i16_at(b, base + 2).max(0) as usize;
        let next = i16_at(b, base + 6);
        let mut q = base + 8;
        for _ in 0..n {
            let (k, after) = key(b, q);
            out.push((k, after));
            q = after + vlen;
        }
        p = next;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lz77_basic() {
        // literals "ab", then a back reference copying 4 bytes from distance 2
        let src = [0b0000_0100u8, b'a', b'b', 0x01, 0x10];
        assert_eq!(lz77(&src, 100), b"ababab".to_vec());
    }
    #[test]
    fn compressed_ints() {
        let b = [0x04u8, 0x03, 0x02];
        let mut r = Rd::new(&b);
        assert_eq!(r.cu16(), 2);
        assert_eq!(r.cu16(), 0x0101);
    }
}
