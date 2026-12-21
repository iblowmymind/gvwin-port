//! USB keyboards and mice in HID boot protocol.
//!
//! How, and why this way (earlier versions froze some firmware, Insyde laptops among them):
//!
//! * The program is a UEFI *driver* for HID boot-protocol interfaces while it runs: it installs
//!   an EFI_DRIVER_BINDING_PROTOCOL on its image handle and binds it in place of the firmware's
//!   keyboard / mouse drivers. It then holds each interface's USB I/O protocol BY_DRIVER, so
//!   no firmware driver can bind it again behind its back (a hot-plug rescan, a console
//!   reconnect) and start a second transfer on the same endpoint, and the firmware tells it
//!   through Stop() before a device goes away. Devices plugged in while GVWin runs are taken
//!   as well (the driver's version outranks the firmware's).
//! * Control transfers are made at TPL_CALLBACK, never from inside a timer notification: in
//!   Start() and Stop(), and for the error recovery and the keyboard lights from the main
//!   loop's poll with the TPL raised to TPL_CALLBACK (so the USB bus driver's hot-plug work,
//!   Stop among it, cannot run in the middle of one). An HP laptop's Insyde firmware hangs
//!   for good, spinning, when a control transfer is made from a TPL_CALLBACK timer
//!   notification (the first keyboard-lights request did it).
//! * Reports arrive through persistent asynchronous interrupt transfers, as the firmware's
//!   keyboard driver reads keyboards. The completion callback runs in the host controller
//!   driver's timer and only copies the report into a lock-free ring, calling no firmware
//!   service (not even RaiseTPL: some firmwares call it with interrupts off); the main loop
//!   drains the ring.
//! * Or the devices are polled (`UsbMode::Poll`, what "auto" picks on Insyde firmware): the
//!   main loop reads every device by synchronous interrupt transfers, at TPL_CALLBACK like the
//!   rest, on the schedule of `polling` (a blocking read of an idle device costs its whole
//!   polling interval). Insyde runs asynchronous transfers in SMM and calls their callbacks
//!   from there; a callback outside the firmware's own drivers freezes the machine (see
//!   `auto_mode`). Keyboards are not read by HID GET_REPORT, cheap as it would be: plenty of
//!   keyboards answer it with a stall or with an empty report whatever is held down. Polled
//!   devices are asked to repeat their reports every few milliseconds (SET_IDLE), so that a
//!   read finds one ready instead of waiting for the end of its time; and a report that
//!   arrives just as a read gives up is taken from the buffer (see `poll_devices`).
//! * A failed transfer is recovered as edk2's USB keyboard driver does it: cancelled, the
//!   endpoint's halt cleared, resubmitted a second later; after a few attempts the device is
//!   left alone instead of being retried for ever.
//! * Everything the firmware can call back into (the callback, the driver binding, the timer)
//!   lives in statics and is torn down by `shutdown`, which needs no Rust state, so the panic
//!   and out-of-memory paths run it before the image is unloaded. (A firmware calling into an
//!   unloaded image hangs the machine on the next key press.)
use super::decode::{HidKeyboard, HidMouse};
use super::polling::{self, Note, Outcome, Schedule, USB_ERR_STALL};
use super::smi;
use super::Event;
use crate::efi::{
    self, DriverBinding, Handle, Status, UsbDeviceRequest, UsbEndpointDescriptor,
    UsbInterfaceDescriptor, UsbIo,
};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU8, AtomicUsize, Ordering};

/// Devices driven at once.
const MAX: usize = polling::MAX;
/// Reports buffered between main-loop passes.
const RING: usize = 256;
/// The largest transfer (the endpoint's packet size, as the firmware's drivers use, up to this).
const REPORT: usize = 64;
/// Recovery attempts per device before it is left alone.
const MAX_RECOVERIES: u32 = 5;
/// The wait before a failed transfer is resubmitted, in the management's 20 ms ticks.
const RECOVERY_TICKS: u32 = 50;
/// How often to look for boot-protocol interfaces no driver was connected to.
const RESCAN: std::time::Duration = std::time::Duration::from_secs(1);
/// The driver binding's version: above any firmware driver's, for devices plugged in later.
const VERSION: u32 = 0xffff_fff0;

// slot states
const FREE: u8 = 0;
const STARTING: u8 = 1;
const ACTIVE: u8 = 2;
/// stopped by the firmware or by `shutdown`; the main loop releases its keys and frees it
const GONE: u8 = 3;

/// One driven interface. Written by Start / Stop / the timer (serialised by TPL_CALLBACK); the
/// callback sets `failed`, the main loop reads and moves GONE to FREE.
struct Slot {
    state: AtomicU8,
    /// counts the slot's uses, so that reports of an earlier device are not mixed in
    generation: AtomicU32,
    handle: AtomicPtr<c_void>,
    io: AtomicPtr<UsbIo>,
    endpoint: AtomicU8,
    interface: AtomicU8,
    interval: AtomicU8,
    len: AtomicU8,
    keyboard: AtomicBool,
    /// the asynchronous transfer is submitted
    running: AtomicBool,
    /// the transfer failed (the USB status, with bit 31 set so that 0 means none)
    failed: AtomicU32,
    /// the tick at which to resubmit after a failure
    retry_at: AtomicU32,
    /// recoveries so far; above MAX_RECOVERIES the device is given up
    recoveries: AtomicU32,
    /// the last failure's USB status (for the log)
    last_error: AtomicU32,
    /// the lights applied (0x80 = none yet)
    leds: AtomicU8,
    /// reports received (for the log and the checkpoints display)
    reports: AtomicU32,
    /// the device took the idle rate asked of it (polling)
    repeats: AtomicBool,
    /// the lights request failed: the firmware's status (its low bits) and the USB status,
    /// with bit 31 set (for the log)
    leds_error: AtomicU32,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            state: AtomicU8::new(FREE),
            generation: AtomicU32::new(0),
            handle: AtomicPtr::new(null_mut()),
            io: AtomicPtr::new(null_mut()),
            endpoint: AtomicU8::new(0),
            interface: AtomicU8::new(0),
            interval: AtomicU8::new(0),
            len: AtomicU8::new(0),
            keyboard: AtomicBool::new(false),
            running: AtomicBool::new(false),
            failed: AtomicU32::new(0),
            retry_at: AtomicU32::new(0),
            recoveries: AtomicU32::new(0),
            last_error: AtomicU32::new(0),
            leds: AtomicU8::new(0x80),
            reports: AtomicU32::new(0),
            leds_error: AtomicU32::new(0),
            repeats: AtomicBool::new(false),
        }
    }
}

