//! Freeze diagnostics (config.toml `[uefi] checkpoints = true`), drawn straight into the
//! screen's top-left corner the moment they change. What the timer and the USB driver's
//! callbacks draw is written into the linear frame buffer, never through the graphics
//! driver: they interrupt the program, and a driver that is interrupted in the middle of a
//! Blt and entered again can hang (virtio-gpu's waits for a completion that has already gone
//! by). The console's graphics output is often the firmware's console splitter, which has no
//! frame buffer when there are two outputs or more (a laptop's panel and its HDMI port, two
//! GPUs): the corner is then drawn into the frame buffer of every graphics output that has
//! one. Only without any is it drawn by Blt, from the main loop only.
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
//! x handled / 0a00 done, 0b00 USB open / 0b01 done, 0600 USB management (lights, recovery)
//! entered / 0601 back, 0610 USB devices polled / 0611 back, 0001-0009 the stages of
//! starting up (graphics, screen, volumes, network, agents, the germ, font, input). USB codes:
//! 0c01 Start, 0c02 Stop, 0c03 recovery (cancel + clear halt), 0c04 resubmit, 0c05 keyboard
//! lights.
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
/// Every graphics output in the system (the console's first), for their frame buffers.
#[cfg(target_os = "uefi")]
static mut OUTPUTS: [*mut GraphicsOutput; 8] = [core::ptr::null_mut(); 8];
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
    let mut outs = [core::ptr::null_mut(); 8];
    outs[0] = gop;
    let mut n = 1;
    for h in efi::handles(&efi::GRAPHICS_OUTPUT_GUID) {
        if let Some(p) = efi::protocol::<GraphicsOutput>(h, &efi::GRAPHICS_OUTPUT_GUID) {
            if n < outs.len() && !outs[..n].contains(&p.as_ptr()) {
                outs[n] = p.as_ptr();
                n += 1;
            }
        }
    }
    // SAFETY: set before the watchdog starts; the timer and callbacks only read them.
    unsafe {
        GOP = gop;
        OUTPUTS = outs;
    }
    ON.store(on, Ordering::Relaxed);
    if on && WATCHDOG.load(Ordering::Acquire).is_null() {
        eprintln!("checkpoints: freeze diagnostics in the top-left corner");
        // a quarter of a second
        match efi::periodic_timer(efi::TPL_NOTIFY, watchdog, 2_500_000) {
            Some(t) => WATCHDOG.store(t, Ordering::Release),
            None => eprintln!("checkpoints: no timer for the watchdog"),
        }
    }
}

/// The graphics outputs in the log (after the mode is set): which have a frame buffer.
#[cfg(target_os = "uefi")]
pub fn describe() {
    // SAFETY: read of the pointers set in install(); the mode structures are the drivers'.
    let outs = unsafe { OUTPUTS };
    for (i, &g) in outs.iter().enumerate().filter(|(_, g)| !g.is_null()) {
        unsafe {
            let m = (*g).mode;
            if m.is_null() || (*m).info.is_null() {
                continue;
            }
            let info = *(*m).info;
            eprintln!(
                "gop {i}{}: {}x{} format {} frame buffer {:#x} ({} bytes, {} pixels a line)",
                if i == 0 { " (console)" } else { "" },
                info.horizontal_resolution,
                info.vertical_resolution,
                info.pixel_format,
                (*m).frame_buffer_base,
                (*m).frame_buffer_size,
                info.pixels_per_scan_line
            );
        }
    }
}

