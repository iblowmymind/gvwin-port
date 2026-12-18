//! GVWin on bare-metal x86-64 PCs: a UEFI application that runs GlobalView full screen,
//! reading its files from the EFI system partition. Build with `scripts/build-uefi.sh`; see
//! docs/baremetal.md.
#![cfg_attr(target_os = "uefi", feature(uefi_std, alloc_error_hook))]
// off UEFI only the pure parts (and the self-test) are used
#![cfg_attr(not(target_os = "uefi"), allow(dead_code))]

mod dialog;
mod font;
mod input;
mod keymap;
mod netprint;
mod netstack;
mod payload;
mod selftest;
mod screen;
mod video;

#[cfg(target_os = "uefi")]
mod app;
mod checkpoints;
#[cfg(target_os = "uefi")]
mod efi;
#[cfg(target_os = "uefi")]
mod log;
#[cfg(target_os = "uefi")]
mod net;
#[cfg(target_os = "uefi")]
mod nethub;
#[cfg(target_os = "uefi")]
mod rng;
#[cfg(target_os = "uefi")]
mod volumes;

#[cfg(target_os = "uefi")]
fn main() {
    app::main()
}

/// std for UEFI refers to `wcslen`, which no library of the target provides.
///
/// # Safety
/// `s` points to a NUL-terminated UTF-16 string.
#[cfg(target_os = "uefi")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcslen(s: *const u16) -> usize {
    let mut n = 0;
    // SAFETY: the caller passes a NUL-terminated UTF-16 string.
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    n
}

/// Off UEFI only the self-test runs (`gvwin-uefi --selftest DIR`), for checking the services
/// against a GVWin directory on the host.
#[cfg(not(target_os = "uefi"))]
fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() == 3 && a[1] == "--selftest" {
        let dir = std::path::Path::new(&a[2]);
        std::process::exit(if selftest::run(dir, &dir.join("SPOOL")) { 0 } else { 1 });
    }
    eprintln!("gvwin-uefi runs on UEFI firmware: build it with scripts/build-uefi.sh (target x86_64-unknown-uefi)");
    std::process::exit(2);
}
