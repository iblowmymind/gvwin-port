//! Conversion of the Mesa display bitmap (as mapped by the Guam display agent) to a host
//! 0x00RRGGBB frame buffer of arbitrary size.
//!
//! * monochrome: 1 bit per pixel, 16 pixels per word, MSB = leftmost pixel, 1 = black.
//! * color:      8 bits per pixel, 2 pixels per word, high byte = left pixel, index into the
//!               256-entry color lookup table the display agent maintains. Each LUT entry is
//!               full 24-bit RGB, so GV's 256 colours are picked from the whole 16.7M space.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayKind {
    Monochrome,
    Color8,
}

impl DisplayKind {
    pub fn bits_per_pixel(self) -> usize {
        match self {
            DisplayKind::Monochrome => 1,
            DisplayKind::Color8 => 8,
        }
    }
    /// Mesa words needed for one scan line of `width` pixels (lines are word aligned).
    pub fn words_per_line(self, width: usize) -> usize {
        (width * self.bits_per_pixel() + 15) / 16
    }
}

/// Convert display memory to pixels. `lut` is only used for `Color8`.
/// Only lines for which `dirty_line(y)` is true are converted (pass `|_| true` for all).
pub fn convert(
    kind: DisplayKind,
    width: usize,
    height: usize,
    words: &[u16],
    lut: &[u32; 256],
    out: &mut [u32],
    mut dirty_line: impl FnMut(usize) -> bool,
) {
    let wpl = kind.words_per_line(width);
    for y in 0..height {
        if !dirty_line(y) {
            continue;
        }
        let src = &words[(y * wpl).min(words.len())..((y + 1) * wpl).min(words.len())];
        let dst = &mut out[y * width..(y + 1) * width];
        match kind {
            DisplayKind::Monochrome => {
                let mut x = 0;
                for &w in src {
                    for b in (0..16).rev() {
                        if x >= width {
                            break;
                        }
                        dst[x] = if (w >> b) & 1 != 0 { 0x000000 } else { 0xFFFFFF };
                        x += 1;
                    }
                }
            }
            DisplayKind::Color8 => {
                let mut x = 0;
                for &w in src {
                    if x < width {
                        dst[x] = lut[(w >> 8) as usize];
                        x += 1;
                    }
                    if x < width {
                        dst[x] = lut[(w & 0xFF) as usize];
                        x += 1;
                    }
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
    fn mono_and_color() {
        let lut = {
            let mut l = [0u32; 256];
            l[1] = 0x112233;
            l[2] = 0x445566;
            l
        };
        let mut out = vec![0; 16];
        convert(DisplayKind::Monochrome, 16, 1, &[0x8001], &lut, &mut out, |_| true);
        assert_eq!(out[0], 0);
        assert_eq!(out[1], 0xFFFFFF);
        assert_eq!(out[15], 0);
        let mut out = vec![0; 3];
        convert(DisplayKind::Color8, 3, 1, &[0x0102, 0x0200], &lut, &mut out, |_| true);
        assert_eq!(out, vec![0x112233, 0x445566, 0x445566]);
        let mut big = Vec::new();
        upscale(&[1, 2], 2, 1, 2, &mut big);
        assert_eq!(big, vec![1, 1, 2, 2, 1, 1, 2, 2]);
    }
}
