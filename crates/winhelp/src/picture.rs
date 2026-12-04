//! Pictures of a help file (`|bmN`, SHG / MRB containers): device-dependent and
//! device-independent bitmaps, optionally RLE / LZ77 packed. Metafiles are not drawn.
use super::{lz77, rle, Rd};

/// A decoded picture as 0xRRGGBB pixels.
#[derive(Clone, Debug)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
    /// hotspot rectangles (x, y, w, h) with their link data (SHG), not yet interpreted
    pub hotspots: Vec<(i32, i32, i32, i32)>,
}

pub fn decode(f: &[u8]) -> Option<Picture> {
    let magic = u16::from_le_bytes([*f.first()?, *f.get(1)?]);
    if magic != 0x506c && magic != 0x706c {
        return None;
    }
    let n = u16::from_le_bytes([f[2], f[3]]) as usize;
    // pick the best resolution: prefer a colour DIB, else the first picture
    let mut best: Option<Picture> = None;
    for i in 0..n {
        let off = u32::from_le_bytes(f.get(4 + 4 * i..8 + 4 * i)?.try_into().ok()?) as usize;
        if let Some(p) = decode_one(f.get(off..)?) {
            let better = match &best {
                None => true,
                Some(b) => p.width * p.height > b.width * b.height,
            };
            if better {
                best = Some(p);
            }
        }
    }
    if best.is_none() {
        for ((_, w, h), wmf) in metafiles(f) {
            if let Some(p) = wmf_picture(&wmf, w, h) {
                return Some(p);
            }
        }
    }
    best
}

/// Draw a metafile made of StretchDIBits records (the form the help compiler gives pasted
/// screen shots) at its size in HIMETRIC units (0.01 mm) at 96 dpi.
fn wmf_picture(wmf: &[u8], w_himetric: u16, h_himetric: u16) -> Option<Picture> {
    let width = ((w_himetric as usize * 96 + 1270) / 2540).max(1);
    let height = ((h_himetric as usize * 96 + 1270) / 2540).max(1);
    let mut p = 18;
    let mut out: Option<Picture> = None;
    while p + 6 <= wmf.len() {
        let size = u32::from_le_bytes(wmf[p..p + 4].try_into().ok()?) as usize * 2;
        let func = u16::from_le_bytes(wmf[p + 4..p + 6].try_into().ok()?);
        if size < 6 || func == 0 {
            break;
        }
        let rec = wmf.get(p + 6..(p + size).min(wmf.len()))?;
        if func == 0x0f43 && rec.len() > 22 + 40 {
            if let Some(dib) = decode_dib(&rec[22..]) {
                // a pasted screen shot: shown at its own resolution, which reads better than
                // WinHelp's scaling to the metafile's physical size
                if std::env::var_os("GVHELP_SCALE_METAFILES").is_none() {
                    return Some(dib);
                }
                let mut pic = Picture { width, height, pixels: vec![0xffffff; width * height], hotspots: Vec::new() };
                for y in 0..height {
                    for x in 0..width {
                        let sx = x * dib.width / width;
                        let sy = y * dib.height / height;
                        pic.pixels[y * width + x] = dib.pixels[sy * dib.width + sx];
                    }
                }
                out = Some(pic);
            }
        }
        p += size;
    }
    out
}

/// A packed DIB (BITMAPINFOHEADER, colour table, bottom-up rows).
pub fn decode_dib(b: &[u8]) -> Option<Picture> {
    let rd32 = |o: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?)) };
    let hsize = rd32(0)? as usize;
    let width = rd32(4)? as i32;
    let height = rd32(8)? as i32;
    let bitcount = u16::from_le_bytes(b.get(14..16)?.try_into().ok()?) as usize;
    let compression = rd32(16)?;
    let used = rd32(32)? as usize;
    if compression != 0 || width <= 0 || width > 8192 || height == 0 || height.abs() > 8192 {
        return None;
    }
    let (w, h) = (width as usize, height.unsigned_abs() as usize);
    let ncolors = if bitcount <= 8 { if used > 0 { used } else { 1 << bitcount } } else { 0 };
    let mut pal = Vec::with_capacity(ncolors);
    for i in 0..ncolors {
        let o = hsize + 4 * i;
        let q = b.get(o..o + 4)?;
        pal.push((q[2] as u32) << 16 | (q[1] as u32) << 8 | q[0] as u32);
    }
    let bits = b.get(hsize + 4 * ncolors..)?;
    let stride = (w * bitcount).div_ceil(32) * 4;
    let mut pixels = vec![0xffffff; w * h];
    for y in 0..h {
        let row = bits.get(y * stride..)?;
        let ty = if height > 0 { h - 1 - y } else { y };
        for x in 0..w {
            let v = match bitcount {
                1 => (row.get(x / 8).copied().unwrap_or(0) >> (7 - x % 8)) as usize & 1,
                4 => (row.get(x / 2).copied().unwrap_or(0) >> if x % 2 == 0 { 4 } else { 0 }) as usize & 15,
                8 => row.get(x).copied().unwrap_or(0) as usize,
                24 => {
                    let q = row.get(3 * x..3 * x + 3).unwrap_or(&[255, 255, 255]);
                    pixels[ty * w + x] = (q[2] as u32) << 16 | (q[1] as u32) << 8 | q[0] as u32;
                    continue;
                }
                _ => return None,
            };
            pixels[ty * w + x] = pal.get(v).copied().unwrap_or(0);
        }
    }
    Some(Picture { width: w, height: h, pixels, hotspots: Vec::new() })
}