static SLOTS: [Slot; MAX] = [const { Slot::new() }; MAX];

/// Reports from the callbacks to the main loop: (slot, generation, length, bytes). The
/// callback calls no firmware service at all (not even RaiseTPL; it may run with
/// interrupts off): a producer claims an entry by compare-and-swap on `head`, fills it and
/// marks it `ready`; the main loop, the only consumer, takes ready entries at `tail`.
struct Ring {
    entries: [UnsafeCell<(u8, u32, u8, [u8; REPORT])>; RING],
    ready: [AtomicBool; RING],
    head: AtomicUsize,
    tail: AtomicUsize,
}

// SAFETY: an entry belongs to the producer that claimed it until `ready`, then to the consumer
// until it moves `tail` on.
unsafe impl Sync for Ring {}

static REPORTS: Ring = Ring {
    entries: [const { UnsafeCell::new((0, 0, 0, [0; REPORT])) }; RING],
    ready: [const { AtomicBool::new(false) }; RING],
    head: AtomicUsize::new(0),
    tail: AtomicUsize::new(0),
};

/// Reports dropped because the ring was full.
static OVERFLOWS: AtomicU32 = AtomicU32::new(0);
/// Callbacks seen (any status), for the checkpoints display.
static CALLBACKS: AtomicU32 = AtomicU32::new(0);

/// The driver accepts devices (between `open` and `shutdown`).
static ACCEPT: AtomicBool = AtomicBool::new(false);
/// The driver binding is installed on the image handle.
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Reports are read by polling from the main loop, not by interrupt transfers.
static POLLED: AtomicBool = AtomicBool::new(false);
/// The idle rate asked of polled devices, in the HID request's units of 4 ms (0: none).
static IDLE_RATE: AtomicU8 = AtomicU8::new(0);
/// The idle rate for polled devices: a report every 8 ms, changed or not (see `polling`).
const POLLED_IDLE_RATE: u8 = 2;
static TICKS: AtomicU32 = AtomicU32::new(0);
/// The keyboard lights the main loop wants (bit 7: set at all).
static LEDS: AtomicU8 = AtomicU8::new(0);
/// Handles taken from the firmware (to give back), at most MAX.
static TAKEN: [AtomicPtr<c_void>; MAX] = [const { AtomicPtr::new(null_mut()) }; MAX];
/// `shutdown` has run (or is running).
static SHUT: AtomicBool = AtomicBool::new(false);

static mut BINDING: DriverBinding = DriverBinding {
    supported,
    start,
    stop,
    version: VERSION,
    image_handle: null_mut(),
    driver_binding_handle: null_mut(),
};

fn binding() -> *mut DriverBinding {
    &raw mut BINDING
}

/// Reports the host controller driver hands over (async mode). Only copies, and calls no
/// firmware service.
unsafe extern "efiapi" fn on_report(data: *mut c_void, len: usize, ctx: *mut c_void, status: u32) -> Status {
    CALLBACKS.fetch_add(1, Ordering::Relaxed);
    let index = (ctx as usize).wrapping_sub(1);
    let Some(slot) = SLOTS.get(index) else {
        return efi::SUCCESS;
    };
    if status != 0 {
        slot.failed.store(status | 1 << 31, Ordering::Release);
        return efi::SUCCESS;
    }
    if data.is_null() || len == 0 {
        return efi::SUCCESS;
    }
    let generation = slot.generation.load(Ordering::Acquire);
    slot.reports.fetch_add(1, Ordering::Relaxed);
    let n = len.min(REPORT);
    push_report(index, generation, data as *const u8, n);
    efi::SUCCESS
}

