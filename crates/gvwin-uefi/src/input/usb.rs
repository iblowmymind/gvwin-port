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
//! * USB I/O is only called where the firmware's own drivers call it: in Start() and Stop()
//!   (run at TPL_CALLBACK) and in this module's periodic TPL_CALLBACK timer, which does the
//!   error recovery and the keyboard lights. Those cannot preempt one another. The main loop
//!   never calls USB I/O: no transfer can stall it, and it can never race a device's removal.
//! * Reports arrive through persistent asynchronous interrupt transfers, as the firmware's
//!   keyboard driver reads keyboards. The completion callback runs in the host controller
//!   driver's timer and only copies the report into a ring (at TPL_HIGH_LEVEL, so callbacks of
//!   several host controllers cannot interleave); the main loop drains the ring.
//! * A failed transfer is recovered as edk2's USB keyboard driver does it: cancelled, the
//!   endpoint's halt cleared, resubmitted a second later; after a few attempts the device is
//!   left alone instead of being retried for ever.
//! * Everything the firmware can call back into (the callback, the driver binding, the timer)
//!   lives in statics and is torn down by `shutdown`, which needs no Rust state, so the panic
//!   and out-of-memory paths run it before the image is unloaded. (A firmware calling into an
//!   unloaded image hangs the machine on the next key press.)
use super::decode::{HidKeyboard, HidMouse};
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
const MAX: usize = 16;
/// Reports buffered between main-loop passes.
const RING: usize = 256;
/// The largest transfer (the endpoint's packet size, as the firmware's drivers use, up to this).
const REPORT: usize = 64;
/// Recovery attempts per device before it is left alone.
const MAX_RECOVERIES: u32 = 5;
/// The management timer's period (20 ms) and the wait before a failed transfer is resubmitted.
const TICK_100NS: u64 = 200_000;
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
        }
    }
}

static SLOTS: [Slot; MAX] = [const { Slot::new() }; MAX];

/// Reports from the callbacks to the main loop: (slot, generation, length, bytes). Producers
/// push at TPL_HIGH_LEVEL, so they never interleave; the main loop is the only consumer.
struct Ring {
    entries: [UnsafeCell<(u8, u32, u8, [u8; REPORT])>; RING],
    head: AtomicUsize,
    tail: AtomicUsize,
}

// SAFETY: entries are handed over through head / tail (serialised producers, one consumer).
unsafe impl Sync for Ring {}

