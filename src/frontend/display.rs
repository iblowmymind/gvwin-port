//! Conversion of the Mesa display bitmap (as mapped by the Guam display agent) to a host
//! 0x00RRGGBB frame buffer, plus the cursor overlay.
//!
//! GVWMAIN keeps the display bitmap in Windows DIB order ("display format", docs/gvwmain-re.md
//! BitBlt): the bytes of each scan line form a plain stream, so the first byte of a Mesa word is
//! its low byte.
//!
//! * monochrome: 1 bit per pixel, MSB of each byte = leftmost pixel, 1 = black.
//! * 4-bit:      2 pixels per byte, high nibble left, CLT index.
//! * 8-bit:      1 pixel per byte, CLT index. Each CLT entry is full 24-bit RGB.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayKind {
    Monochrome,
    Color4,
    Color8,
}

impl DisplayKind {
    /// GVWin display type (FCB word 37 / GVWIN.INI [Display] Mode).
    pub fn from_type(t: u16) -> DisplayKind {
        match t {
            1 => DisplayKind::Color4,
            2 => DisplayKind::Color8,
            _ => DisplayKind::Monochrome,
        }
    }
    pub fn bits_per_pixel(self) -> usize {
        match self {
            DisplayKind::Monochrome => 1,
            DisplayKind::Color4 => 4,
            DisplayKind::Color8 => 8,
        }
    }
}

#[inline]
fn byte_at(words: &[u16], i: usize) -> u8 {
    let w = words.get(i / 2).copied().unwrap_or(0);
    if i & 1 == 0 {
        w as u8
    } else {
        (w >> 8) as u8
    }
}

/// Convert display memory to pixels. `stride` is the scan line length in words; `invert`
/// is the display agent's complemented background (monochrome only).
#[allow(clippy::too_many_arguments)]
pub fn convert(
    kind: DisplayKind,
    width: usize,
    height: usize,
    stride: usize,
    words: &[u16],
    lut: &[u32; 256],
    invert: bool,
    out: &mut [u32],
) {
    let (black, white) = if invert {
        (0xFFFFFF, 0x000000)
    } else {
        (0x000000, 0xFFFFFF)
    };
    for y in 0..height {
        let base = y * stride * 2;
        let dst = &mut out[y * width..(y + 1) * width];
        match kind {
            DisplayKind::Monochrome => {
                for (x, px) in dst.iter_mut().enumerate() {
                    let b = byte_at(words, base + x / 8);
                    *px = if (b >> (7 - (x & 7))) & 1 != 0 {
                        black
                    } else {
                        white
                    };
                }
            }
            DisplayKind::Color4 => {
                for (x, px) in dst.iter_mut().enumerate() {
                    let b = byte_at(words, base + x / 2);
                    let i = if x & 1 == 0 { b >> 4 } else { b & 0xF };
                    *px = lut[i as usize];
                }
            }
            DisplayKind::Color8 => {
                for (x, px) in dst.iter_mut().enumerate() {
                    *px = lut[byte_at(words, base + x) as usize];
                }
            }
        }
    }
}

/// Draw the 16x16 Pilot cursor (MSB = leftmost pixel, 1 = ink) with its top-left corner at
/// (x, y), as GVWMAIN's Windows cursor with hot spot (0, 0) appears.
pub fn draw_cursor(
    out: &mut [u32],
    width: usize,
    height: usize,
    pattern: &[u16; 16],
    x: i32,
    y: i32,
    ink: u32,
) {
    for (row, &bits) in pattern.iter().enumerate() {
        let py = y + row as i32;
        if py < 0 || py >= height as i32 {
            continue;
        }
        for col in 0..16 {
            let px = x + col;
            if px < 0 || px >= width as i32 {
                continue;
            }
            if (bits >> (15 - col)) & 1 != 0 {
                out[py as usize * width + px as usize] = ink;
            }
        }
    }
}

/// The digits GVWMAIN's MP cursor shows: Courier New at -13 (13 pixels per em), the size its
/// font loop (0x20e35) settles on for four digits in 32 pixels, as the Windows rasterizer draws
/// them (monochrome, hinted): an 8x15 cell per digit, bit 7 = leftmost pixel, baseline below row
/// 10 (tmAscent 11). Rendered from Microsoft's Courier New 2.82 (cour.ttf, core fonts package).
pub(crate) const MP_DIGITS: [[u8; 15]; 10] = [
    [0, 0, 0, 60, 66, 66, 66, 66, 66, 66, 60, 0, 0, 0, 0],
    [0, 0, 8, 56, 8, 8, 8, 8, 8, 62, 0, 0, 0, 0, 0],
    [0, 0, 0, 56, 68, 4, 8, 16, 32, 68, 124, 0, 0, 0, 0],
    [0, 0, 0, 56, 68, 4, 24, 4, 4, 68, 56, 0, 0, 0, 0],
    [0, 0, 0, 12, 20, 36, 36, 126, 4, 4, 14, 0, 0, 0, 0],
    [0, 0, 0, 62, 32, 32, 60, 2, 2, 66, 60, 0, 0, 0, 0],
    [0, 0, 0, 14, 16, 32, 60, 34, 34, 34, 28, 0, 0, 0, 0],
    [0, 0, 0, 126, 66, 2, 4, 4, 8, 8, 8, 0, 0, 0, 0],
    [0, 0, 0, 60, 66, 66, 60, 66, 66, 66, 60, 0, 0, 0, 0],
    [0, 0, 0, 60, 66, 66, 66, 62, 2, 4, 120, 0, 0, 0, 0],
];

