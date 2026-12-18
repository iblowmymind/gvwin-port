//! The screen: the firmware's Graphics Output Protocol. Pixels are written with Blt, which
//! takes 0x00RRGGBB words (BGRX in memory) whatever the hardware's pixel format is.
#[cfg(target_os = "uefi")]
use crate::efi::{self, GraphicsOutput, ModeInfo};

#[cfg(target_os = "uefi")]
pub struct Gop {
    gop: *mut GraphicsOutput,
}

/// A graphics mode: (number, width, height).
pub type Mode = (u32, u32, u32);

#[cfg(target_os = "uefi")]
impl Gop {
    /// The console's graphics output (the screen the firmware shows its console on), else the
    /// first one there is.
    pub fn open() -> Option<Gop> {
        // GVWIN_GOP=bltonly (UEFI shell variable, for testing): an output without a frame
        // buffer, such as the console splitter some firmwares give as the console's
        if std::env::var("GVWIN_GOP").is_ok_and(|v| v == "bltonly") {
            for h in efi::handles(&efi::GRAPHICS_OUTPUT_GUID) {
                if let Some(g) = efi::protocol::<GraphicsOutput>(h, &efi::GRAPHICS_OUTPUT_GUID) {
                    // SAFETY: the driver's mode structure.
                    if unsafe { (*(*g.as_ptr()).mode).frame_buffer_base == 0 } {
                        eprintln!("gop: GVWIN_GOP=bltonly");
                        return Some(Gop { gop: g.as_ptr() });
                    }
                }
            }
        }
        // SAFETY: the system table's console output handle.
        let h = unsafe { (*efi::system_table()).console_out_handle };
        let gop = efi::protocol::<GraphicsOutput>(h, &efi::GRAPHICS_OUTPUT_GUID)
            .or_else(|| efi::locate::<GraphicsOutput>(&efi::GRAPHICS_OUTPUT_GUID))?;
        Some(Gop { gop: gop.as_ptr() })
    }

    pub fn as_ptr(&self) -> *mut GraphicsOutput {
        self.gop
    }

    fn info(&self) -> ModeInfo {
        // SAFETY: Mode and Mode->Info stay valid while the protocol is installed.
        unsafe { *(*(*self.gop).mode).info }
    }

    pub fn size(&self) -> (usize, usize) {
        let i = self.info();
        (
            i.horizontal_resolution as usize,
            i.vertical_resolution as usize,
        )
    }

    pub fn current(&self) -> u32 {
        // SAFETY: as above.
        unsafe { (*(*self.gop).mode).mode }
    }

    pub fn modes(&self) -> Vec<Mode> {
        // SAFETY: as above.
        let max = unsafe { (*(*self.gop).mode).max_mode };
        let mut v = Vec::new();
        for n in 0..max {
            let mut size = 0usize;
            let mut info: *mut ModeInfo = core::ptr::null_mut();
            // SAFETY: QueryMode allocates `info`, freed here.
            unsafe {
                if efi::is_error(((*self.gop).query_mode)(self.gop, n, &mut size, &mut info))
                    || info.is_null()
                {
                    continue;
                }
                v.push((
                    n,
                    (*info).horizontal_resolution,
                    (*info).vertical_resolution,
                ));
                (efi::boot_services().free_pool)(info.cast());
            }
        }
        v
    }

    pub fn set_mode(&mut self, n: u32) -> bool {
        // SAFETY: SetMode with a mode number QueryMode returned.
        unsafe { !efi::is_error(((*self.gop).set_mode)(self.gop, n)) }
    }

    /// Copy a `w` x `h` rectangle of `buf` (rows of `stride` pixels) at (sx, sy) to the screen
    /// at (dx, dy).
    #[allow(clippy::too_many_arguments)]
    pub fn blt(
        &self,
        buf: &[u32],
        stride: usize,
        sx: usize,
        sy: usize,
        dx: usize,
        dy: usize,
        w: usize,
        h: usize,
    ) {
        if w == 0 || h == 0 {
            return;
        }
        debug_assert!((sy + h - 1) * stride + sx + w <= buf.len());
        // SAFETY: Blt only reads the rectangle of `buf` given by the source position, the
        // size and the row delta in bytes.
        unsafe {
            ((*self.gop).blt)(
                self.gop,
                buf.as_ptr() as *mut u32,
                efi::BLT_BUFFER_TO_VIDEO,
                sx,
                sy,
                dx,
                dy,
                w,
                h,
                stride * 4,
            );
        }
        // the freeze diagnostics' corner, if this wrote over it
        if dy < 16 && dx < 192 {
            crate::checkpoints::redraw();
        }
    }

    pub fn fill(&self, rgb: u32, x: usize, y: usize, w: usize, h: usize) {
        if w == 0 || h == 0 {
            return;
        }
        let mut px = rgb;
        // SAFETY: a video fill reads one pixel.
        unsafe {
            ((*self.gop).blt)(self.gop, &mut px, efi::BLT_VIDEO_FILL, 0, 0, x, y, w, h, 0);
        }
    }
}

/// The mode to use: one of exactly `want` if there is one, else the smallest that holds it,
/// else the largest; None (keep the current mode) without a wish.
pub fn choose_mode(modes: &[Mode], want: Option<(u32, u32)>) -> Option<u32> {
    let (w, h) = want?;
    let area = |m: &&Mode| m.1 as u64 * m.2 as u64;
    modes
        .iter()
        .find(|m| m.1 == w && m.2 == h)
        .or_else(|| {
            modes
                .iter()
                .filter(|m| m.1 >= w && m.2 >= h)
                .min_by_key(area)
        })
        .or_else(|| modes.iter().max_by_key(area))
        .map(|m| m.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        let m = [
            (0, 800, 600),
            (1, 1024, 768),
            (2, 1280, 1024),
            (3, 1920, 1080),
        ];
        assert_eq!(choose_mode(&m, Some((1024, 768))), Some(1));
        assert_eq!(choose_mode(&m, Some((1100, 800))), Some(2));
        assert_eq!(choose_mode(&m, Some((4000, 3000))), Some(3));
        assert_eq!(choose_mode(&m, None), None);
    }
}