fn decode_one(p: &[u8]) -> Option<Picture> {
    let mut r = Rd::new(p);
    let ptype = r.u8();
    let packing = r.u8();
    if ptype != 5 && ptype != 6 {
        return None;
    }
    let _xdpi = r.cu32();
    let _ydpi = r.cu32();
    let _planes = r.cu16();
    let bitcount = r.cu16() as usize;
    let width = r.cu32() as usize;
    let height = r.cu32() as usize;
    let colors_used = r.cu32() as usize;
    let _important = r.cu32();
    let csize = r.cu32() as usize;
    let _hsize = r.cu32();
    let coff = r.u32() as usize;
    let _hoff = r.u32();
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return None;
    }
    let mut palette: Vec<u32> = Vec::new();
    if ptype == 6 && bitcount <= 8 {
        let n = if colors_used > 0 { colors_used } else { 1 << bitcount };
        for _ in 0..n {
            let b = r.u8() as u32;
            let g = r.u8() as u32;
            let rr = r.u8() as u32;
            let _ = r.u8();
            palette.push(rr << 16 | g << 8 | b);
        }
    }
    if palette.is_empty() && bitcount == 1 {
        palette = vec![0x000000, 0xffffff];
    }
    let raw = p.get(coff..(coff + csize).min(p.len()))?;
    let stride = (width * bitcount).div_ceil(32) * 4;
    let stride_ddb = (width * bitcount).div_ceil(16) * 2;
    let data = match packing {
        0 => raw.to_vec(),
        1 => rle(raw),
        2 => lz77(raw, stride * height + 64),
        3 => rle(&lz77(raw, usize::MAX >> 1)),
        _ => return None,
    };
    let (stride, bottom_up) = if ptype == 6 { (stride, true) } else { (stride_ddb, false) };
    let mut pixels = vec![0xffffffu32; width * height];
    for y in 0..height {
        let row = &data.get(y * stride..)?;
        let ty = if bottom_up { height - 1 - y } else { y };
        for x in 0..width {
            let v = match bitcount {
                1 => (row.get(x / 8).copied().unwrap_or(0) >> (7 - x % 8)) as usize & 1,
                4 => (row.get(x / 2).copied().unwrap_or(0) >> (if x % 2 == 0 { 4 } else { 0 })) as usize & 15,
                8 => row.get(x).copied().unwrap_or(0) as usize,
                24 => {
                    let b = row.get(3 * x).copied().unwrap_or(0) as u32;
                    let g = row.get(3 * x + 1).copied().unwrap_or(0) as u32;
                    let rr = row.get(3 * x + 2).copied().unwrap_or(0) as u32;
                    pixels[ty * width + x] = rr << 16 | g << 8 | b;
                    continue;
                }
                _ => return None,
            };
            pixels[ty * width + x] = if palette.is_empty() {
                if v == 0 { 0 } else { 0xffffff }
            } else {
                palette.get(v).copied().unwrap_or(0)
            };
        }
    }
    Some(Picture { width, height, pixels, hotspots: Vec::new() })
}

/// Metafile pictures of a `|bmN` file: (mapping mode, width, height) and the decompressed
/// Windows metafile (WMF, starting with its 18-byte header).
pub fn metafiles(f: &[u8]) -> Vec<((u16, u16, u16), Vec<u8>)> {
    let mut out = Vec::new();
    if f.len() < 4 || (f[0..2] != [0x6c, 0x50] && f[0..2] != [0x6c, 0x70]) {
        return out;
    }
    let n = u16::from_le_bytes([f[2], f[3]]) as usize;
    for i in 0..n {
        let Some(off) = f.get(4 + 4 * i..8 + 4 * i).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else { break };
        let Some(p) = f.get(off..) else { continue };
        let mut r = Rd::new(p);
        if r.u8() != 8 {
            continue;
        }
        let packing = r.u8();
        let mapping = r.cu16();
        let width = r.u16();
        let height = r.u16();
        let dsize = r.cu32() as usize;
        let csize = r.cu32() as usize;
        let _hsize = r.cu32();
        let coff = r.u32() as usize;
        let Some(raw) = p.get(coff..(coff + csize).min(p.len())) else { continue };
        let data = match packing {
            0 => raw.to_vec(),
            1 => rle(raw),
            2 => lz77(raw, dsize),
            3 => rle(&lz77(raw, usize::MAX >> 1)),
            _ => continue,
        };
        out.push(((mapping, width, height), data));
    }
    out
}
