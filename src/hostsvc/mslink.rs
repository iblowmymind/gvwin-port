//! MSLINK.EXE (stream server 0x67, "MastersoftLink for Guam"): GlobalView's document
//! conversion. Pilot sends a PC document; it is converted with the Mastersoft Word-For-Word
//! filters (W4WnnF.DLL: format nn -> W4W intermediate, W4WnnT.DLL: intermediate -> format nn)
//! or recognized with AUTOREC.DLL, and the result goes back. The filters are 16-bit Windows
//! DLLs; they run in the win16 crate's machine, with a scratch directory as drive C:.
//! Protocol: docs/mslink-re.md.
use mesa::agents::StreamService;
use std::path::PathBuf;

pub const SERVER: u32 = 0x67;

/// MSLINK's error codes.
const ERR_NO_DLL: u16 = 2;
const ERR_NO_ENTRY: u16 = 0x68;
const ERR_UNRECOGNIZED: u16 = 0xca;
const ERR_NO_RESULT: u16 = 0x3e8;
const ERR_STRINGS: u16 = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    /// a 28-byte request
    Request,
    /// the document (its padded length), then the job continues
    File { len: u32, convert: bool },
    /// the four strings of a conversion
    Strings,
    Done,
}

pub struct MsLink {
    /// where the filter DLLs are
    dll_dir: PathBuf,
    input: Vec<u8>,
    want: Want,
    /// the conversion's string lengths
    lens: [usize; 4],
    work: Option<PathBuf>,
    /// where scratch directories go (default: the system's temporary directory)
    scratch: Option<PathBuf>,
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b.get(o).copied().unwrap_or(0), b.get(o + 1).copied().unwrap_or(0)])
}
fn le32(b: &[u8], o: usize) -> u32 {
    le16(b, o) as u32 | (le16(b, o + 2) as u32) << 16
}
fn pad4(n: usize) -> usize {
    (n + 3) & !3
}
/// A 16-bit value in a 4-byte slot (0x188a).
fn slot16(v: u16) -> Vec<u8> {
    let mut b = v.to_le_bytes().to_vec();
    b.extend([0, 0]);
    b
}

impl MsLink {
    pub fn new(dll_dir: PathBuf) -> MsLink {
        MsLink { dll_dir, input: Vec::new(), want: Want::Request, lens: [0; 4], work: None, scratch: None }
    }

    /// Scratch directories under `scratch` instead of the system's temporary directory (UEFI
    /// has none).
    pub fn with_scratch(dll_dir: PathBuf, scratch: PathBuf) -> MsLink {
        let mut m = MsLink::new(dll_dir);
        m.scratch = Some(scratch);
        m
    }

    /// The scratch directory standing for drive C: (MSLINK used %TEMP% or C:\TEMP).
    fn work_dir(&mut self) -> PathBuf {
        if let Some(w) = &self.work {
            return w.clone();
        }
        let root = self.scratch.clone().unwrap_or_else(std::env::temp_dir);
        // no process ids on UEFI
        let pid = if cfg!(target_os = "uefi") { 0 } else { std::process::id() };
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let d = root.join(format!("gvwin-mslink-{pid}-{nanos}"));
        let _ = std::fs::create_dir_all(&d);
        self.work = Some(d.clone());
        d
    }

    fn machine(&mut self) -> win16::Machine {
        let mut m = win16::Machine::new(&self.work_dir());
        m.dll_dirs.push(self.dll_dir.clone());
        m
    }

