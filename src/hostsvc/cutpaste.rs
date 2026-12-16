//! Cut & Paste with the host clipboard: the native counterpart of CUTPASTE.EXE (server 0x65).
//!
//! Requests are little-endian dwords (CUTPASTE dispatch 0x64):
//! * 2 hello -> {3, 0x10, 0, 0x10000}
//! * 4 get the clipboard {4, len, x, format, maxLen}: format 1 CF_TEXT (ANSI text without the
//!   NUL), 2 CF_BITMAP and 8 CF_DIB (both answered with a packed DIB). Reply: one record
//!   {5, 0x14 + n, 0, format, n} followed by the n data bytes, or {5, 0xc, status} on error.
//! * 6 put on the clipboard {6, len, x, format, n, data}: format 1 text, 2 a packed DIB ->
//!   {7, 0xc, status}
//! * 8 close -> {9, 0xc, 0}, then the stream is deleted; other -> {cmd, 0xc, 2}
//!
//! Status: 0 ok, 1 failure / short request, 2 unknown command, 4 too large, 5 unsupported
//! format, 6 format not on the clipboard, 7 clipboard busy (cannot be opened).
use super::le32;
use mesa::agents::StreamService;

pub const SERVER: u32 = 0x65;

/// Clipboard contents in Windows terms.
pub trait Clipboard {
    /// CF_TEXT: ANSI (cp1252) text with CR LF line ends. Err(status) on failure.
    fn get_text(&mut self) -> Result<Vec<u8>, u32>;
    fn set_text(&mut self, ansi: &[u8]) -> Result<(), u32>;
    /// A packed DIB (BITMAPINFOHEADER, colour table, bits).
    fn get_dib(&mut self) -> Result<Vec<u8>, u32>;
    fn set_dib(&mut self, dib: &[u8]) -> Result<(), u32>;
}

/// The host clipboard (arboard): Unicode text and RGBA images, converted to and from the
/// Windows formats CUTPASTE exchanged.
#[cfg(not(target_os = "uefi"))]
pub struct HostClipboard;

