//! Freeze diagnostics: a four-digit hexadecimal checkpoint code drawn straight into the
//! scanout framebuffer's top-left corner. The digits go up before entering a section that
//! might freeze (a USB transfer, the PS/2 poll, event injection) and change when it comes
//! back, so a frozen screen shows the last section entered. Written with one-pixel fills the
//! moment the code changes - not in the render loop - because a machine that freezes between
//! frames would otherwise show a stale code. Off unless config.toml `[uefi] checkpoints`.
//!
//! Codes: 01xx main loop (xx counts up while healthy), 02xx run_slice entered / 03xx back,
//! 04xx USB sync transfer entered (xx endpoint index) / 05xx returned / 0600 report
//! processing, 07xx PS/2 poll entered / 08xx back, 090x event injection of event x / 0a00
//! done, 0b00 USB open.
#[cfg(target_os = "uefi")]
use crate::efi::{self, GraphicsOutput};
use core::sync::atomic::{AtomicU32, Ordering};

static ON: AtomicU32 = AtomicU32::new(0);
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
#[cfg(target_os = "uefi")]
static mut GOP: *mut GraphicsOutput = core::ptr::null_mut();

/// 3x5 pixel hex digits, bit 2 of each row the leftmost pixel.
const FONT: [[u8; 5]; 16] = [
    [7, 5, 5, 5, 7], // 0
    [2, 6, 2, 2, 7], // 1
    [7, 1, 7, 4, 7], // 2
    [7, 1, 7, 1, 7], // 3
    [5, 5, 7, 1, 1], // 4
    [7, 4, 7, 1, 7], // 5
    [7, 4, 7, 5, 7], // 6
    [7, 1, 1, 1, 1], // 7
    [7, 5, 7, 5, 7], // 8
    [7, 5, 7, 1, 7], // 9
    [7, 5, 7, 5, 5], // a
    [6, 5, 6, 5, 6], // b
    [7, 4, 4, 4, 7], // c
    [6, 5, 5, 5, 6], // d
    [7, 4, 7, 4, 7], // e
    [7, 4, 7, 4, 4], // f
];

/// Install the renderer: the graphics output to draw into. `on` from the config.
#[cfg(target_os = "uefi")]
pub fn install(gop: *mut GraphicsOutput, on: bool) {
    unsafe { GOP = gop };
    ON.store(on as u32, Ordering::Relaxed);
    if on {
        eprintln!("checkpoints: on-screen input diagnostics in the top-left corner");
    }
}

/// One screen pixel (GOP Blt fill); a no-op before install or when off.
#[cfg(target_os = "uefi")]
fn px(x: usize, y: usize, white: bool) {
    let gop = unsafe { GOP };
    if gop.is_null() {
        return;
    }
    let mut v = if white { 0xffffffu32 } else { 0u32 };
    // SAFETY: a video fill reads one pixel.
    unsafe {
        ((*gop).blt)(gop, &mut v, efi::BLT_VIDEO_FILL, 0, 0, x, y, 1, 1, 0);
    }
}

/// Record a checkpoint. Cheap when the code is unchanged.
pub fn cp(code: u16) {
    if ON.load(Ordering::Relaxed) == 0 {
        return;
    }
    if LAST.swap(code as u32, Ordering::Relaxed) == code as u32 {
        return;
    }
    #[cfg(target_os = "uefi")]
    {
        // four digits, each 3x5 doubled to 6x10 with a one-pixel black halo, at (2,2)
        for d in 0..4 {
            let digit = (code >> (12 - d * 4)) & 0xf;
            let glyph = &FONT[digit as usize];
            let x0 = 2 + d as usize * 8;
            for dy in 0..12usize {
                for dx in 0..8usize {
                    let mut white = false;
                    if (1..7).contains(&dx) && (1..11).contains(&dy) {
                        let (col, row) = ((dx - 1) / 2, (dy - 1) / 2);
                        if col < 3 && row < 5 {
                            white = glyph[row] >> (2 - col) & 1 != 0;
                        }
                    }
                    px(x0 + dx, 2 + dy, white);
                }
            }
        }
    }
}

/// The current checkpoint (tests).
pub fn current() -> u32 {
    LAST.load(Ordering::Relaxed)
}
