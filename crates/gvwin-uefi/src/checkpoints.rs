//! Freeze diagnostics (config.toml `[uefi] checkpoints = true`), drawn straight into the
//! screen's top-left corner with one-pixel GOP fills, the moment they change:
//!
//! * the main loop's checkpoint (four hex digits): the code goes up before a section that
//!   might freeze and changes when it comes back, so a frozen screen shows the last section
//!   entered;
//! * the USB driver's checkpoint (second group): what the USB timer / Start / Stop is doing
//!   (0c00 idle) - these run at TPL_CALLBACK, preempting the main loop;
//! * a watchdog (a TPL_NOTIFY timer, so it runs even while TPL_CALLBACK code is stuck): it
//!   counts the USB completion callbacks (third group), toggles a small square every quarter
//!   second, and turns a square red when the main loop has not come round for two seconds.
//!
//! Reading a frozen screen: the square still blinking and red - the main loop is stuck (in the
//! section its checkpoint names) but the firmware's timer runs; the square no longer blinking -
//! the processor is stuck with interrupts off or at a high TPL (inside the firmware, or in
//! SMM), or it crashed.
//!
//! Main loop codes: 01xx heartbeat (xx counts up while healthy), 02xx run_slice entered / 03xx
//! back, 0400 USB reports drained / 0500 done, 07xx PS/2 poll entered / 08xx back, 09xx event
//! x handled / 0a00 done, 0b00 USB open / 0b01 done. USB codes: 0c01 Start, 0c02 Stop, 0c03
//! recovery (cancel + clear halt), 0c04 resubmit, 0c05 keyboard lights.
#[cfg(target_os = "uefi")]
use crate::efi::{self, GraphicsOutput};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static ON: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_USB: AtomicU32 = AtomicU32::new(u32::MAX);
/// The main loop's passes (`alive`), and what the watchdog last saw of them.
static HEARTBEAT: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "uefi")]
static mut GOP: *mut GraphicsOutput = core::ptr::null_mut();
#[cfg(target_os = "uefi")]
static WATCHDOG: core::sync::atomic::AtomicPtr<core::ffi::c_void> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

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

/// Install the renderer and the watchdog: the graphics output to draw into. `on` from the
/// config.
#[cfg(target_os = "uefi")]
pub fn install(gop: *mut GraphicsOutput, on: bool) {
    // SAFETY: set once, before anything draws.
    unsafe { GOP = gop };
    ON.store(on, Ordering::Relaxed);
    if on {
        eprintln!("checkpoints: freeze diagnostics in the top-left corner");
        // a quarter of a second
        match efi::periodic_timer(efi::TPL_NOTIFY, watchdog, 2_500_000) {
            Some(t) => WATCHDOG.store(t, Ordering::Release),
            None => eprintln!("checkpoints: no timer for the watchdog"),
        }
    }
}

/// Stop the watchdog (before the program ends: its timer calls into this image).
#[cfg(target_os = "uefi")]
pub fn shutdown() {
    let t = WATCHDOG.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if !t.is_null() {
        efi::close_timer(t);
    }
}

#[cfg(target_os = "uefi")]
unsafe extern "efiapi" fn watchdog(_ev: efi::Event, _ctx: *mut core::ffi::c_void) {
    static TICK: AtomicU32 = AtomicU32::new(0);
    static SEEN: AtomicU32 = AtomicU32::new(0);
    static STILL: AtomicU32 = AtomicU32::new(0);
    let t = TICK.fetch_add(1, Ordering::Relaxed);
    let beat = HEARTBEAT.load(Ordering::Relaxed);
    let still = if SEEN.swap(beat, Ordering::Relaxed) == beat {
        STILL.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        STILL.store(0, Ordering::Relaxed);
        0
    };
    draw_code(122, crate::input::usb::callbacks() as u16);
    // the blinking square, then the stall square (two seconds without a main-loop pass)
    fill(162, 2, 8, 12, if t % 2 == 0 { 0x00c000 } else { 0x000000 });
    fill(174, 2, 8, 12, if still >= 8 { 0xff0000 } else { 0x000000 });
}

/// A rectangle on the screen (GOP Blt fill); a no-op before install.
#[cfg(target_os = "uefi")]
fn fill(x: usize, y: usize, w: usize, h: usize, rgb: u32) {
    // SAFETY: read of a pointer set once in install().
    let gop = unsafe { GOP };
    if gop.is_null() {
        return;
    }
    let mut v = rgb;
    // SAFETY: a video fill reads one pixel.
    unsafe {
        ((*gop).blt)(gop, &mut v, efi::BLT_VIDEO_FILL, 0, 0, x, y, w, h, 0);
    }
}

/// Four digits, each 3x5 doubled to 6x10 with a one-pixel black halo, at (x0, 2).
#[cfg(target_os = "uefi")]
fn draw_code(x0: usize, code: u16) {
    for d in 0..4 {
        let digit = (code >> (12 - d * 4)) & 0xf;
        let glyph = &FONT[digit as usize];
        let x = x0 + d * 8;
        fill(x, 2, 8, 12, 0);
        for row in 0..5 {
            for col in 0..3 {
                if glyph[row] >> (2 - col) & 1 != 0 {
                    fill(x + 1 + col * 2, 3 + row * 2, 2, 2, 0xffffff);
                }
            }
        }
    }
}

fn record(last: &AtomicU32, code: u16, _x: usize) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if last.swap(code as u32, Ordering::Relaxed) == code as u32 {
        return;
    }
    #[cfg(target_os = "uefi")]
    draw_code(_x, code);
}

/// Record a main-loop checkpoint. Cheap when the code is unchanged or diagnostics are off.
pub fn cp(code: u16) {
    record(&LAST, code, 2);
}

/// Record a USB driver checkpoint (TPL_CALLBACK contexts).
pub fn cp_usb(code: u16) {
    record(&LAST_USB, code, 42);
}

/// The main loop came round.
pub fn alive() {
    HEARTBEAT.fetch_add(1, Ordering::Relaxed);
}
