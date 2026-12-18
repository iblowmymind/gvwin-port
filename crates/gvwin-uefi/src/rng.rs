//! std seeds its hash maps from the firmware's RNG protocol, or RDRAND without one, and stops
//! when neither exists (QEMU's default processor with OVMF, older PCs). Then a stand-in RNG
//! protocol is installed for the program's lifetime: the time-stamp counter through
//! xorshift, which is plenty for hash seeds (and is removed before returning to the firmware).
use crate::efi::{self, Guid, Status};
use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C)]
struct Rng {
    get_info: unsafe extern "efiapi" fn(*mut Rng, *mut usize, *mut Guid) -> Status,
    get_rng: unsafe extern "efiapi" fn(*mut Rng, *const Guid, usize, *mut u8) -> Status,
}

static STATE: AtomicU64 = AtomicU64::new(0);

fn next() -> u64 {
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        // SAFETY: RDTSC exists on every x86-64 processor.
        x = unsafe { core::arch::x86_64::_rdtsc() } | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    x
}

unsafe extern "efiapi" fn get_info(_this: *mut Rng, size: *mut usize, _list: *mut Guid) -> Status {
    // SAFETY: the caller passes a valid size pointer.
    unsafe { *size = 0 };
    efi::ERR_UNSUPPORTED
}

unsafe extern "efiapi" fn get_rng(
    _this: *mut Rng,
    algorithm: *const Guid,
    len: usize,
    out: *mut u8,
) -> Status {
    if !algorithm.is_null() {
        return efi::ERR_UNSUPPORTED;
    }
    for i in 0..len {
        // SAFETY: the caller passes `len` writable bytes.
        unsafe { *out.add(i) = (next() >> 24) as u8 };
    }
    efi::SUCCESS
}

static mut PROTOCOL: Rng = Rng { get_info, get_rng };
static mut HANDLE: efi::Handle = core::ptr::null_mut();

/// Install the stand-in if there is no RNG protocol. (std would fall back to RDRAND, but it
/// refuses it on AMD processors before family 17h and when its self-test fails, and then
/// panics at the first hash map: the stand-in is installed whether or not there is RDRAND.)
pub fn ensure() {
    if !efi::handles(&efi::RNG_GUID).is_empty() {
        return;
    }
    // SAFETY: a new handle with an interface that lives for the program (a static).
    unsafe {
        let mut h: efi::Handle = core::ptr::null_mut();
        let s = (efi::boot_services().install_protocol_interface)(
            &mut h,
            &efi::RNG_GUID,
            0,
            (&raw mut PROTOCOL).cast::<c_void>(),
        );
        if !efi::is_error(s) {
            HANDLE = h;
        }
    }
}

/// Remove the stand-in again.
pub fn remove() {
    // SAFETY: uninstalls what ensure() installed.
    unsafe {
        if !HANDLE.is_null() {
            (efi::boot_services().uninstall_protocol_interface)(
                HANDLE,
                &efi::RNG_GUID,
                (&raw mut PROTOCOL).cast::<c_void>(),
            );
            HANDLE = core::ptr::null_mut();
        }
    }
}
