//! Text for the front end's own dialogs, in the firmware's system font (the glyphs its
//! console uses, taken from the HII font database once at start-up).
pub struct Font {
    pub width: usize,
    pub height: usize,
    /// printable ASCII 0x20..0x7f, `width * height` bytes each (non-zero = ink)
    glyphs: Vec<Vec<u8>>,
}

impl Font {
    /// A font of empty glyphs (no firmware font): dialogs still show their boxes and buttons.
    pub fn blank() -> Font {
        Font {
            width: 8,
            height: 16,
            glyphs: vec![vec![0; 8 * 16]; 0x60],
        }
    }

    #[cfg(target_os = "uefi")]
    pub fn from_firmware() -> Option<Font> {
        use crate::efi::{self, HiiFont, ImageOutput};
        let hii = efi::locate::<HiiFont>(&efi::HII_FONT_GUID)?.as_ptr();
        let mut glyphs = Vec::new();
        let (mut width, mut height) = (0usize, 0usize);
        for c in 0x20u16..0x80 {
            let mut img: *mut ImageOutput = core::ptr::null_mut();
            let mut baseline = 0usize;
            // SAFETY: GetGlyph allocates the image and its bitmap, both freed here.
            let g = unsafe {
                if efi::is_error(((*hii).get_glyph)(
                    hii,
                    c,
                    core::ptr::null(),
                    &mut img,
                    &mut baseline,
                )) || img.is_null()
                {
                    None
                } else {
                    let (w, h) = ((*img).width as usize, (*img).height as usize);
                    let px = std::slice::from_raw_parts((*img).bitmap, w * h);
                    let g: Vec<u8> = px
                        .iter()
                        .map(|&p| {
                            ((p & 0xff) + ((p >> 8) & 0xff) + ((p >> 16) & 0xff) > 0x180) as u8
                        })
                        .collect();
                    (efi::boot_services().free_pool)((*img).bitmap.cast());
                    (efi::boot_services().free_pool)(img.cast());
                    Some((w, h, g))
                }
            };
            match g {
                Some((w, h, g)) if width == 0 || (w, h) == (width, height) => {
                    (width, height) = (w, h);
                    glyphs.push(g);
                }
                _ => glyphs.push(Vec::new()),
            }
        }
        if width == 0 {
            return None;
        }
        for g in glyphs.iter_mut().filter(|g| g.len() != width * height) {
            *g = vec![0; width * height];
        }
        Some(Font {
            width,
            height,
            glyphs,
        })
    }

    /// Draw `text` with its top-left corner at (x, y), clipped to the buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        buf: &mut [u32],
        bw: usize,
        bh: usize,
        x: i32,
        y: i32,
        text: &str,
        rgb: u32,
    ) {
        for (i, ch) in text.chars().enumerate() {
            let c = ch as u32;
            let g = if (0x20..0x80).contains(&c) {
                &self.glyphs[(c - 0x20) as usize]
            } else {
                &self.glyphs[(b'?' - 0x20) as usize]
            };
            let gx = x + (i * self.width) as i32;
            for row in 0..self.height {
                let py = y + row as i32;
                if py < 0 || py >= bh as i32 {
                    continue;
                }
                for col in 0..self.width {
                    let px = gx + col as i32;
                    if px >= 0 && px < bw as i32 && g[row * self.width + col] != 0 {
                        buf[py as usize * bw + px as usize] = rgb;
                    }
                }
            }
        }
    }
}