/// Draw everything again (after the main loop wrote over the corner).
pub fn redraw() {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(target_os = "uefi")]
    {
        let main = LAST.load(Ordering::Relaxed);
        if main != u32::MAX {
            draw_code(2, main as u16, false);
        }
        let usb = LAST_USB.load(Ordering::Relaxed);
        if usb != u32::MAX {
            draw_code(42, usb as u16, false);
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
    draw_code(122, crate::input::usb::callbacks() as u16, true);
    // the blinking square, then the stall square (two seconds without a main-loop pass)
    fill(162, 2, 8, 12, if t % 2 == 0 { 0x00c000 } else { 0x000000 }, true);
    fill(174, 2, 8, 12, if still >= 8 { 0xff0000 } else { 0x000000 }, true);
}

/// A rectangle on the screen; a no-op before install. Into the frame buffer when there is
/// one; else by a GOP Blt fill, from the main loop only (`interrupting`: called from a timer
/// or a driver callback, which may have interrupted the graphics driver).
#[cfg(target_os = "uefi")]
fn fill(x: usize, y: usize, w: usize, h: usize, rgb: u32, interrupting: bool) {
    // SAFETY: reads of pointers set once in install().
    let (gop, outs) = unsafe { (GOP, OUTPUTS) };
    if gop.is_null() {
        return;
    }
    let mut drawn = false;
    let mut seen: [usize; 8] = [0; 8];
    for (i, &g) in outs.iter().enumerate() {
        if g.is_null() {
            continue;
        }
        // SAFETY: the mode structure is the driver's and valid while the protocol is
        // installed; only read here.
        let Some((base, len, stride, px)) = (unsafe { frame_buffer(g, rgb) }) else { continue };
        // the console splitter with one output shares that output's frame buffer
        if seen[..i].contains(&(base as usize)) {
            continue;
        }
        seen[i] = base as usize;
        for row in y..y + h {
            for col in x..x + w {
                let at = row * stride + col;
                if at < len {
                    // SAFETY: within the frame buffer the mode describes.
                    unsafe { base.add(at).write_volatile(px) };
                }
            }
        }
        drawn = true;
    }
    if !drawn && !interrupting {
        let mut v = rgb;
        // SAFETY: a video fill reads one pixel.
        unsafe {
            ((*gop).blt)(gop, &mut v, efi::BLT_VIDEO_FILL, 0, 0, x, y, w, h, 0);
        }
    }
}

/// An output's frame buffer: (base, length in pixels, pixels a line, `rgb` in its format).
#[cfg(target_os = "uefi")]
unsafe fn frame_buffer(gop: *mut GraphicsOutput, rgb: u32) -> Option<(*mut u32, usize, usize, u32)> {
    let m = (*gop).mode;
    if m.is_null() || (*m).info.is_null() || (*m).frame_buffer_base == 0 {
        return None;
    }
    let i = *(*m).info;
    let px = match i.pixel_format {
        efi::PIXEL_BGRX => rgb,
        efi::PIXEL_RGBX => (rgb & 0xff) << 16 | (rgb & 0xff00) | (rgb >> 16 & 0xff),
        efi::PIXEL_BITMASK => {
            let b = i.pixel_information;
            let put = |v: u32, mask: u32| if mask == 0 { 0 } else { (v * (mask >> mask.trailing_zeros()) / 255) << mask.trailing_zeros() & mask };
            put(rgb >> 16 & 0xff, b.red) | put(rgb >> 8 & 0xff, b.green) | put(rgb & 0xff, b.blue)
        }
        _ => return None,
    };
    Some(((*m).frame_buffer_base as usize as *mut u32, (*m).frame_buffer_size / 4, i.pixels_per_scan_line as usize, px))
}

/// Four digits, each 3x5 doubled to 6x10 with a one-pixel black halo, at (x0, 2).
#[cfg(target_os = "uefi")]
fn draw_code(x0: usize, code: u16, interrupting: bool) {
    for d in 0..4 {
        let digit = (code >> (12 - d * 4)) & 0xf;
        let glyph = &FONT[digit as usize];
        let x = x0 + d * 8;
        fill(x, 2, 8, 12, 0, interrupting);
        for row in 0..5 {
            for col in 0..3 {
                if glyph[row] >> (2 - col) & 1 != 0 {
                    fill(x + 1 + col * 2, 3 + row * 2, 2, 2, 0xffffff, interrupting);
                }
            }
        }
    }
}

fn record(last: &AtomicU32, code: u16, _x: usize, _interrupting: bool) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if last.swap(code as u32, Ordering::Relaxed) == code as u32 {
        return;
    }
    #[cfg(target_os = "uefi")]
    draw_code(_x, code, _interrupting);
}

/// Record a main-loop checkpoint. Cheap when the code is unchanged or diagnostics are off.
pub fn cp(code: u16) {
    record(&LAST, code, 2, false);
}

/// Record a USB driver checkpoint (TPL_CALLBACK contexts).
pub fn cp_usb(code: u16) {
    record(&LAST_USB, code, 42, true);
}

/// The main loop came round.
pub fn alive() {
    HEARTBEAT.fetch_add(1, Ordering::Relaxed);
}