#[cfg(not(target_os = "uefi"))]
thread_local! {
    /// One clipboard connection for the life of the program: on X11 and Wayland the data put
    /// on the clipboard is served by this object, so it must outlive the request.
    static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` on the host clipboard; 7 (cannot open the clipboard) if there is none.
#[cfg(not(target_os = "uefi"))]
fn with<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, u32>) -> Result<T, u32> {
    CLIPBOARD.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            *c = Some(arboard::Clipboard::new().map_err(|_| 7u32)?);
        }
        f(c.as_mut().unwrap())
    })
}

#[cfg(not(target_os = "uefi"))]
impl Clipboard for HostClipboard {
    fn get_text(&mut self) -> Result<Vec<u8>, u32> {
        let t = with(|c| c.get_text().map_err(|_| 6u32))?;
        let t = t.replace("\r\n", "\n").replace('\n', "\r\n");
        Ok(winhelp::to_ansi(&t))
    }
    fn set_text(&mut self, ansi: &[u8]) -> Result<(), u32> {
        let mut t = winhelp::latin1(ansi);
        if !cfg!(windows) {
            t = t.replace("\r\n", "\n");
        }
        with(|c| c.set_text(t).map_err(|_| 1u32))
    }
    fn get_dib(&mut self) -> Result<Vec<u8>, u32> {
        let img = with(|c| c.get_image().map_err(|_| 6u32))?;
        let (w, h) = (img.width, img.height);
        if w == 0 || h == 0 || w > 0x705f || h > 0x705f {
            return Err(4);
        }
        Ok(dib24(w, h, |x, y| {
            let p = &img.bytes[(y * w + x) * 4..(y * w + x) * 4 + 4];
            [p[0], p[1], p[2]]
        }))
    }
    fn set_dib(&mut self, dib: &[u8]) -> Result<(), u32> {
        let p = winhelp::picture::decode_dib(dib).ok_or(5u32)?;
        let mut bytes = Vec::with_capacity(p.width * p.height * 4);
        for &c in &p.pixels {
            bytes.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]);
        }
        with(|c| {
            c.set_image(arboard::ImageData {
                width: p.width,
                height: p.height,
                bytes: bytes.into(),
            })
            .map_err(|_| 1u32)
        })
    }
}

/// A 24-bit bottom-up packed DIB from a pixel function returning [r, g, b].
pub fn dib24(w: usize, h: usize, px: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
    let stride = (w * 3 + 3) & !3;
    let mut d = Vec::with_capacity(40 + stride * h);
    for v in [40u32, w as u32, h as u32] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&24u16.to_le_bytes());
    for v in [0u32, (stride * h) as u32, 3780, 3780, 0, 0] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..h).rev() {
        let start = d.len();
        for x in 0..w {
            let [r, g, b] = px(x, y);
            d.extend_from_slice(&[b, g, r]);
        }
        d.resize(start + stride, 0);
    }
    d
}

pub struct CutPasteService {
    clip: Box<dyn Clipboard>,
    done: bool,
}

impl CutPasteService {
    pub fn new(clip: Box<dyn Clipboard>) -> Self {
        CutPasteService { clip, done: false }
    }
}

fn short(code: u32, status: u32) -> Vec<u8> {
    [code, 0xc, status]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

impl StreamService for CutPasteService {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        let cmd = le32(r, 0);
        if r.len() < 0xc {
            return vec![short(cmd, 1)];
        }
        let out = match cmd {
            2 => [3u32, 0x10, 0, 0x10000]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            4 => {
                if r.len() < 0x14 {
                    return vec![short(5, 1)];
                }
                let format = le32(r, 0xc);
                let max = le32(r, 0x10) as usize;
                let data = match format {
                    1 => self.clip.get_text(),
                    2 | 8 => self.clip.get_dib(),
                    _ => Err(5),
                };
                match data {
                    Ok(d) if max != 0 && d.len() > max => short(5, 4),
                    Ok(d) => {
                        let mut v: Vec<u8> =
                            [5u32, 0x14 + d.len() as u32, 0, format, d.len() as u32]
                                .iter()
                                .flat_map(|v| v.to_le_bytes())
                                .collect();
                        v.extend_from_slice(&d);
                        v
                    }
                    Err(s) => short(5, s),
                }
            }
            // put (0x12c8): a request without data (under 0x15 bytes) -> 1; only CF_TEXT and
            // CF_DIB are accepted, anything else (CF_DIB 8 included) -> 5
            6 if r.len() < 0x15 => short(7, 1),
            6 => {
                let format = le32(r, 0xc);
                let n = le32(r, 0x10) as usize;
                let data = &r[0x14.min(r.len())..(0x14 + n).min(r.len())];
                let res = match format {
                    1 => self.clip.set_text(data),
                    2 => self.clip.set_dib(data),
                    _ => Err(5),
                };
                short(7, res.err().unwrap_or(0))
            }
            8 => {
                self.done = true;
                short(9, 0)
            }
            c => short(c, 2),
        };
        vec![out]
    }
    fn finished(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Mem(Vec<u8>);
    impl Clipboard for Mem {
        fn get_text(&mut self) -> Result<Vec<u8>, u32> {
            if self.0.is_empty() {
                Err(6)
            } else {
                Ok(self.0.clone())
            }
        }
        fn set_text(&mut self, a: &[u8]) -> Result<(), u32> {
            self.0 = a.to_vec();
            Ok(())
        }
        fn get_dib(&mut self) -> Result<Vec<u8>, u32> {
            Err(6)
        }
        fn set_dib(&mut self, _: &[u8]) -> Result<(), u32> {
            Err(5)
        }
    }
    fn req(v: &[u32], data: &[u8]) -> Vec<u8> {
        let mut r: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        r.extend_from_slice(data);
        r
    }
    #[test]
    fn put_then_get() {
        let mut s = CutPasteService::new(Box::new(Mem::default()));
        assert_eq!(
            s.receive(&req(&[4, 0x14, 0, 1, 0], &[]), None),
            vec![short(5, 6)]
        );
        assert_eq!(
            s.receive(&req(&[6, 0x17, 0, 1, 3], b"abc"), None),
            vec![short(7, 0)]
        );
        let r = s.receive(&req(&[4, 0x14, 0, 1, 0], &[]), None);
        assert_eq!(r[0], req(&[5, 0x17, 0, 1, 3], b"abc"));
        assert_eq!(
            s.receive(&req(&[4, 0x14, 0, 1, 2], &[]), None),
            vec![short(5, 4)]
        );
    }
    #[test]
    fn dib_roundtrip() {
        let d = dib24(3, 2, |x, y| [x as u8 * 10, y as u8, 7]);
        let p = winhelp::picture::decode_dib(&d).unwrap();
        assert_eq!((p.width, p.height), (3, 2));
        assert_eq!(p.pixels[1 * 3 + 2], 20 << 16 | 1 << 8 | 7);
    }
}