    /// One filter stage (0x1fee): `<dll>.dll`'s `entry`(in, out, options, "", callback).
    fn filter(&mut self, dll: &str, entry: &str, options: &str, input: &str, output: &str) -> u16 {
        let mut m = self.machine();
        let idx = match m.load(dll) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("mslink: {dll}: {e}");
                return ERR_NO_DLL;
            }
        };
        let Some(f) = m.proc_address(idx, 0, entry) else { return ERR_NO_ENTRY };
        // MSLINK's progress callback (0x1b56): 0 = go on
        let cb = m.host_function(2, Box::new(|_| 0));
        let (pi, po) = (m.alloc_str(&format!("C:\\{input}")), m.alloc_str(&format!("C:\\{output}")));
        let (popt, pnone) = (m.alloc_str(options), m.alloc_str(""));
        let mut args = Vec::new();
        for p in [pi, po, popt, pnone, cb] {
            args.extend([(p >> 16) as u16, p as u16]);
        }
        match m.call(f, &args) {
            Ok(v) => v as u16,
            Err(e) => {
                eprintln!("mslink: {dll}.{entry}: {e}");
                1
            }
        }
    }

    /// The conversion (0x2114): source filter to the intermediate file, target filter on.
    fn convert(&mut self, strings: &[String; 4]) -> u16 {
        let opt = |s: &String| s.get(2..).unwrap_or("").to_string();
        let r = self.filter(&strings[0], "w4wf", &opt(&strings[1]), "w4wSrc", "w4wInt");
        if r != 0 {
            return r;
        }
        self.filter(&strings[2], "w4wt", &opt(&strings[3]), "w4wInt", "w4wTar")
    }

    /// Recognition (0x1e6e): AUTOREC's format number as the source filter's name.
    fn recognize(&mut self) -> Vec<u8> {
        let mut m = self.machine();
        let rc: i16 = (|| {
            let i = m.load("autorec").ok()?;
            let f = m.proc_address(i, 0, "autorec")?;
            let name = m.alloc_str("C:\\w4wSrc");
            let res = (m.alloc_bytes(&[0; 4]) as u32) << 16;
            m.call(f, &[(name >> 16) as u16, name as u16, 0, (res >> 16) as u16, res as u16]).ok().map(|v| v as i16)
        })()
        .unwrap_or(-2);
        let status = match rc {
            -3 => 8,
            -2 => 2,
            -1 => 1,
            0 => ERR_UNRECOGNIZED,
            _ => 0,
        };
        if status != 0 {
            return slot16(status);
        }
        // 0x1f18: "w4w", the number (two digits at least) and "f": the source filter's name
        let name = format!("w4w{:02}f", rc);
        let mut b = slot16(0);
        b.extend(slot16(name.len() as u16));
        b.extend(name.bytes());
        b.resize(8 + pad4(name.len()), 0);
        b
    }

    /// One request (0xbf2 / 0xb8e): job 0x2d room check {job, file length}; 0x2e conversion
    /// {job, file length, -, the four string lengths}; 0x2f recognition {job, sample length}.
    fn request(&mut self, req: &[u8], out: &mut Vec<Vec<u8>>) {
        match le16(req, 0) {
            // the scratch directory has room (0xc40)
            0x2d => out.push(slot16(0)),
            0x2e => {
                self.lens = [le16(req, 12), le16(req, 16), le16(req, 20), le16(req, 24)].map(|v| v as usize);
                self.want = Want::File { len: le32(req, 4), convert: true };
            }
            0x2f => self.want = Want::File { len: le32(req, 4), convert: false },
            _ => self.want = Want::Done,
        }
    }

    /// The converted file (0x1018 / 0x1216): {status, length, padded length} and the data.
    fn result(&mut self, status: u16) -> Vec<u8> {
        let p = self.work_dir().join("w4wTar");
        let Ok(data) = std::fs::read(&p) else { return slot16(ERR_NO_RESULT) };
        let mut b = slot16(status);
        b.extend((data.len() as u32).to_le_bytes());
        b.extend((pad4(data.len()) as u32).to_le_bytes());
        b.extend(&data);
        b.resize(12 + pad4(data.len()), 0);
        b
    }
}

impl StreamService for MsLink {
    fn receive(&mut self, record: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        // a request is read with StrGet for 28 bytes, which ends early at the end of a
        // record (state 2, 0x5a3): the room check and recognition requests are 8 bytes
        if self.want == Want::Request && self.input.is_empty() {
            let n = record.len().min(28);
            self.request(&record[..n], &mut out);
            self.input.extend_from_slice(&record[n..]);
        } else {
            self.input.extend_from_slice(record);
        }
        loop {
            match self.want {
                Want::Request if !self.input.is_empty() => {
                    let n = self.input.len().min(28);
                    let req: Vec<u8> = self.input.drain(..n).collect();
                    self.request(&req, &mut out);
                }
                Want::File { len, convert } if self.input.len() >= pad4(len as usize) => {
                    let data: Vec<u8> = self.input.drain(..pad4(len as usize)).collect();
                    let dir = self.work_dir();
                    let _ = std::fs::write(dir.join("w4wSrc"), &data[..len as usize]);
                    if convert {
                        self.want = Want::Strings;
                    } else {
                        out.push(self.recognize());
                        self.want = Want::Done;
                    }
                }
                Want::Strings if self.input.len() >= self.lens.iter().map(|&l| pad4(l)).sum::<usize>() => {
                    let mut strings: [String; 4] = Default::default();
                    let limits = [9, 20, 9, 20];
                    let mut bad = false;
                    for k in 0..4 {
                        let n = self.lens[k];
                        let s: Vec<u8> = self.input.drain(..pad4(n)).collect();
                        bad |= n >= limits[k];
                        strings[k] = s[..n].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
                    }
                    let r = if bad { ERR_STRINGS } else { self.convert(&strings) };
                    out.push(if r == 0 || r == 0xc { self.result(r) } else { slot16(r) });
                    self.want = Want::Done;
                }
                _ => break,
            }
        }
        out
    }

    fn finished(&self) -> bool {
        self.want == Want::Done
    }

    fn closed(&mut self) {
        if let Some(w) = self.work.take() {
            let _ = std::fs::remove_dir_all(w);
        }
    }
}

impl Drop for MsLink {
    fn drop(&mut self) {
        self.closed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_flow() {
        let mut s = MsLink::new(PathBuf::from("/nonexistent"));
        // GlobalView's room check is an 8-byte record {0x2d, file length}
        assert_eq!(s.receive(&[0x2d, 0, 0, 0, 0, 0x16, 0, 0], None), vec![slot16(0)]);
        assert!(!s.finished());
        let mut req = vec![0u8; 28];
        req[0] = 0x2d;
        assert_eq!(s.receive(&req, None), vec![slot16(0)]);
        assert!(!s.finished());
        // a conversion with a missing filter: the file, then the strings, then an error status
        let mut req = vec![0u8; 28];
        req[0] = 0x2e;
        req[4] = 5;
        req[12] = 6;
        req[16] = 2;
        req[20] = 6;
        req[24] = 2;
        assert!(s.receive(&req, None).is_empty());
        assert!(s.receive(b"hello\0\0\0", None).is_empty());
        let r = s.receive(b"w4w01f\0\0..\0\0w4w01t\0\0..\0\0", None);
        assert_eq!(r, vec![slot16(ERR_NO_DLL)]);
        assert!(s.finished());
    }
}