/// A report into the ring (from the callback, or from polling).
fn push_report(index: usize, generation: u32, data: *const u8, n: usize) {
    // claim an entry
    let head = loop {
        let h = REPORTS.head.load(Ordering::Acquire);
        if h.wrapping_sub(REPORTS.tail.load(Ordering::Acquire)) >= RING || REPORTS.ready[h % RING].load(Ordering::Acquire) {
            OVERFLOWS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if REPORTS.head.compare_exchange(h, h.wrapping_add(1), Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            break h;
        }
    };
    // SAFETY: entry `head` was claimed above and is this producer's until marked ready; data
    // has len bytes.
    unsafe {
        let e = &mut *REPORTS.entries[head % RING].get();
        e.0 = index as u8;
        e.1 = generation;
        e.2 = n as u8;
        e.3[..n].copy_from_slice(core::slice::from_raw_parts(data, n));
    }
    REPORTS.ready[head % RING].store(true, Ordering::Release);
}

fn control(io: *mut UsbIo, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> bool {
    !efi::is_error(control_status(io, request_type, request, value, index, data).0)
}

/// A control transfer: the firmware's status and the USB status.
fn control_status(io: *mut UsbIo, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> (Status, u32) {
    let mut req = UsbDeviceRequest {
        request_type,
        request,
        value,
        index,
        length: data.len() as u16,
    };
    let (dir, ptr) = if data.is_empty() {
        (efi::USB_NO_DATA, null_mut())
    } else if request_type & 0x80 != 0 {
        (efi::USB_DATA_IN, data.as_mut_ptr().cast())
    } else {
        (efi::USB_DATA_OUT, data.as_mut_ptr().cast())
    };
    let mut status = 0u32;
    // SAFETY: a request to our own interface or endpoint; data outlives the synchronous call.
    let s = unsafe { ((*io).control_transfer)(io, &mut req, dir, 100, ptr, data.len(), &mut status) };
    (s, status)
}

/// SET_PROTOCOL (boot) and SET_IDLE, as the firmware's drivers do; a device that refuses
/// either still works. `rate` is the idle rate in units of 4 ms: 0, reports on change only,
/// for devices read by asynchronous transfers; polled devices are asked to repeat their report
/// at a short interval instead (it keeps their reads from running into the end of the wait).
/// Returns whether the device took a rate other than 0; one that refuses is set to 0.
fn set_up(io: *mut UsbIo, iface: u8, rate: u8) -> bool {
    control(io, 0x21, 0x0b, 0, iface as u16, &mut []);
    let repeats = rate != 0 && control(io, 0x21, 0x0a, (rate as u16) << 8, iface as u16, &mut []);
    if !repeats {
        control(io, 0x21, 0x0a, 0, iface as u16, &mut []);
    }
    repeats
}

/// A HID boot keyboard (true) or mouse (false) interface: (keyboard, interface, endpoint,
/// max packet, interval).
fn describe(io: *mut UsbIo) -> Option<(bool, u8, u8, u16, u8)> {
    let mut ifd = UsbInterfaceDescriptor::default();
    // SAFETY: UsbIo calls with valid out pointers.
    if efi::is_error(unsafe { ((*io).get_interface_descriptor)(io, &mut ifd) }) {
        return None;
    }
    if ifd.interface_class != 3 || ifd.interface_sub_class != 1 || !matches!(ifd.interface_protocol, 1 | 2) {
        return None;
    }
    for i in 0..ifd.num_endpoints {
        let mut ed = UsbEndpointDescriptor::default();
        // SAFETY: as above.
        if efi::is_error(unsafe { ((*io).get_endpoint_descriptor)(io, i, &mut ed) }) {
            continue;
        }
        if ed.attributes & 3 == 3 && ed.endpoint_address & 0x80 != 0 {
            let max_packet = ed.max_packet_size;
            return Some((ifd.interface_protocol == 1, ifd.interface_number, ed.endpoint_address, max_packet, ed.interval));
        }
    }
    None
}

/// Submit (true) or cancel (false) a slot's interrupt transfer.
fn transfer(index: usize, on: bool) -> bool {
    let s = &SLOTS[index];
    let io = s.io.load(Ordering::Relaxed);
    if io.is_null() {
        return false;
    }
    let ep = s.endpoint.load(Ordering::Relaxed);
    // SAFETY: the slot's own interface (held BY_DRIVER); the callback is a static function and
    // every transfer is cancelled before the program ends.
    let r = unsafe {
        if on {
            ((*io).async_interrupt_transfer)(
                io,
                ep,
                true,
                s.interval.load(Ordering::Relaxed).max(1) as usize,
                s.len.load(Ordering::Relaxed) as usize,
                Some(on_report),
                // index + 1: a null context is avoided (some drivers may take it for none)
                (index + 1) as *mut c_void,
            )
        } else {
            ((*io).async_interrupt_transfer)(io, ep, false, 0, 0, None, null_mut())
        }
    };
    s.running.store(on && !efi::is_error(r), Ordering::Release);
    !efi::is_error(r)
}

fn image() -> Handle {
    efi::image_handle()
}

unsafe extern "efiapi" fn supported(_this: *mut DriverBinding, controller: Handle, _rest: *mut c_void) -> Status {
    let r = supported_inner(controller);
    r
}

fn supported_inner(controller: Handle) -> Status {
    if !ACCEPT.load(Ordering::Acquire) || SHUT.load(Ordering::Acquire) {
        return efi::ERR_UNSUPPORTED;
    }
    let bs = efi::boot_services();
    let mut io: *mut c_void = null_mut();
    // SAFETY: the driver-binding convention: open BY_DRIVER to test, close again.
    unsafe {
        let s = (bs.open_protocol)(controller, &efi::USB_IO_GUID, &mut io, image(), controller, efi::OPEN_PROTOCOL_BY_DRIVER);
        if efi::is_error(s) {
            return s;
        }
        let ok = describe(io.cast()).is_some();
        (bs.close_protocol)(controller, &efi::USB_IO_GUID, image(), controller);
        if ok {
            efi::SUCCESS
        } else {
            efi::ERR_UNSUPPORTED
        }
    }
}

unsafe extern "efiapi" fn start(_this: *mut DriverBinding, controller: Handle, _rest: *mut c_void) -> Status {
    efi::at_tpl(efi::TPL_CALLBACK, || start_device(controller))
}

fn start_device(controller: Handle) -> Status {
    crate::checkpoints::cp_usb(0x0c01);
    let r = start_inner(controller);
    crate::checkpoints::cp_usb(0x0c00);
    r
}

fn start_inner(controller: Handle) -> Status {
    if !ACCEPT.load(Ordering::Acquire) || SHUT.load(Ordering::Acquire) {
        return efi::ERR_UNSUPPORTED;
    }
    let bs = efi::boot_services();
    let mut io: *mut c_void = null_mut();
    // SAFETY: held BY_DRIVER until Stop.
    let s = unsafe { (bs.open_protocol)(controller, &efi::USB_IO_GUID, &mut io, image(), controller, efi::OPEN_PROTOCOL_BY_DRIVER) };
    if efi::is_error(s) {
        return s;
    }
    let io: *mut UsbIo = io.cast();
    let close = || unsafe {
        // SAFETY: closes what was opened above.
        (bs.close_protocol)(controller, &efi::USB_IO_GUID, image(), controller);
    };
    let Some((keyboard, iface, ep, max_packet, interval)) = describe(io) else {
        close();
        return efi::ERR_UNSUPPORTED;
    };
    let Some(index) = SLOTS
        .iter()
        .position(|s| s.state.compare_exchange(FREE, STARTING, Ordering::AcqRel, Ordering::Relaxed).is_ok())
    else {
        close();
        return efi::DEVICE_ERROR;
    };
    let s = &SLOTS[index];
    s.generation.fetch_add(1, Ordering::AcqRel);
    s.handle.store(controller, Ordering::Relaxed);
    s.io.store(io, Ordering::Relaxed);
    s.endpoint.store(ep, Ordering::Relaxed);
    s.interface.store(iface, Ordering::Relaxed);
    s.interval.store(interval, Ordering::Relaxed);
    s.len.store((max_packet as usize).clamp(3, REPORT) as u8, Ordering::Relaxed);
    s.keyboard.store(keyboard, Ordering::Relaxed);
    s.failed.store(0, Ordering::Relaxed);
    s.recoveries.store(0, Ordering::Relaxed);
    s.last_error.store(0, Ordering::Relaxed);
    s.leds.store(0x80, Ordering::Relaxed);
    s.reports.store(0, Ordering::Relaxed);
    s.repeats.store(false, Ordering::Relaxed);
    // polled devices are set up by the main loop before it first reads them (`set_up`): Start
    // may be running inside the firmware's hot-plug timer, where this driver makes no
    // transfers of its own
    if !POLLED.load(Ordering::Acquire) {
        set_up(io, iface, 0);
    }
    // polled devices get no interrupt transfer: the main loop reads them
    if !POLLED.load(Ordering::Acquire) && !transfer(index, true) {
        s.io.store(null_mut(), Ordering::Relaxed);
        s.state.store(FREE, Ordering::Release);
        close();
        return efi::DEVICE_ERROR;
    }
    remember(controller);
    s.state.store(ACTIVE, Ordering::Release);
    efi::SUCCESS
}

unsafe extern "efiapi" fn stop(_this: *mut DriverBinding, controller: Handle, _n: usize, _children: *mut Handle) -> Status {
    efi::at_tpl(efi::TPL_CALLBACK, || {
        crate::checkpoints::cp_usb(0x0c02);
        stop_device(controller);
        crate::checkpoints::cp_usb(0x0c00);
    });
    efi::SUCCESS
}

fn stop_device(controller: Handle) {
    for (i, s) in SLOTS.iter().enumerate() {
        if s.handle.load(Ordering::Relaxed) != controller || !matches!(s.state.load(Ordering::Acquire), STARTING | ACTIVE) {
            continue;
        }
        if s.running.load(Ordering::Acquire) {
            transfer(i, false);
        }
        s.io.store(null_mut(), Ordering::Relaxed);
        // SAFETY: closes the BY_DRIVER open of Start.
        unsafe {
            (efi::boot_services().close_protocol)(controller, &efi::USB_IO_GUID, image(), controller);
        }
        s.state.store(GONE, Ordering::Release);
    }
}

fn remember(h: Handle) {
    if TAKEN.iter().any(|t| t.load(Ordering::Relaxed) == h) {
        return;
    }
    for t in &TAKEN {
        if t.compare_exchange(null_mut(), h, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return;
        }
    }
}

/// Recovery of failed transfers and the keyboard lights, `now` in 20 ms ticks. Runs at
/// TPL_CALLBACK, called from the main loop (as Start and Stop are called): the USB bus
/// driver's own work (hot-plug, Stop) cannot run in the middle of it, and it is never
/// inside a timer notification.
fn manage(now: u32) {
    if SHUT.load(Ordering::Acquire) {
        return;
    }
    let want = LEDS.load(Ordering::Acquire);
    for (i, s) in SLOTS.iter().enumerate() {
        if s.state.load(Ordering::Acquire) != ACTIVE {
            continue;
        }
        let failed = s.failed.swap(0, Ordering::AcqRel);
        if failed != 0 && s.running.load(Ordering::Acquire) {
            // as edk2's keyboard driver: cancel, clear the endpoint's halt, resubmit later
            crate::checkpoints::cp_usb(0x0c03);
            s.last_error.store(failed & !(1 << 31), Ordering::Relaxed);
            transfer(i, false);
            let io = s.io.load(Ordering::Relaxed);
            // CLEAR_FEATURE(ENDPOINT_HALT) on the endpoint
            control(io, 0x02, 0x01, 0, s.endpoint.load(Ordering::Relaxed) as u16, &mut []);
            s.recoveries.fetch_add(1, Ordering::AcqRel);
            s.retry_at.store(now.wrapping_add(RECOVERY_TICKS), Ordering::Relaxed);
            crate::checkpoints::cp_usb(0x0c00);
            continue;
        }
        if !s.running.load(Ordering::Acquire)
            && !POLLED.load(Ordering::Acquire)
            && s.recoveries.load(Ordering::Acquire) <= MAX_RECOVERIES
            && now.wrapping_sub(s.retry_at.load(Ordering::Relaxed)) < u32::MAX / 2
        {
            crate::checkpoints::cp_usb(0x0c04);
            if !transfer(i, true) {
                s.recoveries.fetch_add(1, Ordering::AcqRel);
                s.retry_at.store(now.wrapping_add(RECOVERY_TICKS), Ordering::Relaxed);
            }
            crate::checkpoints::cp_usb(0x0c00);
        }
        if want & 0x80 != 0 && s.keyboard.load(Ordering::Relaxed) && s.leds.load(Ordering::Relaxed) != want {
            // set first: a keyboard that refuses the request is not asked again until it changes
            s.leds.store(want, Ordering::Relaxed);
            crate::checkpoints::cp_usb(0x0c05);
            // SET_REPORT, output report 0: Num, Caps, Scroll Lock
            let io = s.io.load(Ordering::Relaxed);
            // (the request of edk2's keyboard driver, byte for byte)
            let (r, status) = control_status(io, 0x21, 0x09, 0x0200, s.interface.load(Ordering::Relaxed) as u16, &mut [want & 7]);
            if efi::is_error(r) {
                s.leds_error.store(1 << 31 | (r as u32 & 0xff) << 16 | (status & 0xffff), Ordering::Release);
            }
            crate::checkpoints::cp_usb(0x0c00);
        }
    }
}

/// Cancel every transfer, remove the driver and the timer, and give the devices back to the
/// firmware's drivers. Touches only statics (no allocation either), so it is safe from the
/// panic hook and the out-of-memory hook; runs once.
pub fn shutdown() {
    if SHUT.swap(true, Ordering::AcqRel) {
        return;
    }
    ACCEPT.store(false, Ordering::Release);
    // devices that were asked to repeat their reports: back to reporting on change, as the
    // firmware's drivers expect them (here, not in Stop, which the firmware also calls for a
    // device that has been pulled)
    quiet_transfer(|| {
        for s in &SLOTS {
            let io = s.io.load(Ordering::Relaxed);
            if s.state.load(Ordering::Acquire) == ACTIVE && !io.is_null() && s.repeats.swap(false, Ordering::AcqRel) {
                control(io, 0x21, 0x0a, 0, s.interface.load(Ordering::Relaxed) as u16, &mut []);
            }
        }
    });
    // the controller's SMIs as the firmware had them
    smi::close();
    // the devices to Stop (it cancels the transfers); then whatever is still running, by hand
    for s in &SLOTS {
        if matches!(s.state.load(Ordering::Acquire), STARTING | ACTIVE) {
            let h = s.handle.load(Ordering::Relaxed);
            // SAFETY: disconnects this image's driver from a handle it manages.
            unsafe { (efi::boot_services().disconnect_controller)(h, image(), null_mut()) };
        }
    }
    efi::at_tpl(efi::TPL_CALLBACK, || {
        for s in &SLOTS {
            let h = s.handle.load(Ordering::Relaxed);
            if matches!(s.state.load(Ordering::Acquire), STARTING | ACTIVE) {
                stop_device(h);
            }
        }
    });
    if INSTALLED.swap(false, Ordering::AcqRel) {
        // SAFETY: removes what open() installed.
        unsafe { (efi::boot_services().uninstall_protocol_interface)(image(), &efi::DRIVER_BINDING_GUID, binding().cast()) };
    }
    for t in &TAKEN {
        let h = t.swap(null_mut(), Ordering::AcqRel);
        if !h.is_null() {
            efi::reconnect(h);
        }
    }
}

/// How USB input is used (config.toml `uefi.usb`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbMode {
    /// drive keyboards and mice directly, reports by asynchronous interrupt transfers
    Async,
    /// drive them directly, polled from the main loop (firmwares that run asynchronous
    /// transfers' callbacks in SMM, Insyde's: a callback outside the firmware freezes them)
    Poll,
    /// polled, the devices left to report on change only (not asked to repeat their reports)
    PollOnChange,
    /// leave them to the firmware (diagnostic)
    Off,
}

enum Kind {
    Keyboard(HidKeyboard),
    Mouse(HidMouse),
}

/// The main loop's side of a slot.
struct Decoder {
    generation: u32,
    kind: Kind,
    /// what was last logged: reports seen, recoveries
    logged_reports: bool,
    logged_recoveries: u32,
    logged_leds: bool,
}

pub struct Usb {
    decoders: Vec<Option<Decoder>>,
    keyboards: bool,
    mice: bool,
    overflows: u32,
    /// boot-protocol interfaces already offered to the driver, and when the next look is due
    offered: Vec<Handle>,
    rescan: Option<mesa::clock::Instant>,
    /// when the management last ran (it counts 20 ms ticks)
    managed: Option<mesa::clock::Instant>,
    /// polling: who is read when, and the statistics for the log
    schedule: Schedule,
    /// each slot's generation as the schedule knows it (0: not in it)
    scheduled: [u32; MAX],
    /// the clock's origin for the schedule's times
    epoch: mesa::clock::Instant,
    /// failures logged in detail so far (the summaries count the rest)
    error_lines: u32,
    /// GVWIN_USBTRACE (UEFI shell variable): every poll's result in the log
    trace: bool,
    /// timeouts that left the buffer as it was, and reports found in it after a timeout
    untouched: u32,
    late: u32,
    /// where reports are read to: a page of its own, below 4 GB
    buffer: Option<core::ptr::NonNull<u8>>,
    /// polls that took `STALL_US` or longer
    stalls: u32,
    /// the processor's count of SMIs at the last statistics, and those since during polls
    smis: Option<u32>,
    smis_in_polls: u32,
}

/// What the buffer of a polled transfer is filled with beforehand, and how many timeouts must
/// have left it alone before bytes in it after a timeout are taken for a report.
const UNTOUCHED: u8 = 0xa5;
const UNTOUCHED_TIMEOUTS: u32 = 20;
/// A poll that takes this long (microseconds) is stuck in the firmware: it waits for a
/// report 34 ms at most.
const STALL_US: u64 = 500_000;
/// After so many, switching off the controller's SMI is not what helps.
const STALLS_GIVE_UP: u32 = 3;

/// A buffer the firmware hands to the controller as it is. (It copies through one of its own
/// when the address is not a multiple of 4, and then writes the copy back even when nothing
/// has arrived.)
#[repr(C, align(64))]
struct Aligned([u8; REPORT]);

/// A transfer made from the main loop: at TPL_CALLBACK, the controller's SMIs off (see `smi`).
fn quiet_transfer<T>(f: impl FnOnce() -> T) -> T {
    efi::at_tpl(efi::TPL_CALLBACK, || smi::quiet(f))
}

/// Failures logged one by one before only the summaries mention them.
const ERROR_LINES: u32 = 40;

impl Usb {
    pub fn empty() -> Usb {
        Usb {
            decoders: (0..MAX).map(|_| None).collect(),
            keyboards: false,
            mice: false,
            overflows: 0,
            offered: Vec::new(),
            rescan: None,
            managed: None,
            schedule: Schedule::new(),
            scheduled: [0; MAX],
            epoch: mesa::clock::Instant::now(),
            error_lines: 0,
            trace: std::env::var("GVWIN_USBTRACE").is_ok(),
            untouched: 0,
            late: 0,
            buffer: None,
            stalls: 0,
            smis: None,
            smis_in_polls: 0,
        }
    }

    /// Take every boot-protocol keyboard and mouse from the firmware.
    pub fn open(mode: UsbMode) -> Usb {
        let mut usb = Usb::empty();
        if mode == UsbMode::Off {
            eprintln!("usb: input devices left to the firmware");
            return usb;
        }
        crate::checkpoints::cp(0x0b00);
        let polled = mode != UsbMode::Async;
        POLLED.store(polled, Ordering::Release);
        IDLE_RATE.store(if mode == UsbMode::Poll { POLLED_IDLE_RATE } else { 0 }, Ordering::Release);
        if polled {
            // GVWIN_USBSMI=keep (UEFI shell variable): the controller's SMIs are left on (for
            // testing)
            smi::open(std::env::var("GVWIN_USBSMI").as_deref() != Ok("keep"));
            usb.buffer = efi::dma_page();
            if usb.buffer.is_none() {
                eprintln!("usb: no memory below 4 GB for the reports");
            }
            usb.smis = smi::count();
        }
        eprintln!(
            "usb: reports {}",
            match mode {
                UsbMode::Poll => "polled from the main loop",
                UsbMode::PollOnChange => "polled from the main loop, the devices reporting on change only",
                _ => "by asynchronous interrupt transfers",
            }
        );
        // SAFETY: the binding is a static with this image's handle.
        unsafe {
            let b = binding();
            (*b).image_handle = image();
            (*b).driver_binding_handle = image();
            let mut h = image();
            let s = (efi::boot_services().install_protocol_interface)(&mut h, &efi::DRIVER_BINDING_GUID, 0, b.cast());
            if efi::is_error(s) {
                eprintln!("usb: the driver could not be installed ({s:#x}); input devices left to the firmware");
                return usb;
            }
        }
        INSTALLED.store(true, Ordering::Release);
        ACCEPT.store(true, Ordering::Release);
        for h in efi::handles(&efi::USB_IO_GUID) {
            let Some(io) = efi::protocol::<UsbIo>(h, &efi::USB_IO_GUID) else { continue };
            let Some((keyboard, _, ep, max_packet, interval)) = describe(io.as_ptr()) else { continue };
            let what = if keyboard { "keyboard" } else { "mouse" };
            // the firmware's driver off, this program's on (it is named first, so it is tried
            // first); the gap between the two is a few calls long
            efi::disconnect(h);
            let mut list = [image(), null_mut()];
            // SAFETY: ConnectController with a NULL-terminated driver image list.
            let s = unsafe { (efi::boot_services().connect_controller)(h, list.as_mut_ptr(), null_mut(), false) };
            let ours = SLOTS
                .iter()
                .any(|sl| sl.handle.load(Ordering::Relaxed) == h && sl.state.load(Ordering::Acquire) == ACTIVE);
            if ours {
                eprintln!("usb: {what} on endpoint {ep:#x}, max packet {max_packet}, interval {interval}");
            } else {
                eprintln!("usb: {what} on endpoint {ep:#x} could not be taken ({s:#x}); left to the firmware");
                efi::reconnect(h);
            }
        }
        usb.offered = efi::handles(&efi::USB_IO_GUID);
        usb.rescan = Some(mesa::clock::Instant::now() + RESCAN);
        usb.adopt();
        crate::checkpoints::cp(0x0b01);
        usb
    }

    /// Devices plugged in later: the firmware's USB bus driver connects drivers only to the
    /// classes its platform asked for (OVMF: keyboards), so a mouse plugged in while the
    /// program runs would be left without one. Every boot-protocol interface that has
    /// appeared since the last look is offered to this driver (one that a firmware driver
    /// already holds refuses it: BY_DRIVER, not EXCLUSIVE).
    fn rescan(&mut self) {
        let Some(due) = self.rescan else { return };
        if mesa::clock::Instant::now() < due || SHUT.load(Ordering::Acquire) {
            return;
        }
        self.rescan = Some(mesa::clock::Instant::now() + RESCAN);
        let now = efi::handles(&efi::USB_IO_GUID);
        for &h in &now {
            if self.offered.contains(&h) {
                continue;
            }
            let Some(io) = efi::protocol::<UsbIo>(h, &efi::USB_IO_GUID) else { continue };
            if describe(io.as_ptr()).is_none() {
                continue;
            }
            let mut list = [image(), null_mut()];
            // SAFETY: ConnectController with a NULL-terminated driver image list.
            unsafe { (efi::boot_services().connect_controller)(h, list.as_mut_ptr(), null_mut(), false) };
        }
        // a handle that has gone may come back as another device
        self.offered = now;
    }

    /// Devices taken since the last look get their decoders.
    fn adopt(&mut self) {
        for (i, s) in SLOTS.iter().enumerate() {
            if s.state.load(Ordering::Acquire) != ACTIVE {
                continue;
            }
            let g = s.generation.load(Ordering::Acquire);
            if self.decoders[i].as_ref().is_some_and(|d| d.generation == g) {
                continue;
            }
            let keyboard = s.keyboard.load(Ordering::Relaxed);
            eprintln!("usb: device {i}: {}", if keyboard { "keyboard" } else { "mouse" });
            if keyboard {
                self.keyboards = true;
            } else {
                self.mice = true;
            }
            self.decoders[i] = Some(Decoder {
                generation: g,
                kind: if keyboard {
                    Kind::Keyboard(HidKeyboard::default())
                } else {
                    Kind::Mouse(HidMouse::default())
                },
                logged_reports: false,
                logged_recoveries: 0,
                logged_leds: false,
            });
        }
    }

    /// Devices gone: what they held is released, and their slots are free again.
    fn reap(&mut self, out: &mut Vec<Event>) {
        for (i, s) in SLOTS.iter().enumerate() {
            if s.state.load(Ordering::Acquire) != GONE {
                continue;
            }
            if let Some(d) = self.decoders[i].as_mut() {
                match &mut d.kind {
                    Kind::Keyboard(k) => k.release(out),
                    Kind::Mouse(m) => m.release(out),
                }
                eprintln!("usb: device {i} removed");
            }
            self.decoders[i] = None;
            s.state.store(FREE, Ordering::Release);
        }
    }

    pub fn has_keyboard(&self) -> bool {
        self.keyboards
    }

    pub fn has_mouse(&self) -> bool {
        self.mice
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        crate::checkpoints::cp(0x0400);
        // new devices first, so that their first reports find a decoder; then the polled
        // devices are read, and what they report goes through the ring in this same pass
        self.adopt();
        self.poll_devices();
        // the reports: those of a device that has just gone still count
        loop {
            let tail = REPORTS.tail.load(Ordering::Relaxed);
            if tail == REPORTS.head.load(Ordering::Acquire) || !REPORTS.ready[tail % RING].load(Ordering::Acquire) {
                break;
            }
            // SAFETY: entries between tail and head are complete and not written until the
            // tail moves on.
            let (i, g, n, data) = unsafe { *REPORTS.entries[tail % RING].get() };
            REPORTS.ready[tail % RING].store(false, Ordering::Release);
            REPORTS.tail.store(tail.wrapping_add(1), Ordering::Release);
            let Some(Some(d)) = self.decoders.get_mut(i as usize) else { continue };
            if d.generation != g {
                continue;
            }
            let r = &data[..n as usize];
            if !d.logged_reports {
                d.logged_reports = true;
                // the bytes too: a device that does not speak the boot protocol after all
                // shows here
                eprintln!("usb: device {i}: first report, {n} bytes: {:02x?}", &r[..r.len().min(12)]);
            }
            match &mut d.kind {
                Kind::Keyboard(k) => k.report(r, out),
                Kind::Mouse(m) => m.report(r, out),
            }
        }
        self.reap(out);
        self.rescan();
        self.manage();
        // the log: recoveries, give-ups, overflows
        for (i, s) in SLOTS.iter().enumerate() {
            let Some(d) = self.decoders[i].as_mut() else { continue };
            let r = s.recoveries.load(Ordering::Acquire);
            if r != d.logged_recoveries {
                d.logged_recoveries = r;
                let e = s.last_error.load(Ordering::Relaxed);
                if r > MAX_RECOVERIES {
                    eprintln!("usb: device {i}: transfer error {e:#x}; given up after {MAX_RECOVERIES} recoveries");
                } else {
                    eprintln!("usb: device {i}: transfer error {e:#x}; recovering ({r})");
                }
            }
            let e = s.leds_error.swap(0, Ordering::AcqRel);
            if e != 0 && !d.logged_leds {
                // once: QEMU's keyboard, for one, takes the request and sets its lights, but
                // acknowledges no data, which edk2's xHCI driver calls a device error
                d.logged_leds = true;
                eprintln!("usb: device {i}: the keyboard lights request came back with an error (status {:#x}, USB status {:#x})", e >> 16 & 0xff, e & 0xffff);
            }
        }
        let o = OVERFLOWS.load(Ordering::Relaxed);
        if o != self.overflows {
            eprintln!("usb: {} reports dropped (the ring was full)", o.wrapping_sub(self.overflows));
            self.overflows = o;
        }
        crate::checkpoints::cp(0x0500);
    }

    /// Microseconds since the driver was opened (the schedule's clock).
    fn now(&self) -> u64 {
        mesa::clock::Instant::now().duration_since(self.epoch).as_micros() as u64
    }

    /// Polling (`UsbMode::Poll`, `PollOnChange`): the devices the schedule names are read by synchronous
    /// interrupt transfers from the main loop, at TPL_CALLBACK (as Start runs, so the USB bus
    /// driver cannot remove a device in the middle). A transfer waits for the device's next
    /// report for as long as its polling interval: an idle device is not an error. A device
    /// that fails has its endpoint's halt cleared and is read less often, for as long as it
    /// is there; there is no other way to read it to fall back to.
    fn poll_devices(&mut self) {
        if !POLLED.load(Ordering::Acquire) {
            return;
        }
        crate::checkpoints::cp(0x0610);
        let now = self.now();
        // the schedule follows the slots
        for (i, s) in SLOTS.iter().enumerate() {
            let g = if s.state.load(Ordering::Acquire) == ACTIVE { s.generation.load(Ordering::Acquire) } else { 0 };
            if self.scheduled[i] != g {
                if g != 0 {
                    // a device taken since the last pass: set up here, in the main loop
                    let rate = IDLE_RATE.load(Ordering::Acquire);
                    let repeats = quiet_transfer(|| {
                        let io = s.io.load(Ordering::Relaxed);
                        if s.state.load(Ordering::Acquire) != ACTIVE || io.is_null() {
                            return false;
                        }
                        let repeats = set_up(io, s.interface.load(Ordering::Relaxed), rate);
                        s.repeats.store(repeats, Ordering::Relaxed);
                        repeats
                    });
                    if rate != 0 {
                        eprintln!(
                            "usb: device {i}: {}",
                            if repeats { "asked to repeat its reports, and takes that" } else { "asked to repeat its reports, but refuses: it reports on change only" }
                        );
                    }
                    self.schedule.add(i, s.keyboard.load(Ordering::Relaxed), s.interval.load(Ordering::Relaxed), self.now());
                } else {
                    self.schedule.remove(i);
                }
                self.scheduled[i] = g;
            }
        }
        self.schedule.begin(now);
        loop {
            let start = self.now();
            let Some(i) = self.schedule.pick(start) else { break };
            let s = &SLOTS[i];
            let wait = self.schedule.wait_ms(i);
            // filled with a pattern: a report that arrives just as the wait ends is in the
            // buffer although the firmware calls the transfer timed out (see below)
            let mut spare = Aligned([UNTOUCHED; REPORT]);
            let to = self.buffer.map_or(spare.0.as_mut_ptr(), |p| p.as_ptr());
            // SAFETY: `to` has room for REPORT bytes: a page of the driver's own, or `spare`.
            unsafe { to.write_bytes(UNTOUCHED, REPORT) };
            let smis = smi::count();
            let read = quiet_transfer(|| {
                // the firmware may have stopped the device since the look above
                let io = s.io.load(Ordering::Relaxed);
                if s.state.load(Ordering::Acquire) != ACTIVE || io.is_null() {
                    return None;
                }
                let mut n = s.len.load(Ordering::Relaxed) as usize;
                let mut status = 0u32;
                // SAFETY: a synchronous interrupt transfer on the slot's endpoint into `to`,
                // which has room for `n` bytes.
                let r = unsafe {
                    ((*io).sync_interrupt_transfer)(io, s.endpoint.load(Ordering::Relaxed), to.cast(), &mut n, wait as usize, &mut status)
                };
                Some((r, n, status))
            });
            // SAFETY: as above; the transfer is over.
            let buf: [u8; REPORT] = unsafe { to.cast::<[u8; REPORT]>().read_volatile() };
            if let (Some(before), Some(after)) = (smis, smi::count()) {
                self.smis_in_polls = self.smis_in_polls.wrapping_add(after.wrapping_sub(before));
            }
            let Some((r, n, status)) = read else {
                self.schedule.remove(i);
                self.scheduled[i] = 0;
                continue;
            };
            let end = self.now();
            let took = end.saturating_sub(start);
            let mut outcome = polling::classify(efi::is_error(r), r == efi::TIMEOUT, status, took, wait);
            if outcome == Outcome::Report && n == 0 {
                outcome = Outcome::Idle;
            }
            let mut n = n.min(REPORT);
            if took >= STALL_US {
                self.stalls += 1;
                if self.stalls <= 10 || self.stalls % 100 == 0 {
                    eprintln!("usb: device {i}: a poll with a wait of {wait} ms took {} ms ({r:#x}, USB status {status:#x}): {} so far", took / 1000, self.stalls);
                }
                if self.stalls == STALLS_GIVE_UP && smi::give_up() {
                    eprintln!("usb: polls still stall with the controller's SMI switched off; it is left on from now on");
                }
            }
            if outcome == Outcome::Idle {
                // The firmware gives up on the transfer when the wait ends, the device does
                // not know: a report sent at that moment is acknowledged by the host
                // controller and written to the buffer, and no later transfer brings it
                // again (a key press or a click would be lost). Only edk2's xHCI driver
                // looks again after stopping the endpoint. So the buffer is looked at: bytes
                // in it are the report, once the firmware has shown, by many timeouts that
                // left the buffer alone, that it does not write there otherwise.
                let len = s.len.load(Ordering::Relaxed) as usize;
                match buf[..len].iter().rposition(|&b| b != UNTOUCHED) {
                    None => self.untouched = self.untouched.saturating_add(1),
                    Some(last) if self.untouched >= UNTOUCHED_TIMEOUTS => {
                        n = (last + 1).max(if s.keyboard.load(Ordering::Relaxed) { 8 } else { 3 }).min(len);
                        outcome = Outcome::Report;
                        self.late = self.late.wrapping_add(1);
                        if self.late <= 10 || self.late % 100 == 0 {
                            eprintln!("usb: device {i}: a report arrived as the wait ended; kept ({} so far)", self.late);
                        }
                    }
                    Some(_) => {}
                }
            }
            if self.trace {
                eprintln!("usb: trace: device {i} at {start} us: {outcome:?} in {took} us ({r:#x}, USB status {status:#x}) {:02x?}", &buf[..n.min(8)]);
            }
            if outcome == Outcome::Report {
                s.reports.fetch_add(1, Ordering::Relaxed);
                push_report(i, self.scheduled[i], buf.as_ptr(), n);
            }
            let note = self.schedule.done(i, start, end, outcome, &buf[..n]);
            if note == Note::Failing(polling::ERRORS_SLOW) {
                // nothing is known of a device that keeps failing: its keys and buttons are
                // not left down meanwhile (all released: the same report for both kinds)
                push_report(i, self.scheduled[i], [0u8; 8].as_ptr(), 8);
            }
            if outcome == Outcome::Error {
                s.last_error.store(status, Ordering::Relaxed);
                // CLEAR_FEATURE(ENDPOINT_HALT) after a stall, and when the failures go on
                // (the host controller driver resets its side of a halted endpoint itself)
                if status & USB_ERR_STALL != 0 || matches!(note, Note::Failing(n) if n > 1) {
                    quiet_transfer(|| {
                        let io = s.io.load(Ordering::Relaxed);
                        if s.state.load(Ordering::Acquire) == ACTIVE && !io.is_null() {
                            control(io, 0x02, 0x01, 0, s.endpoint.load(Ordering::Relaxed) as u16, &mut []);
                        }
                    });
                }
            }
            if note != Note::None && self.error_lines < ERROR_LINES {
                self.error_lines += 1;
                match note {
                    Note::Failing(count) => eprintln!(
                        "usb: device {i}: poll failed after {}.{} ms ({r:#x}, USB status {status:#x}){}",
                        took / 1000,
                        took % 1000 / 100,
                        match count {
                            1 => "",
                            polling::ERRORS_RARE => "; still failing, read once a second from now on",
                            _ => "; failing, read ten times a second from now on",
                        }
                    ),
                    Note::Recovered(count) => eprintln!("usb: device {i}: works again after {count} failed polls"),
                    Note::None => {}
                }
                if self.error_lines == ERROR_LINES {
                    eprintln!("usb: further failures are only counted (see the statistics)");
                }
            }
        }
        let now = self.now();
        self.schedule.end(now);
        self.log_summary(now, false);
        crate::checkpoints::cp(0x0611);
    }

    /// The management, at most every 20 ms.
    fn manage(&mut self) {
        let now = mesa::clock::Instant::now();
        let Some(last) = self.managed else {
            self.managed = Some(now);
            return;
        };
        let ticks = (now.duration_since(last).as_millis() / 20) as u32;
        if ticks == 0 {
            return;
        }
        self.managed = Some(last + std::time::Duration::from_millis(20 * ticks as u64));
        let t = TICKS.fetch_add(ticks, Ordering::Relaxed).wrapping_add(ticks);
        crate::checkpoints::cp(0x0600);
        quiet_transfer(|| manage(t));
        crate::checkpoints::cp(0x0601);
    }

    /// Keyboard lights (applied by the management).
    pub fn set_leds(&mut self, scroll: bool, num: bool, caps: bool) {
        LEDS.store(0x80 | num as u8 | (caps as u8) << 1 | (scroll as u8) << 2, Ordering::Release);
    }

    /// Give the devices back to the firmware's drivers.
    pub fn close(&mut self) {
        // what polling came to, for the log
        let now = self.now();
        self.log_summary(now, true);
        shutdown();
    }

    /// The statistics, when they are due or `force`d.
    fn log_summary(&mut self, now: u64, force: bool) {
        let lines = self.schedule.summary(now, force);
        if lines.is_empty() {
            return;
        }
        for line in lines {
            eprintln!("{line}");
        }
        if let (Some(before), Some(after)) = (self.smis, smi::count()) {
            eprintln!(
                "usb: {} SMIs since the last statistics, {} of them during polls; {} stalled polls so far",
                after.wrapping_sub(before),
                self.smis_in_polls,
                self.stalls
            );
            self.smis = Some(after);
        }
        self.smis_in_polls = 0;
    }
}

/// `uefi.usb = "auto"`: polling on Insyde firmware, asynchronous transfers elsewhere. Insyde's
/// USB stack runs asynchronous transfers in SMM: each report raises an SMI, and the SMM copy
/// of its xHCI driver calls the transfer's callback from there. It translates the callbacks
/// of the firmware's own drivers to their SMM copies, but a program's callback keeps its
/// address outside SMRAM, which SMM may not execute: every processor stays in SMM, and the
/// machine freezes at the first key press (an HP laptop, BIOS F.65, disassembled).
pub fn auto_mode() -> UsbMode {
    // GVWIN_USB=poll / poll-on-change / async (UEFI shell variable): that way regardless (for
    // testing)
    match std::env::var("GVWIN_USB").as_deref() {
        Ok("poll") => return UsbMode::Poll,
        Ok("poll-on-change") => return UsbMode::PollOnChange,
        Ok("async") => return UsbMode::Async,
        _ => {}
    }
    if efi::firmware_vendor().to_ascii_lowercase().contains("insyde") {
        UsbMode::Poll
    } else {
        UsbMode::Async
    }
}

/// Callbacks received so far (for the checkpoints display).
pub fn callbacks() -> u32 {
    CALLBACKS.load(Ordering::Relaxed)
}
