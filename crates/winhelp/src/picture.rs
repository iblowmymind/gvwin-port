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
    best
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