static REPORTS: Ring = Ring {
    entries: [const { UnsafeCell::new((0, 0, 0, [0; REPORT])) }; RING],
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
static TIMER: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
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

/// Reports the host controller driver hands over. Only copies.
unsafe extern "efiapi" fn on_report(data: *mut c_void, len: usize, ctx: *mut c_void, status: u32) -> Status {
    CALLBACKS.fetch_add(1, Ordering::Relaxed);
    let index = ctx as usize;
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
    efi::at_tpl(efi::TPL_HIGH_LEVEL, || {
        let head = REPORTS.head.load(Ordering::Relaxed);
        if head.wrapping_sub(REPORTS.tail.load(Ordering::Acquire)) >= RING {
            OVERFLOWS.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let n = len.min(REPORT);
        // SAFETY: entry `head` belongs to the producers until head moves on (producers are
        // serialised by TPL_HIGH_LEVEL); data has len bytes.
        unsafe {
            let e = &mut *REPORTS.entries[head % RING].get();
            e.0 = index as u8;
            e.1 = generation;
            e.2 = n as u8;
            e.3[..n].copy_from_slice(core::slice::from_raw_parts(data as *const u8, n));
        }
        REPORTS.head.store(head.wrapping_add(1), Ordering::Release);
    });
    efi::SUCCESS
}

fn control(io: *mut UsbIo, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> bool {
    let mut req = UsbDeviceRequest {
        request_type,
        request,
        value,
        index,
        length: data.len() as u16,
    };
    let (dir, ptr) = if data.is_empty() {
        (efi::USB_NO_DATA, null_mut())
    } else {
        (efi::USB_DATA_OUT, data.as_mut_ptr().cast())
    };
    let mut status = 0u32;
    // SAFETY: a request to our own interface or endpoint; data outlives the synchronous call.
    let s = unsafe { ((*io).control_transfer)(io, &mut req, dir, 100, ptr, data.len(), &mut status) };
    !efi::is_error(s)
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
                index as *mut c_void,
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
    // SET_PROTOCOL (boot), SET_IDLE (report only on change), as the firmware's drivers do; a
    // device that refuses either still works
    control(io, 0x21, 0x0b, 0, iface as u16, &mut []);
    control(io, 0x21, 0x0a, 0, iface as u16, &mut []);
    if !transfer(index, true) {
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

/// The management timer (TPL_CALLBACK): recovery of failed transfers, keyboard lights.
unsafe extern "efiapi" fn on_tick(_ev: efi::Event, _ctx: *mut c_void) {
    if SHUT.load(Ordering::Acquire) {
        return;
    }
    let now = TICKS.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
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
            control(io, 0x21, 0x09, 0x0200, s.interface.load(Ordering::Relaxed) as u16, &mut [want & 7]);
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
    let t = TIMER.swap(null_mut(), Ordering::AcqRel);
    if !t.is_null() {
        efi::close_timer(t);
    }
    // the devices to Stop (it cancels the transfers); then whatever is still running, by hand
    for s in &SLOTS {
        if matches!(s.state.load(Ordering::Acquire), STARTING | ACTIVE) {
            let h = s.handle.load(Ordering::Relaxed);
            // SAFETY: disconnects this image's driver from a handle it manages.
            unsafe {
                (efi::boot_services().disconnect_controller)(h, image(), null_mut());
            }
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
        unsafe {
            (efi::boot_services().uninstall_protocol_interface)(image(), &efi::DRIVER_BINDING_GUID, binding().cast());
        }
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
    /// drive keyboards and mice directly
    On,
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
}

pub struct Usb {
    decoders: Vec<Option<Decoder>>,
    keyboards: bool,
    mice: bool,
    overflows: u32,
    /// boot-protocol interfaces already offered to the driver, and when the next look is due
    offered: Vec<Handle>,
    rescan: Option<mesa::clock::Instant>,
}

impl Usb {
    pub fn empty() -> Usb {
        Usb {
            decoders: (0..MAX).map(|_| None).collect(),
            keyboards: false,
            mice: false,
            overflows: 0,
            offered: Vec::new(),
            rescan: None,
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
        match efi::periodic_timer(efi::TPL_CALLBACK, on_tick, TICK_100NS) {
            Some(t) => TIMER.store(t, Ordering::Release),
            None => eprintln!("usb: no timer: failed transfers are not recovered, the keyboard lights stay off"),
        }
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
        usb.update();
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

    /// New and removed devices.
    fn update(&mut self) {
        for (i, s) in SLOTS.iter().enumerate() {
            match s.state.load(Ordering::Acquire) {
                ACTIVE => {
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
                    });
                }
                GONE => {
                    if self.decoders[i].is_some() {
                        eprintln!("usb: device {i} removed");
                    }
                    self.decoders[i] = None;
                    s.state.store(FREE, Ordering::Release);
                }
                _ => {}
            }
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
        // reports first: those of a device that has just gone still count
        loop {
            let tail = REPORTS.tail.load(Ordering::Relaxed);
            if tail == REPORTS.head.load(Ordering::Acquire) {
                break;
            }
            // SAFETY: entries between tail and head are complete and not written until the
            // tail moves on.
            let (i, g, n, data) = unsafe { *REPORTS.entries[tail % RING].get() };
            REPORTS.tail.store(tail.wrapping_add(1), Ordering::Release);
            let Some(Some(d)) = self.decoders.get_mut(i as usize) else { continue };
            if d.generation != g {
                continue;
            }
            let r = &data[..n as usize];
            if !d.logged_reports {
                d.logged_reports = true;
                eprintln!("usb: device {i}: first report, {n} bytes");
            }
            match &mut d.kind {
                Kind::Keyboard(k) => k.report(r, out),
                Kind::Mouse(m) => m.report(r, out),
            }
        }
        // devices gone: release what they held
        for (i, s) in SLOTS.iter().enumerate() {
            if s.state.load(Ordering::Acquire) == GONE {
                if let Some(d) = self.decoders[i].as_mut() {
                    match &mut d.kind {
                        Kind::Keyboard(k) => k.release(out),
                        Kind::Mouse(m) => m.release(out),
                    }
                }
            }
        }
        self.update();
        self.rescan();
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
        }
        let o = OVERFLOWS.load(Ordering::Relaxed);
        if o != self.overflows {
            eprintln!("usb: {} reports dropped (the ring was full)", o.wrapping_sub(self.overflows));
            self.overflows = o;
        }
        crate::checkpoints::cp(0x0500);
    }

    /// Keyboard lights (applied by the timer).
    pub fn set_leds(&mut self, scroll: bool, num: bool, caps: bool) {
        LEDS.store(0x80 | num as u8 | (caps as u8) << 1 | (scroll as u8) << 2, Ordering::Release);
    }

    /// Give the devices back to the firmware's drivers.
    pub fn close(&mut self) {
        shutdown();
    }
}

/// Callbacks received so far (for the checkpoints display).
pub fn callbacks() -> u32 {
    CALLBACKS.load(Ordering::Relaxed)
}