/// The maintenance-panel code as GVWMAIN shows it in place of the cursor (WRMP 0x20cd0): a
/// 32x32 cursor whose AND mask is all 0 and XOR mask white with "%04d" drawn black from (0,0)
/// by DrawText, hotspot at its centre (CreateCursor cx/2, cy/2). (x, y) is the pointer.
pub fn draw_mp_cursor(out: &mut [u32], width: usize, height: usize, mp: u16, x: i32, y: i32) {
    let (x, y) = (x - 16, y - 16);
    let text = format!("{:04}", mp % 10000);
    let mut put = |px: i32, py: i32, c: u32| {
        if px >= 0 && py >= 0 && (px as usize) < width && (py as usize) < height {
            out[py as usize * width + px as usize] = c;
        }
    };
    // transparent background, the digits centred in the 32x32 square (glyphs are 15 rows)
    for (i, ch) in text.bytes().enumerate() {
        let g = &MP_DIGITS[(ch - b'0') as usize];
        for (row, bits) in g.iter().enumerate() {
            for col in 0..8 {
                if bits >> (7 - col) & 1 != 0 {
                    put(x + i as i32 * 8 + col, y + 8 + row as i32, 0x000000);
                }
            }
        }
    }
}

/// Nearest-neighbour integer up-scaling for high-DPI hosts (scale >= 1).
pub fn upscale(src: &[u32], w: usize, h: usize, scale: usize, dst: &mut Vec<u32>) {
    if scale <= 1 {
        dst.clear();
        dst.extend_from_slice(src);
        return;
    }
    let dw = w * scale;
    dst.resize(dw * h * scale, 0);
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let base = y * scale * dw;
        for (x, &p) in row.iter().enumerate() {
            for s in 0..scale {
                dst[base + x * scale + s] = p;
            }
        }
        for s in 1..scale {
            dst.copy_within(base..base + dw, base + s * dw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_format() {
        let mut lut = [0u32; 256];
        lut[1] = 0x112233;
        lut[2] = 0x445566;
        // bytes 0x80, 0x01: pixel 0 and pixel 15 black
        let mut out = vec![0; 16];
        convert(
            DisplayKind::Monochrome,
            16,
            1,
            1,
            &[0x0180],
            &lut,
            false,
            &mut out,
        );
        assert_eq!(out[0], 0);
        assert_eq!(out[1], 0xFFFFFF);
        assert_eq!(out[15], 0);
        let mut out = vec![0; 3];
        convert(
            DisplayKind::Color8,
            3,
            1,
            2,
            &[0x0201, 0x0002],
            &lut,
            false,
            &mut out,
        );
        assert_eq!(out, vec![0x112233, 0x445566, 0x445566]);
        let mut out = vec![0; 4];
        convert(
            DisplayKind::Color4,
            4,
            1,
            1,
            &[0x2012],
            &lut,
            false,
            &mut out,
        );
        assert_eq!(out, vec![0x112233, 0x445566, 0x445566, 0]);
        let mut big = Vec::new();
        upscale(&[1, 2], 2, 1, 2, &mut big);
        assert_eq!(big, vec![1, 1, 2, 2, 1, 1, 2, 2]);
    }
}

#[cfg(test)]
mod mp_cursor_tests {
    #[test]
    fn mp_cursor_layout() {
        let mut px = vec![0x808080u32; 40 * 40];
        super::draw_mp_cursor(&mut px, 40, 40, 8000, 20, 20);
        let row = |y: usize| -> String { (4..36).map(|x| if px[y * 40 + x] == 0 { '#' } else { '.' }).collect() };
        // the background stays transparent: the square's corner keeps the desktop colour
        assert_eq!(px[4 * 40 + 4], 0x808080);
        // the digits are vertically centred: 8 rows of padding, then "8000" whose first
        // row of ink is glyph row 3
        assert_eq!(row(4 + 8 + 3), "..####....####....####....####..");
        assert_eq!(row(4 + 7), "................................");
    }
}
